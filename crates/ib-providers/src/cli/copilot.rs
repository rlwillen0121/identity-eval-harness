//! GitHub Copilot CLI process boundary for the disclosed Gemini subscription route.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::base::{ModelRequest, ModelResponse, ProviderCapabilities, SystemChannel, Usage};
use crate::cli::boundary::{BoundaryAdapter, BoundaryProvider, private_tmpdir};
use crate::cli::{
    CliAdapter, CliConfig, CliProvider, Invocation, Isolation, prepend_system, render_transcript,
};
use crate::subprocess::ProcessResult;

pub const COPILOT_MODEL: &str = "gemini-4-neon";
const USAGE_FILE: &str = "usage.json";
const ALLOWED_BUILTIN_MCPS: &[&str] = &[
    "WorkIQ",
    "browser-use",
    "github-copilot-browser",
    "github-mcp-server",
];
const ALLOWED_BUILTIN_SKILLS: &[&str] = &["customize-cloud-agent", "github-pr-media", "pr-stack"];
// Exact digests of the two configuration notices emitted by the pinned native CLI with
// `--available-tools=none`. Their text is not retained in normalized output.
const PINNED_CONFIG_NOTICE_SHA256: &[&str] = &[
    "de610d30f819ce5188b26aa102da990c785bed31dd99d38437eab0bced912fd7",
    "f74c83c91d4fe44f5a6d99e93eacaadb6651d3861100dfcf73240621ab3603bb",
];

#[derive(Debug, Default, Clone, Copy)]
pub struct CopilotAdapter;

impl CliAdapter for CopilotAdapter {
    fn kind(&self) -> &'static str {
        "copilot_cli"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::new(false, false, false)
    }

    fn env_drop(&self) -> &'static [&'static str] {
        &["GH_TOKEN", "GITHUB_TOKEN"]
    }

    fn env_keep(&self) -> &'static [&'static str] {
        // This is the only inherited credential admitted to the protected child. Its value is
        // never put in setup metadata; the generic setup digest records only presence.
        &["COPILOT_GITHUB_TOKEN"]
    }

    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        let profile = home.join("copilot-home");
        fs::create_dir(&profile)?;
        let mut isolation = Isolation {
            env: BTreeMap::from([
                ("HOME".to_owned(), home.to_string_lossy().into_owned()),
                (
                    "COPILOT_HOME".to_owned(),
                    profile.to_string_lossy().into_owned(),
                ),
                ("COPILOT_PLUGIN_DIR_ONLY".to_owned(), "true".to_owned()),
                ("COPILOT_MCP_TOOL_CACHE".to_owned(), "false".to_owned()),
            ]),
            links: Vec::new(),
        };
        private_tmpdir(home, &mut isolation)?;
        Ok(isolation)
    }

    fn stale_outputs(&self, io_dir: &Path) -> Vec<PathBuf> {
        vec![io_dir.join(USAGE_FILE)]
    }

    fn system_channel(&self) -> SystemChannel {
        SystemChannel::Inline
    }

    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        io_dir: &Path,
        _work_dir: &Path,
    ) -> Invocation {
        let mut argv = vec![
            config.binary.clone(),
            "--no-auto-update".to_owned(),
            "--no-color".to_owned(),
            "--no-ask-user".to_owned(),
            "--no-custom-instructions".to_owned(),
            "--disable-builtin-mcps".to_owned(),
            "--disable-client-telemetry".to_owned(),
            "--sync-session=off".to_owned(),
            "--available-tools=none".to_owned(),
            "--model".to_owned(),
            config.model.clone(),
            "--reasoning-effort".to_owned(),
            effort.unwrap_or("high").to_owned(),
            "--output-format=json".to_owned(),
            "--usage-output-file".to_owned(),
            io_dir.join(USAGE_FILE).to_string_lossy().into_owned(),
        ];
        // The adapter is registered only for high effort. Keep setup serialization explicit
        // even if a caller bypasses transport admission and asks it to build another effort.
        if effort != Some("high") {
            argv.push("--reasoning-effort".to_owned());
            argv.push("__invalid_effort__".to_owned());
        }
        let mut invocation = Invocation::new(argv);
        invocation.stdin = Some(prepend_system(
            &request.system,
            &render_transcript(&request.messages),
        ));
        invocation
    }

    fn parse(
        &self,
        config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        io_dir: &Path,
    ) -> ModelResponse {
        let parsed = parse_stream(&result.stdout, io_dir.join(USAGE_FILE));
        let raw = parsed.raw;
        let mut response = ModelResponse {
            stop_reason: parsed.complete.then(|| "stop".to_owned()),
            served_model: parsed.served_model,
            usage: parsed.usage,
            raw: Some(raw),
            ..ModelResponse::default()
        };
        if parsed.complete && result.returncode == 0 && !result.timed_out {
            response.text = parsed.text;
        } else {
            // Do not include raw stderr or the CLI's reasoning fields in a public diagnostic.
            let helper = CliProvider::new(*self, config.clone());
            response.error = Some(
                helper.error_text(
                    &parsed
                        .error
                        .unwrap_or("Copilot stream did not satisfy the registered boundary"),
                    None,
                    Some(request),
                ),
            );
        }
        response
    }
}

struct ParsedStream {
    complete: bool,
    text: Option<String>,
    served_model: Option<String>,
    usage: Usage,
    raw: Map<String, Value>,
    error: Option<&'static str>,
}

fn parse_stream(stdout: &str, usage_path: PathBuf) -> ParsedStream {
    parse_stream_with_notice_pins(stdout, usage_path, PINNED_CONFIG_NOTICE_SHA256)
}

fn parse_stream_with_notice_pins(
    stdout: &str,
    usage_path: PathBuf,
    notice_pins: &[&str],
) -> ParsedStream {
    parse_route(stdout, usage_path, notice_pins, false)
}

/// Event types the strict phase machine knows; anything else is an unknown event.
const KNOWN_EVENTS: &[&str] = &[
    "session.start",
    "session.tools_updated",
    "session.mcp_servers_loaded",
    "session.custom_agents_updated",
    "session.skills_loaded",
    "user.message",
    "assistant.turn_start",
    "assistant.turn_end",
    "assistant.message_start",
    "assistant.message_delta",
    "assistant.reasoning",
    "assistant.message",
    "model.call_start",
    "model.call_finished",
    "model.call_final_result",
    "instruction.update",
    "session.info",
    "session.usage_checkpoint",
    "assistant.idle",
    "result",
];

/// The strict Copilot phase machine. The audit route is the fixed registered model at high
/// effort. The ranked route is model-agnostic: the session's own selected model is the route
/// every later event must name, the session effort is recorded, and both are compared with
/// the registration by the transport. Only the ranked route reads CLI status text for quota,
/// rate-limit or paid-overage conditions, never model output.
fn parse_route(
    stdout: &str,
    usage_path: PathBuf,
    notice_pins: &[&str],
    ranked: bool,
) -> ParsedStream {
    let mut route_model = if ranked {
        String::new()
    } else {
        COPILOT_MODEL.to_owned()
    };
    let mut session_effort = None;
    let mut session_id = None;
    let mut status_text = String::new();
    let mut errors = BTreeSet::new();
    let mut native_tools = BTreeSet::new();
    let mut session_starts = 0u64;
    let mut session_started = false;
    let mut session_start_event_id = None;
    let mut last_event_type: Option<String> = None;
    let mut phase = 0u8;
    let mut session_effort_ok = false;
    let mut selected_model_ok = false;
    let mut tool_updates = 0u64;
    let mut mcp_events = 0u64;
    let mut mcp_servers = BTreeSet::<String>::new();
    let mut user_messages = 0u64;
    let mut turn_starts = 0u64;
    let mut turn_ends = 0u64;
    let mut turn_start_event_id = None;
    let mut turn_id = None;
    let mut call_start_parent_id = None;
    let mut call_turn_id = None;
    let mut call_finish_turn_id = None;
    let mut assistant_turn_id = None;
    let mut assistant_event_id = None;
    let mut final_result_parent_id = None;
    let mut assistant_messages = 0u64;
    let mut assistant_message_starts = 0u64;
    let mut assistant_text = None;
    let mut model_calls = 0u64;
    let mut model_finishes = 0u64;
    let mut final_results = 0u64;
    let mut successful_finish = false;
    let mut successful_result = false;
    let mut non_byok = false;
    let mut result_events = 0u64;
    let mut result_exit_ok = false;
    let mut instruction_updates = 0u64;
    let mut usage_checkpoints = 0u64;
    let mut idle_events = 0u64;
    let mut configuration_info = 0u64;
    let mut configuration_notice_sha256 = BTreeSet::new();
    let mut custom_agent_catalog_events = 0u64;
    let mut empty_custom_agent_catalog_verified = false;
    let mut skill_catalog_events = 0u64;
    let mut builtin_skill_catalog_verified = false;
    let mut tools_update_models = 0u64;
    let mut served_models = BTreeSet::new();
    let mut nonempty_lines = 0u64;

    for line in stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        nonempty_lines += 1;
        let Ok(Value::Object(event)) = serde_json::from_str::<Value>(line) else {
            errors.insert("unparsed_stdout_line");
            continue;
        };
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        let previous_event_type = last_event_type.clone();
        last_event_type = Some(event_type.to_owned());
        let data = event.get("data").unwrap_or(&Value::Null);
        if ranked
            && (!KNOWN_EVENTS.contains(&event_type)
                || (event_type == "session.info" && data["infoType"] != "configuration")
                || (event_type == "result" && event.get("exitCode") != Some(&json!(0))))
        {
            for value in [
                data.get("message"),
                data.get("error"),
                data.get("errorType"),
                event.get("message"),
                event.get("error"),
            ] {
                if let Some(text) = value.and_then(Value::as_str) {
                    status_text.push_str(text);
                    status_text.push('\n');
                }
            }
        }
        if result_events > 0 {
            errors.insert("event_after_terminal_result");
            continue;
        }
        match event_type {
            "session.start" => {
                session_starts += 1;
                if session_started || phase != 0 {
                    errors.insert("event_out_of_order");
                }
                session_started = true;
                session_start_event_id = event.get("id").and_then(Value::as_str).map(str::to_owned);
                if ranked {
                    route_model = data["selectedModel"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    session_effort = data["reasoningEffort"].as_str().map(str::to_owned);
                    session_effort_ok = session_effort.as_deref().is_some_and(|e| !e.is_empty());
                    selected_model_ok = !route_model.is_empty();
                    session_id = data["sessionId"]
                        .as_str()
                        .or_else(|| event.get("id").and_then(Value::as_str))
                        .filter(|id| !id.is_empty())
                        .map(|id| hex::encode(Sha256::digest(id.as_bytes())));
                } else {
                    session_effort_ok = data["reasoningEffort"] == "high";
                    selected_model_ok = data["selectedModel"] == COPILOT_MODEL;
                }
                if !session_effort_ok || !selected_model_ok {
                    errors.insert("session_route_mismatch");
                }
            }
            "session.tools_updated" => {
                if !session_started || phase != 0 {
                    errors.insert("event_out_of_order");
                }
                tool_updates += 1;
                if data["model"] != route_model.as_str() {
                    errors.insert("tool_update_model_mismatch");
                }
                tools_update_models += 1;
                if let Some(tools) = data.get("tools") {
                    match tools.as_array() {
                        Some(items) if items.is_empty() => {}
                        Some(_) => {
                            native_tools.insert("reported_available_tools");
                        }
                        None => {
                            errors.insert("malformed_tool_update");
                        }
                    };
                }
            }
            "session.mcp_servers_loaded" => {
                if !session_started || phase != 0 {
                    errors.insert("event_out_of_order");
                }
                mcp_events += 1;
                let Some(servers) = data.get("servers").and_then(Value::as_array) else {
                    errors.insert("malformed_mcp_inventory");
                    continue;
                };
                for server in servers {
                    let (Some(name), Some(status)) = (
                        server.get("name").and_then(Value::as_str),
                        server.get("status").and_then(Value::as_str),
                    ) else {
                        errors.insert("malformed_mcp_inventory");
                        continue;
                    };
                    if !ALLOWED_BUILTIN_MCPS.contains(&name) || !mcp_servers.insert(name.to_owned())
                    {
                        errors.insert("unrecognized_mcp_inventory");
                    }
                    if status != "disabled" {
                        if matches!(status, "enabled" | "starting" | "connected" | "connecting") {
                            native_tools.insert("active_mcp_server");
                        } else {
                            errors.insert("unknown_mcp_status");
                        }
                    }
                }
            }
            "session.custom_agents_updated" => {
                if !session_started || phase != 0 {
                    errors.insert("event_out_of_order");
                }
                custom_agent_catalog_events += 1;
                if custom_agent_catalog_events > 1 {
                    errors.insert("duplicate_custom_agent_catalog");
                }
                let verified = verify_empty_custom_agent_catalog(
                    &event,
                    session_start_event_id.as_deref(),
                    previous_event_type.as_deref(),
                );
                if verified && custom_agent_catalog_events == 1 {
                    empty_custom_agent_catalog_verified = true;
                } else {
                    errors.insert("unrecognized_custom_agent_catalog");
                }
            }
            "session.skills_loaded" => {
                if !session_started || phase != 0 {
                    errors.insert("event_out_of_order");
                }
                skill_catalog_events += 1;
                if skill_catalog_events > 1 {
                    errors.insert("duplicate_skill_catalog");
                }
                let verified = verify_builtin_skill_catalog(
                    &event,
                    session_start_event_id.as_deref(),
                    previous_event_type.as_deref(),
                );
                if verified && skill_catalog_events == 1 {
                    builtin_skill_catalog_verified = true;
                } else {
                    errors.insert("unrecognized_skill_catalog");
                }
            }
            "user.message" => {
                if !session_started || phase != 0 {
                    errors.insert("event_out_of_order");
                }
                phase = 1;
                user_messages += 1;
                if data["delivery"] != "idle" || data["hasSubmittedTask"] != true {
                    errors.insert("unexpected_user_message_state");
                }
            }
            "assistant.turn_start" => {
                if phase != 1 {
                    errors.insert("event_out_of_order");
                }
                phase = 2;
                turn_starts += 1;
                turn_start_event_id = event.get("id").and_then(Value::as_str).map(str::to_owned);
                turn_id = data
                    .get("turnId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            "assistant.turn_end" => {
                if phase != 6 {
                    errors.insert("event_out_of_order");
                }
                phase = 7;
                turn_ends += 1;
            }
            "assistant.message_start" => {
                if phase != 3 {
                    errors.insert("event_out_of_order");
                }
                assistant_message_starts += 1;
            }
            "assistant.message_delta" | "assistant.reasoning_delta" => {
                if phase != 3 {
                    errors.insert("event_out_of_order");
                }
                if data.get("deltaContent").and_then(Value::as_str).is_none() {
                    errors.insert("malformed_text_delta");
                }
            }
            "assistant.reasoning" => {
                // Deliberately do not copy content or reasoning into `raw` or diagnostics.
                if phase != 5 {
                    errors.insert("event_out_of_order");
                }
                if data["model"] != route_model.as_str() || data["isByok"] != false {
                    errors.insert("reasoning_route_mismatch");
                }
            }
            "assistant.message" => {
                if phase != 4 {
                    errors.insert("event_out_of_order");
                }
                phase = 5;
                assistant_messages += 1;
                assistant_event_id = event.get("id").and_then(Value::as_str).map(str::to_owned);
                assistant_turn_id = data
                    .get("turnId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let model = data.get("model").and_then(Value::as_str);
                let provider = data.get("providerId").and_then(Value::as_str);
                if let Some(model) = model {
                    served_models.insert(model.to_owned());
                }
                if model != Some(route_model.as_str()) || provider != Some("copilot") {
                    errors.insert("assistant_route_mismatch");
                }
                let tool_requests = data.get("toolRequests").and_then(Value::as_array);
                match tool_requests {
                    Some(requests) if requests.is_empty() => {}
                    Some(_) => {
                        native_tools.insert("assistant_tool_request");
                    }
                    None => {
                        errors.insert("tool_requests_unreported");
                    }
                };
                match data.get("content").and_then(Value::as_str) {
                    Some(text) => assistant_text = Some(text.to_owned()),
                    None => {
                        errors.insert("assistant_content_not_text");
                    }
                }
            }
            "model.call_start" => {
                if phase != 2 {
                    errors.insert("event_out_of_order");
                }
                phase = 3;
                model_calls += 1;
                call_start_parent_id = event
                    .get("parentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                call_turn_id = data
                    .get("turnId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let Some(model) = data.get("model").and_then(Value::as_str) {
                    served_models.insert(model.to_owned());
                    if model != route_model.as_str() {
                        errors.insert("model_call_route_mismatch");
                    }
                } else {
                    errors.insert("model_call_model_unreported");
                }
            }
            "model.call_finished" => {
                if phase != 3 {
                    errors.insert("event_out_of_order");
                }
                phase = 4;
                model_finishes += 1;
                call_finish_turn_id = data
                    .get("turnId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let file_edit_status = data.get("containsBuiltInFileEditRequest");
                let file_edit = file_edit_status.and_then(Value::as_bool) == Some(true);
                let file_edit_status_verified =
                    file_edit_status.and_then(Value::as_bool) == Some(false);
                if file_edit {
                    native_tools.insert("built_in_file_edit_request");
                }
                if !file_edit && !file_edit_status_verified {
                    errors.insert("file_edit_status_unreported");
                }
                successful_finish = data["outcome"] == "success" && file_edit_status_verified;
                if !successful_finish {
                    if !file_edit {
                        errors.insert("model_call_not_clean");
                    }
                }
            }
            "model.call_final_result" => {
                if phase != 5 {
                    errors.insert("event_out_of_order");
                }
                phase = 6;
                final_results += 1;
                final_result_parent_id = event
                    .get("parentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let model = data.get("model").and_then(Value::as_str);
                if let Some(model) = model {
                    served_models.insert(model.to_owned());
                }
                successful_result = data["result"] == "success";
                non_byok = data["isByok"] == false;
                if model != Some(route_model.as_str()) || !successful_result || !non_byok {
                    errors.insert("model_final_result_route_mismatch");
                }
            }
            "instruction.update" => {
                if !session_started || phase != 0 {
                    errors.insert("event_out_of_order");
                }
                instruction_updates += 1;
                if data["authority"] != "runtime"
                    || data["boundary"] != "nextModelRequest"
                    || data["lifetime"] != "persistent"
                    || data["name"] != "sandbox-guidance"
                {
                    errors.insert("unexpected_instruction_update");
                }
            }
            "session.info" => {
                if !session_started || phase != 0 {
                    errors.insert("event_out_of_order");
                }
                if data["infoType"] == "configuration" {
                    configuration_info += 1;
                    if let Some(message) = data.get("message").and_then(Value::as_str) {
                        let sha256 = hex::encode(Sha256::digest(message.as_bytes()));
                        // The ranked route records an unpinned notice instead of failing on
                        // it; its count and digests still bind the call.
                        if ranked || notice_pins.contains(&sha256.as_str()) {
                            configuration_notice_sha256.insert(sha256);
                        } else {
                            errors.insert("unrecognized_configuration_notice");
                        }
                    } else {
                        errors.insert("unrecognized_configuration_notice");
                    }
                } else {
                    errors.insert("unrecognized_session_info");
                }
            }
            "session.usage_checkpoint" => {
                if phase != 7 {
                    errors.insert("event_out_of_order");
                }
                phase = 8;
                usage_checkpoints += 1;
            }
            "assistant.idle" => {
                if phase != 8 {
                    errors.insert("event_out_of_order");
                }
                phase = 9;
                idle_events += 1;
            }
            "result" => {
                if phase != 9 {
                    errors.insert("event_out_of_order");
                }
                phase = 10;
                result_events += 1;
                result_exit_ok = event["exitCode"] == 0;
                if !result_exit_ok {
                    errors.insert("terminal_exit_not_success");
                }
            }
            _ => {
                errors.insert("unknown_event");
            }
        }
    }

    if nonempty_lines == 0 {
        errors.insert("empty_stream");
    }
    for (count, expected, error) in [
        (session_starts, 1, "session_start_count"),
        (tool_updates, 2, "tool_update_count"),
        (mcp_events, 1, "mcp_inventory_count"),
        (user_messages, 1, "user_message_count"),
        (turn_starts, 1, "turn_start_count"),
        (turn_ends, 1, "turn_end_count"),
        (assistant_messages, 1, "assistant_message_count"),
        (assistant_message_starts, 1, "assistant_message_start_count"),
        (model_calls, 1, "model_call_count"),
        (model_finishes, 1, "model_finish_count"),
        (final_results, 1, "final_result_count"),
        (result_events, 1, "result_count"),
        (instruction_updates, 1, "instruction_update_count"),
        (usage_checkpoints, 1, "usage_checkpoint_count"),
        (idle_events, 1, "idle_count"),
    ] {
        if count != expected {
            errors.insert(error);
        }
    }
    if tools_update_models != tool_updates
        || configuration_info != 2
        || configuration_notice_sha256.len() != notice_pins.len()
    {
        errors.insert("unexpected_session_metadata_count");
    }
    if !mcp_servers.is_empty() && mcp_servers.len() != ALLOWED_BUILTIN_MCPS.len() {
        errors.insert("incomplete_mcp_inventory");
    }

    let sidecar = read_usage(&usage_path);
    let (usage, usage_models, usage_matches_model) = match sidecar {
        Ok((model, models, usage)) => (
            usage,
            models.clone(),
            model == route_model.as_str() && models.as_slice() == [route_model.as_str()],
        ),
        Err(_) => {
            errors.insert("usage_sidecar_invalid");
            (Usage::default(), Vec::new(), false)
        }
    };
    if !usage_matches_model {
        errors.insert("usage_model_mismatch");
    }

    let call_lifecycle_verified = turn_start_event_id.is_some()
        && call_start_parent_id == turn_start_event_id
        && turn_id.is_some()
        && turn_id == call_turn_id
        && turn_id == call_finish_turn_id
        && turn_id == assistant_turn_id
        && assistant_event_id.is_some()
        && final_result_parent_id == assistant_event_id;
    if !call_lifecycle_verified {
        errors.insert("call_lifecycle_unlinked");
    }

    let served: Vec<String> = served_models.into_iter().collect();
    let served_model = (served.as_slice() == [route_model.as_str()]).then(|| route_model.clone());
    if served_model.is_none() {
        errors.insert("served_model_set_mismatch");
    }
    let usage_cache_read = usage.cache_read_tokens;
    let has_native_tools = !native_tools.is_empty();
    let has_stream_errors = !errors.is_empty();
    let complete = session_starts == 1
        && session_effort_ok
        && selected_model_ok
        && tool_updates == 2
        && tools_update_models == 2
        && mcp_events == 1
        && user_messages == 1
        && turn_starts == 1
        && turn_ends == 1
        && assistant_messages == 1
        && model_calls == 1
        && model_finishes == 1
        && successful_finish
        && final_results == 1
        && successful_result
        && non_byok
        && result_events == 1
        && result_exit_ok
        && instruction_updates == 1
        && usage_checkpoints == 1
        && idle_events == 1
        && !has_native_tools
        && !has_stream_errors
        && assistant_text.as_ref().is_some_and(|text| !text.is_empty())
        && usage_matches_model;
    let mut raw = Map::new();
    if complete && let Some(event_id) = assistant_event_id {
        let completion_id = format!(
            "copilot:{}",
            hex::encode(Sha256::digest(event_id.as_bytes()))
        );
        raw.insert("id".to_owned(), json!(completion_id));
    }
    raw.insert("cli_turns".to_owned(), json!(model_calls));
    raw.insert("served_models".to_owned(), json!(served));
    raw.insert("copilot_provider_id".to_owned(), json!("copilot"));
    raw.insert("copilot_non_byok".to_owned(), json!(non_byok));
    raw.insert(
        "copilot_requested_effort".to_owned(),
        json!(session_effort_ok),
    );
    raw.insert(
        "copilot_tools_disabled".to_owned(),
        json!(!has_native_tools),
    );
    raw.insert(
        "copilot_config_notices_verified".to_owned(),
        json!(
            configuration_notice_sha256.len() == notice_pins.len()
                && configuration_info == 2
                && configuration_notice_sha256
                    .iter()
                    .all(|sha256| notice_pins.contains(&sha256.as_str()))
        ),
    );
    raw.insert(
        "copilot_builtin_skill_catalog_verified".to_owned(),
        json!(skill_catalog_events == 1 && builtin_skill_catalog_verified),
    );
    raw.insert(
        "copilot_empty_custom_agent_catalog_verified".to_owned(),
        json!(custom_agent_catalog_events == 1 && empty_custom_agent_catalog_verified),
    );
    raw.insert(
        "copilot_call_lifecycle_verified".to_owned(),
        json!(call_lifecycle_verified),
    );
    raw.insert(
        "raw_usage".to_owned(),
        json!({
            "current_model": if usage_matches_model { route_model.as_str() } else { "unverified" },
            "input_tokens": usage.input_tokens,
            "output_tokens": usage.output_tokens,
            "cache_read_tokens": usage.cache_read_tokens,
            "cache_write_tokens": usage.cache_write_tokens,
        }),
    );
    raw.insert("usage_models".to_owned(), json!(usage_models));
    if ranked {
        raw.insert("copilot_selected_model".to_owned(), json!(route_model));
        raw.insert(
            "copilot_config_notice_sha256".to_owned(),
            json!(configuration_notice_sha256),
        );
        raw.insert("copilot_session_effort".to_owned(), json!(session_effort));
        if let Some(id) = session_id {
            raw.insert("session_id".to_owned(), json!(id));
        }
        if let Some(usage) = raw.get_mut("raw_usage").and_then(Value::as_object_mut) {
            usage.insert("cached_input_tokens".to_owned(), json!(usage_cache_read));
        }
        if let Some(cost) = premium_request_cost(&usage_path) {
            raw.insert("copilot_premium_request_cost".to_owned(), cost);
        }
        if let Some(signal) = crate::cli::boundary::quota_signal(&status_text) {
            raw.insert("cli_quota_signal".to_owned(), json!(signal));
        }
    }
    if has_native_tools {
        raw.insert("native_tool_activity".to_owned(), Value::Bool(true));
        raw.insert(
            "native_tool_events".to_owned(),
            json!(native_tools.into_iter().collect::<Vec<_>>()),
        );
    }
    if has_stream_errors {
        raw.insert("cli_stream_invalid".to_owned(), Value::Bool(true));
        raw.insert(
            "cli_stream_errors".to_owned(),
            json!(errors.into_iter().collect::<Vec<_>>()),
        );
    }

    ParsedStream {
        complete,
        text: assistant_text,
        served_model,
        usage,
        raw,
        error: (!complete)
            .then_some("Copilot JSONL or usage evidence did not match the registered route"),
    }
}

/// The CLI's own premium-request cost for the session, when its usage file states one.
fn premium_request_cost(path: &Path) -> Option<Value> {
    let text = crate::cli::read_sidecar_text(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value
        .get("totalPremiumRequestCost")
        .filter(|cost| cost.is_number())
        .cloned()
}

fn verify_builtin_skill_catalog(
    event: &Map<String, Value>,
    session_start_id: Option<&str>,
    previous_event_type: Option<&str>,
) -> bool {
    fn exact_keys(value: &Value, expected: &[&str]) -> bool {
        let Some(object) = value.as_object() else {
            return false;
        };
        object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
    }

    const EVENT_KEYS: &[&str] = &["data", "ephemeral", "id", "parentId", "timestamp", "type"];
    const DATA_KEYS: &[&str] = &["errors", "skills", "warnings"];
    const SKILL_KEYS: &[&str] = &[
        "commandName",
        "description",
        "enabled",
        "name",
        "path",
        "source",
        "userInvocable",
    ];

    let event_value = Value::Object(event.clone());
    if !exact_keys(&event_value, EVENT_KEYS)
        || event.get("type").and_then(Value::as_str) != Some("session.skills_loaded")
        || event
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        || event
            .get("timestamp")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        || event.get("ephemeral").and_then(Value::as_bool) != Some(true)
        || !matches!(
            previous_event_type,
            Some("session.start" | "session.custom_agents_updated")
        )
        || event.get("parentId").and_then(Value::as_str) != session_start_id
        || session_start_id.is_none_or(|value| value.trim().is_empty())
    {
        return false;
    }

    let Some(data) = event.get("data") else {
        return false;
    };
    if !exact_keys(data, DATA_KEYS)
        || data
            .get("warnings")
            .and_then(Value::as_array)
            .is_none_or(|items| !items.is_empty())
        || data
            .get("errors")
            .and_then(Value::as_array)
            .is_none_or(|items| !items.is_empty())
    {
        return false;
    }
    let Some(skills) = data.get("skills").and_then(Value::as_array) else {
        return false;
    };
    if skills.len() != ALLOWED_BUILTIN_SKILLS.len() {
        return false;
    }

    let mut names = BTreeSet::new();
    for skill in skills {
        if !exact_keys(skill, SKILL_KEYS)
            || skill.get("source").and_then(Value::as_str) != Some("builtin")
            || skill.get("enabled").and_then(Value::as_bool) != Some(true)
            || skill.get("userInvocable").and_then(Value::as_bool) != Some(false)
        {
            return false;
        }
        let (Some(name), Some(command_name), Some(description), Some(path)) = (
            skill.get("name").and_then(Value::as_str),
            skill.get("commandName").and_then(Value::as_str),
            skill.get("description").and_then(Value::as_str),
            skill.get("path").and_then(Value::as_str),
        ) else {
            return false;
        };
        if name != command_name
            || !ALLOWED_BUILTIN_SKILLS.contains(&name)
            || description.trim().is_empty()
            || !names.insert(name)
        {
            return false;
        }
        let path = Path::new(path);
        let components = path.components().collect::<Vec<_>>();
        if !path.is_absolute()
            || components.iter().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
            || components.len() < 5
            || components[components.len() - 3..]
                != [
                    std::path::Component::Normal(std::ffi::OsStr::new("builtin")),
                    std::path::Component::Normal(std::ffi::OsStr::new(name)),
                    std::path::Component::Normal(std::ffi::OsStr::new("SKILL.md")),
                ]
        {
            return false;
        }
    }
    names.len() == ALLOWED_BUILTIN_SKILLS.len()
        && ALLOWED_BUILTIN_SKILLS
            .iter()
            .all(|name| names.contains(name))
}

fn verify_empty_custom_agent_catalog(
    event: &Map<String, Value>,
    session_start_id: Option<&str>,
    previous_event_type: Option<&str>,
) -> bool {
    fn exact_keys(value: &Value, expected: &[&str]) -> bool {
        let Some(object) = value.as_object() else {
            return false;
        };
        object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
    }

    const EVENT_KEYS: &[&str] = &["data", "ephemeral", "id", "parentId", "timestamp", "type"];
    const DATA_KEYS: &[&str] = &["agents", "errors", "warnings"];
    let event_value = Value::Object(event.clone());
    if !exact_keys(&event_value, EVENT_KEYS)
        || event.get("type").and_then(Value::as_str) != Some("session.custom_agents_updated")
        || event
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        || event
            .get("timestamp")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        || event.get("ephemeral").and_then(Value::as_bool) != Some(true)
        || previous_event_type != Some("session.start")
        || event.get("parentId").and_then(Value::as_str) != session_start_id
        || session_start_id.is_none_or(|value| value.trim().is_empty())
    {
        return false;
    }
    let Some(data) = event.get("data") else {
        return false;
    };
    exact_keys(data, DATA_KEYS)
        && data
            .get("agents")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        && data
            .get("errors")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        && data
            .get("warnings")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
}

fn read_usage(path: &Path) -> anyhow::Result<(String, Vec<String>, Usage)> {
    let text = crate::cli::read_sidecar_text(path)?;
    let value: Value = serde_json::from_str(&text)?;
    let model = value["currentModel"]
        .as_str()
        .context("Copilot usage sidecar has no current model")?
        .to_owned();
    let mut models = value["modelMetrics"]
        .as_object()
        .context("Copilot usage sidecar has no model metrics")?
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    models.sort();
    let count = |key: &str| -> anyhow::Result<u64> {
        value["tokenDetails"][key]["tokenCount"]
            .as_u64()
            .context("Copilot usage sidecar has an invalid token count")
    };
    Ok((
        model,
        models,
        Usage {
            input_tokens: count("input")?,
            output_tokens: count("output")?,
            cache_read_tokens: count("cache_read")?,
            cache_write_tokens: count("cache_write")?,
            reasoning_tokens: 0,
        },
    ))
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CopilotBoundaryAdapter;

impl CliAdapter for CopilotBoundaryAdapter {
    fn kind(&self) -> &'static str {
        CopilotAdapter.kind()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        CopilotAdapter.capabilities()
    }

    fn env_drop(&self) -> &'static [&'static str] {
        CopilotAdapter.env_drop()
    }

    fn env_keep(&self) -> &'static [&'static str] {
        CopilotAdapter.env_keep()
    }

    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        CopilotAdapter.isolate(home)
    }

    fn stale_outputs(&self, io_dir: &Path) -> Vec<PathBuf> {
        CopilotAdapter.stale_outputs(io_dir)
    }

    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        io_dir: &Path,
        work_dir: &Path,
    ) -> Invocation {
        CopilotAdapter.build(config, request, effort, io_dir, work_dir)
    }

    fn parse(
        &self,
        config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        io_dir: &Path,
    ) -> ModelResponse {
        CopilotAdapter.parse(config, result, request, io_dir)
    }
}

impl BoundaryAdapter for CopilotBoundaryAdapter {
    fn managed_policy_paths(&self) -> &'static [&'static str] {
        &[]
    }

    fn helper_executables(&self) -> &'static [&'static str] {
        &[]
    }

    fn output_cap(&self) -> Value {
        json!({"class":"cli_native","setting":null})
    }

    fn client_retry_pins(&self) -> Value {
        json!({"max_adapter_retries":0,"sync_session":"off"})
    }

    fn reports_served_model(&self) -> bool {
        true
    }

    fn reports_tool_list(&self) -> bool {
        false
    }

    fn instruction_placement(&self) -> &'static str {
        "inline_user_text"
    }
}

pub type CopilotBoundaryProvider = BoundaryProvider<CopilotBoundaryAdapter>;

/// `copilot -p` at a process boundary under the ranked and probe profile: the audit
/// boundary's flags (no tools, no custom instructions, no built-in MCP servers, no session
/// sync, no auto-update) with the registered model and effort passed explicitly, the strict
/// phase machine following the session's own selected model, and process spawning off.
/// Quota, rate-limit and paid-overage status stops the call before anything is counted.
#[derive(Debug, Default, Clone, Copy)]
pub struct CopilotRankedAdapter;

impl CliAdapter for CopilotRankedAdapter {
    fn kind(&self) -> &'static str {
        CopilotAdapter.kind()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        CopilotAdapter.capabilities()
    }

    fn env_drop(&self) -> &'static [&'static str] {
        CopilotAdapter.env_drop()
    }

    fn env_drop_prefixes(&self) -> &'static [&'static str] {
        // Bring-your-own-key provider routing and inherited model or permission defaults.
        &[
            "COPILOT_PROVIDER_",
            "COPILOT_MODEL",
            "COPILOT_ALLOW_ALL",
            "COPILOT_CUSTOM_",
        ]
    }

    fn env_keep(&self) -> &'static [&'static str] {
        CopilotAdapter.env_keep()
    }

    fn env_set(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("COPILOT_AUTO_UPDATE", "false"),
            ("COPILOT_ALLOW_PROCESS_SPAWN", "0"),
        ]
    }

    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        CopilotAdapter.isolate(home)
    }

    fn stale_outputs(&self, io_dir: &Path) -> Vec<PathBuf> {
        CopilotAdapter.stale_outputs(io_dir)
    }

    fn system_channel(&self) -> SystemChannel {
        SystemChannel::Inline
    }

    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        io_dir: &Path,
        _work_dir: &Path,
    ) -> Invocation {
        let argv = vec![
            config.binary.clone(),
            "--no-auto-update".to_owned(),
            "--no-color".to_owned(),
            "--no-ask-user".to_owned(),
            "--no-custom-instructions".to_owned(),
            "--disable-builtin-mcps".to_owned(),
            "--disable-client-telemetry".to_owned(),
            "--sync-session=off".to_owned(),
            "--available-tools=none".to_owned(),
            "--model".to_owned(),
            config.model.clone(),
            "--reasoning-effort".to_owned(),
            effort.unwrap_or("__unset_effort__").to_owned(),
            "--output-format=json".to_owned(),
            "--usage-output-file".to_owned(),
            io_dir.join(USAGE_FILE).to_string_lossy().into_owned(),
        ];
        let mut invocation = Invocation::new(argv);
        invocation.stdin = Some(prepend_system(
            &request.system,
            &render_transcript(&request.messages),
        ));
        invocation
    }

    fn parse(
        &self,
        config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        io_dir: &Path,
    ) -> ModelResponse {
        let parsed = parse_route(
            &result.stdout,
            io_dir.join(USAGE_FILE),
            PINNED_CONFIG_NOTICE_SHA256,
            true,
        );
        let mut response = ModelResponse {
            stop_reason: parsed.complete.then(|| "stop".to_owned()),
            served_model: parsed.served_model,
            usage: parsed.usage,
            raw: Some(parsed.raw),
            ..ModelResponse::default()
        };
        if parsed.complete && result.returncode == 0 && !result.timed_out {
            response.text = parsed.text;
        } else {
            let helper = CliProvider::new(*self, config.clone());
            response.error = Some(
                helper.error_text(
                    parsed
                        .error
                        .unwrap_or("Copilot stream did not satisfy the registered boundary"),
                    None,
                    Some(request),
                ),
            );
        }
        response
    }
}

impl BoundaryAdapter for CopilotRankedAdapter {
    fn managed_policy_paths(&self) -> &'static [&'static str] {
        CopilotBoundaryAdapter.managed_policy_paths()
    }

    fn helper_executables(&self) -> &'static [&'static str] {
        CopilotBoundaryAdapter.helper_executables()
    }

    fn output_cap(&self) -> Value {
        CopilotBoundaryAdapter.output_cap()
    }

    fn client_retry_pins(&self) -> Value {
        CopilotBoundaryAdapter.client_retry_pins()
    }

    fn reports_served_model(&self) -> bool {
        true
    }

    fn reports_tool_list(&self) -> bool {
        false
    }

    fn instruction_placement(&self) -> &'static str {
        "inline_user_text"
    }
}

pub type CopilotRankedProvider = BoundaryProvider<CopilotRankedAdapter>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SYNTHETIC_NOTICES: [&str; 2] =
        ["synthetic disabled-tools notice", "synthetic none notice"];

    fn event(kind: &str, data: Value) -> Value {
        json!({"type":kind,"data":data})
    }

    fn builtin_skill_catalog_event() -> Value {
        let skills = ALLOWED_BUILTIN_SKILLS
            .iter()
            .map(|name| {
                json!({
                    "commandName":name,
                    "description":"synthetic builtin skill description",
                    "enabled":true,
                    "name":name,
                    "path":format!("/tmp/copilot-runtime-cache/builtin/{name}/SKILL.md"),
                    "source":"builtin",
                    "userInvocable":false
                })
            })
            .collect::<Vec<_>>();
        json!({
            "type":"session.skills_loaded",
            "data":{"errors":[],"skills":skills,"warnings":[]},
            "ephemeral":true,
            "id":"skills-event-1",
            "parentId":"session-start-1",
            "timestamp":"synthetic-timestamp"
        })
    }

    fn empty_custom_agent_catalog_event() -> Value {
        json!({
            "type":"session.custom_agents_updated",
            "data":{"agents":[],"errors":[],"warnings":[]},
            "ephemeral":true,
            "id":"custom-agents-event-1",
            "parentId":"session-start-1",
            "timestamp":"synthetic-timestamp"
        })
    }

    fn valid_stream_with_skill_catalog() -> String {
        let mut events = valid_stream()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        events[0]["id"] = json!("session-start-1");
        events.insert(1, builtin_skill_catalog_event());
        events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn valid_stream_with_custom_and_skill_catalogs() -> String {
        let mut events = valid_stream()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        events[0]["id"] = json!("session-start-1");
        events.insert(1, empty_custom_agent_catalog_event());
        events.insert(2, builtin_skill_catalog_event());
        events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn parse_synthetic(stdout: &str, usage_path: PathBuf) -> ParsedStream {
        let hashes = SYNTHETIC_NOTICES.map(|message| hex::encode(Sha256::digest(message)));
        let pins = hashes.iter().map(String::as_str).collect::<Vec<_>>();
        parse_stream_with_notice_pins(stdout, usage_path, &pins)
    }

    fn valid_stream() -> String {
        let mut events = vec![
            event(
                "session.start",
                json!({"selectedModel":COPILOT_MODEL,"reasoningEffort":"high"}),
            ),
            event("session.tools_updated", json!({"model":COPILOT_MODEL})),
            event("session.tools_updated", json!({"model":COPILOT_MODEL})),
            event(
                "session.mcp_servers_loaded",
                json!({"servers":ALLOWED_BUILTIN_MCPS.iter().map(|name| json!({"name":name,"status":"disabled"})).collect::<Vec<_>>()}),
            ),
            event(
                "session.info",
                json!({"infoType":"configuration","message":SYNTHETIC_NOTICES[0]}),
            ),
            event(
                "session.info",
                json!({"infoType":"configuration","message":SYNTHETIC_NOTICES[1]}),
            ),
            event(
                "instruction.update",
                json!({"authority":"runtime","boundary":"nextModelRequest","lifetime":"persistent","name":"sandbox-guidance","content":"synthetic only"}),
            ),
            event(
                "user.message",
                json!({"delivery":"idle","hasSubmittedTask":true}),
            ),
            json!({"type":"assistant.turn_start","id":"turn-event-1","data":{"turnId":"turn-1"}}),
            json!({"type":"model.call_start","parentId":"turn-event-1","data":{"model":COPILOT_MODEL,"turnId":"turn-1"}}),
            event("assistant.message_start", json!({"messageId":"m1"})),
            event(
                "assistant.message_delta",
                json!({"deltaContent":"synthetic fragment"}),
            ),
            event(
                "model.call_finished",
                json!({"outcome":"success","containsBuiltInFileEditRequest":false,"turnId":"turn-1"}),
            ),
            json!({"type":"assistant.message","id":"assistant-event-1","data":{"model":COPILOT_MODEL,"providerId":"copilot","content":"synthetic answer","toolRequests":[],"turnId":"turn-1"}}),
            event(
                "assistant.reasoning",
                json!({"model":COPILOT_MODEL,"isByok":false,"content":"synthetic reasoning"}),
            ),
            json!({"type":"model.call_final_result","parentId":"assistant-event-1","data":{"model":COPILOT_MODEL,"result":"success","isByok":false}}),
            event("assistant.turn_end", json!({})),
            event("session.usage_checkpoint", json!({})),
            event("assistant.idle", json!({})),
            json!({"type":"result","exitCode":0,"usage":{}}),
        ];
        events
            .drain(..)
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    fn usage(path: &Path) {
        fs::write(
            path,
            json!({
                "currentModel":COPILOT_MODEL,
                "modelMetrics":{"gemini-4-neon":{}},
                "tokenDetails":{
                    "input":{"tokenCount":11},
                    "output":{"tokenCount":7},
                    "cache_read":{"tokenCount":3},
                    "cache_write":{"tokenCount":1}
                }
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn synthetic_clean_native_route_reparses_without_reasoning_or_tool_leakage() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let parsed = parse_synthetic(&valid_stream(), dir.path().join(USAGE_FILE));
        assert!(parsed.complete, "{:?}", parsed.raw);
        assert_eq!(parsed.text.as_deref(), Some("synthetic answer"));
        assert_eq!(parsed.served_model.as_deref(), Some(COPILOT_MODEL));
        assert_eq!(parsed.usage.input_tokens, 11);
        assert_eq!(parsed.usage.output_tokens, 7);
        assert_eq!(parsed.raw["cli_turns"], 1);
        assert_eq!(parsed.raw["served_models"], json!([COPILOT_MODEL]));
        assert_eq!(parsed.raw["copilot_call_lifecycle_verified"], true);
        assert!(parsed.raw["id"].as_str().is_some_and(|id| {
            id.strip_prefix("copilot:").is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        }));
        assert!(!parsed.raw.contains_key("native_tool_activity"));
        let raw = serde_json::to_string(&parsed.raw).unwrap();
        assert!(!raw.contains("synthetic reasoning"));
        assert!(!raw.contains("synthetic fragment"));
    }

    #[test]
    fn known_builtin_skill_catalog_is_normalized_without_retaining_paths_or_text() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let parsed = parse_synthetic(
            &valid_stream_with_skill_catalog(),
            dir.path().join(USAGE_FILE),
        );
        assert!(parsed.complete, "{:?}", parsed.raw);
        assert_eq!(parsed.raw["copilot_builtin_skill_catalog_verified"], true);
        assert!(!parsed.raw.contains_key("native_tool_activity"));
        let normalized = serde_json::to_string(&parsed.raw).unwrap();
        assert!(!normalized.contains("copilot-runtime-cache"));
        assert!(!normalized.contains("synthetic builtin skill description"));
    }

    #[test]
    fn skill_catalog_mutations_fail_closed_without_retaining_mutated_values() {
        let mutations: [(&str, fn(&mut Value)); 8] = [
            ("source", |event| {
                event["data"]["skills"][0]["source"] = json!("user")
            }),
            ("alias", |event| {
                event["data"]["skills"][0]["commandName"] = json!("gpr")
            }),
            ("disabled", |event| {
                event["data"]["skills"][0]["enabled"] = json!(false)
            }),
            ("invocable", |event| {
                event["data"]["skills"][0]["userInvocable"] = json!(true)
            }),
            ("warning", |event| {
                event["data"]["warnings"] = json!(["synthetic warning text"])
            }),
            ("path_suffix", |event| {
                event["data"]["skills"][0]["path"] = json!("/tmp/cache/user/SKILL.md")
            }),
            ("extra_field", |event| event["data"]["extra"] = json!(true)),
            ("parent", |event| event["parentId"] = json!("other-session")),
        ];
        for (label, mutate) in mutations {
            let dir = tempfile::tempdir().unwrap();
            usage(&dir.path().join(USAGE_FILE));
            let mut events = valid_stream_with_skill_catalog()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>();
            mutate(&mut events[1]);
            let stdout = events
                .into_iter()
                .map(|event| event.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
            assert!(!parsed.complete, "mutation {label} unexpectedly passed");
            assert_eq!(parsed.raw["copilot_builtin_skill_catalog_verified"], false);
            let normalized = serde_json::to_string(&parsed.raw).unwrap();
            assert!(!normalized.contains("synthetic warning text"));
            assert!(!normalized.contains("/tmp/cache/user"));
            assert!(!normalized.contains("other-session"));
        }
    }

    #[test]
    fn duplicate_or_late_skill_catalogs_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream_with_skill_catalog()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        events.insert(2, builtin_skill_catalog_event());
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(parsed.raw["copilot_builtin_skill_catalog_verified"], false);
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("duplicate_skill_catalog"))
        );

        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream_with_skill_catalog()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let catalog = events.remove(1);
        let user_index = events
            .iter()
            .position(|event| event["type"] == "user.message")
            .unwrap();
        events.insert(user_index + 1, catalog);
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(parsed.raw["copilot_builtin_skill_catalog_verified"], false);
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("event_out_of_order"))
        );
    }

    #[test]
    fn empty_custom_agent_catalog_may_precede_the_bound_builtin_skill_catalog() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let parsed = parse_synthetic(
            &valid_stream_with_custom_and_skill_catalogs(),
            dir.path().join(USAGE_FILE),
        );
        assert!(parsed.complete, "{:?}", parsed.raw);
        assert_eq!(
            parsed.raw["copilot_empty_custom_agent_catalog_verified"],
            true
        );
        assert_eq!(parsed.raw["copilot_builtin_skill_catalog_verified"], true);
        assert!(!parsed.raw.contains_key("native_tool_activity"));
        let normalized = serde_json::to_string(&parsed.raw).unwrap();
        assert!(!normalized.contains("custom-agents-event"));
        assert!(!normalized.contains("copilot-runtime-cache"));
    }

    #[test]
    fn custom_agent_catalog_mutations_fail_closed() {
        let mutations: [(&str, fn(&mut Value)); 6] = [
            ("nonempty agents", |event| {
                event["data"]["agents"] = json!([{"name":"synthetic"}])
            }),
            ("warning", |event| {
                event["data"]["warnings"] = json!(["synthetic warning"])
            }),
            ("error", |event| {
                event["data"]["errors"] = json!(["synthetic error"])
            }),
            ("wrong parent", |event| {
                event["parentId"] = json!("other-session")
            }),
            ("wrong ephemeral", |event| event["ephemeral"] = json!(false)),
            ("extra data", |event| {
                event["data"]["unexpected"] = json!(true)
            }),
        ];
        for (label, mutate) in mutations {
            let dir = tempfile::tempdir().unwrap();
            usage(&dir.path().join(USAGE_FILE));
            let mut events = valid_stream_with_custom_and_skill_catalogs()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>();
            mutate(&mut events[1]);
            let stdout = events
                .into_iter()
                .map(|event| event.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
            assert!(!parsed.complete, "mutation {label} unexpectedly passed");
            assert_eq!(
                parsed.raw["copilot_empty_custom_agent_catalog_verified"],
                false
            );
            let normalized = serde_json::to_string(&parsed.raw).unwrap();
            assert!(!normalized.contains("synthetic warning"));
            assert!(!normalized.contains("synthetic error"));
        }

        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream_with_custom_and_skill_catalogs()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        events.insert(2, empty_custom_agent_catalog_event());
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(
            parsed.raw["copilot_empty_custom_agent_catalog_verified"],
            false
        );
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("duplicate_custom_agent_catalog"))
        );
    }

    #[test]
    fn production_parser_requires_the_two_pinned_configuration_notices() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let parsed = parse_stream(&valid_stream(), dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(parsed.raw["cli_stream_invalid"], true);
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("unrecognized_configuration_notice"))
        );
    }

    #[test]
    fn terminal_result_must_follow_the_complete_core_event_sequence() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let terminal = events.pop().unwrap();
        events.insert(0, terminal);
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(parsed.raw["cli_stream_invalid"], true);
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("event_after_terminal_result"))
        );
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("event_out_of_order"))
        );
    }

    #[test]
    fn call_events_must_share_the_reported_turn_and_parent_links() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let finish = events
            .iter_mut()
            .find(|event| event["type"] == "model.call_finished")
            .unwrap();
        finish["data"]["turnId"] = json!("other-turn");
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(parsed.raw["copilot_call_lifecycle_verified"], false);
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("call_lifecycle_unlinked"))
        );
    }

    #[test]
    fn missing_file_edit_status_is_not_treated_as_false() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let finish = events
            .iter_mut()
            .find(|event| event["type"] == "model.call_finished")
            .unwrap();
        finish["data"]
            .as_object_mut()
            .unwrap()
            .remove("containsBuiltInFileEditRequest");
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(parsed.raw["cli_stream_invalid"], true);
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("file_edit_status_unreported"))
        );
    }

    #[test]
    fn unknown_events_fail_closed_without_claiming_native_tool_activity() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        events.insert(
            events.len() - 1,
            event("future.event", json!({"safe":true})),
        );
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert!(!parsed.raw.contains_key("native_tool_activity"));
        assert_eq!(parsed.raw["cli_stream_invalid"], true);
        assert!(
            parsed.raw["cli_stream_errors"]
                .as_array()
                .unwrap()
                .contains(&json!("unknown_event"))
        );
    }

    #[test]
    fn tool_requests_and_active_mcp_are_distinct_from_unknown_streams() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let assistant = events
            .iter_mut()
            .find(|event| event["type"] == "assistant.message")
            .unwrap();
        assistant["data"]["toolRequests"] = json!([{"toolName":"shell"}]);
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(parsed.raw["native_tool_activity"], true);
        assert!(!parsed.raw.contains_key("cli_stream_invalid"));
    }

    #[test]
    fn non_byok_model_alias_and_effort_mismatch_cannot_complete() {
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE));
        let mut events = valid_stream()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let final_result = events
            .iter_mut()
            .find(|event| event["type"] == "model.call_final_result")
            .unwrap();
        final_result["data"]["isByok"] = json!(true);
        let start = events
            .iter_mut()
            .find(|event| event["type"] == "session.start")
            .unwrap();
        start["data"]["reasoningEffort"] = json!("medium");
        let stdout = events
            .into_iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_synthetic(&stdout, dir.path().join(USAGE_FILE));
        assert!(!parsed.complete);
        assert_eq!(parsed.raw["copilot_non_byok"], false);
        assert_eq!(parsed.raw["copilot_requested_effort"], false);
    }

    #[test]
    fn generated_command_is_native_model_high_and_tool_disabled() {
        let adapter = CopilotAdapter;
        let config = CliConfig::new(COPILOT_MODEL, "/native/copilot", 60.0);
        let built = adapter.build(
            &config,
            &ModelRequest::default(),
            Some("high"),
            Path::new("/tmp/io"),
            Path::new("/tmp/work"),
        );
        assert_eq!(built.argv[0], "/native/copilot");
        assert!(
            built
                .argv
                .windows(2)
                .any(|args| args == ["--model", COPILOT_MODEL])
        );
        assert!(built.argv.contains(&"--available-tools=none".to_owned()));
        assert!(built.argv.contains(&"--disable-builtin-mcps".to_owned()));
        assert!(
            built
                .argv
                .windows(2)
                .any(|args| args == ["--reasoning-effort", "high"])
        );
        assert!(built.stdin.is_some());
        let failed = adapter.build(
            &config,
            &ModelRequest::default(),
            Some("medium"),
            Path::new("/tmp/io"),
            Path::new("/tmp/work"),
        );
        assert!(
            failed
                .argv
                .windows(2)
                .any(|args| args == ["--reasoning-effort", "__invalid_effort__"])
        );
    }
}

#[cfg(test)]
mod ranked_tests {
    use super::*;
    use serde_json::json;

    fn event(kind: &str, data: Value) -> Value {
        json!({"type":kind,"data":data})
    }

    /// A clean Copilot stream for `model` at `effort`, with `extra` events before the
    /// terminal result. The configuration notices are synthetic: the ranked route records
    /// their digests instead of requiring the audit pins.
    pub(crate) fn ranked_stream(model: &str, effort: &str, extra: &[Value]) -> String {
        let mut events = vec![
            json!({"type":"session.start","id":"session-start-1",
                "data":{"selectedModel":model,"reasoningEffort":effort,"sessionId":"session-1"}}),
            event("session.tools_updated", json!({"model":model})),
            event("session.tools_updated", json!({"model":model})),
            event(
                "session.mcp_servers_loaded",
                json!({"servers":ALLOWED_BUILTIN_MCPS.iter().map(|name| json!({"name":name,"status":"disabled"})).collect::<Vec<_>>()}),
            ),
            event(
                "session.info",
                json!({"infoType":"configuration","message":"synthetic notice one"}),
            ),
            event(
                "session.info",
                json!({"infoType":"configuration","message":"synthetic notice two"}),
            ),
            event(
                "instruction.update",
                json!({"authority":"runtime","boundary":"nextModelRequest","lifetime":"persistent","name":"sandbox-guidance"}),
            ),
            event(
                "user.message",
                json!({"delivery":"idle","hasSubmittedTask":true}),
            ),
            json!({"type":"assistant.turn_start","id":"turn-event-1","data":{"turnId":"turn-1"}}),
            json!({"type":"model.call_start","parentId":"turn-event-1","data":{"model":model,"turnId":"turn-1"}}),
            event("assistant.message_start", json!({"messageId":"m1"})),
            event(
                "assistant.message_delta",
                json!({"deltaContent":"fragment"}),
            ),
            event(
                "model.call_finished",
                json!({"outcome":"success","containsBuiltInFileEditRequest":false,"turnId":"turn-1"}),
            ),
            json!({"type":"assistant.message","id":"assistant-event-1","data":{"model":model,"providerId":"copilot","content":"synthetic answer","toolRequests":[],"turnId":"turn-1"}}),
            json!({"type":"model.call_final_result","parentId":"assistant-event-1","data":{"model":model,"result":"success","isByok":false}}),
            event("assistant.turn_end", json!({})),
            event("session.usage_checkpoint", json!({})),
            event("assistant.idle", json!({})),
        ];
        events.extend(extra.iter().cloned());
        events.push(json!({"type":"result","exitCode":0}));
        events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn usage(path: &Path, model: &str) {
        fs::write(
            path,
            json!({"currentModel":model,"modelMetrics":{model:{}},"totalPremiumRequestCost":1,
                "tokenDetails":{"input":{"tokenCount":11},"output":{"tokenCount":7},
                    "cache_read":{"tokenCount":3},"cache_write":{"tokenCount":0}}})
            .to_string(),
        )
        .unwrap();
    }

    fn parse(stdout: &str, model: &str, write_usage: bool) -> ParsedStream {
        let dir = tempfile::tempdir().unwrap();
        if write_usage {
            usage(&dir.path().join(USAGE_FILE), model);
        }
        parse_route(
            stdout,
            dir.path().join(USAGE_FILE),
            PINNED_CONFIG_NOTICE_SHA256,
            true,
        )
    }

    #[test]
    fn ranked_route_follows_the_session_model_and_records_effort() {
        let parsed = parse(&ranked_stream("gpt-test", "medium", &[]), "gpt-test", true);
        assert!(parsed.complete, "{:?}", parsed.raw);
        assert_eq!(parsed.raw["copilot_selected_model"], "gpt-test");
        assert_eq!(parsed.raw["copilot_session_effort"], "medium");
        assert_eq!(parsed.raw["served_models"], json!(["gpt-test"]));
        assert_eq!(parsed.raw["cli_turns"], 1);
        assert_eq!(parsed.raw["raw_usage"]["cached_input_tokens"], 3);
        assert_eq!(parsed.raw["copilot_premium_request_cost"], 1);
        assert_eq!(parsed.raw["copilot_config_notices_verified"], false);
        assert_eq!(
            parsed.raw["copilot_config_notice_sha256"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(parsed.raw["session_id"].as_str().unwrap().len() == 64);
        assert!(parsed.raw.get("cli_quota_signal").is_none());
        // The audit route still refuses the same stream: its model and notices are pinned.
        let dir = tempfile::tempdir().unwrap();
        usage(&dir.path().join(USAGE_FILE), "gpt-test");
        let audit = parse_stream(
            &ranked_stream("gpt-test", "medium", &[]),
            dir.path().join(USAGE_FILE),
        );
        assert!(!audit.complete);
    }

    #[test]
    fn ranked_route_voids_a_served_model_that_differs_from_the_session() {
        let stream = ranked_stream("gpt-test", "high", &[]).replace(
            r#""providerId":"copilot""#,
            r#""providerId":"copilot","model":"other-model""#,
        );
        // The duplicated key makes serde keep the last value: the answer names another model.
        let parsed = parse(&stream, "gpt-test", true);
        assert!(!parsed.complete);
        assert!(
            parsed.raw["served_models"]
                .as_array()
                .unwrap()
                .contains(&json!("other-model"))
        );
    }

    #[test]
    fn ranked_route_flags_tools_quota_overage_and_malformed_streams() {
        let tools = ranked_stream("gpt-test", "high", &[]).replace(
            r#""toolRequests":[]"#,
            r#""toolRequests":[{"name":"shell"}]"#,
        );
        let parsed = parse(&tools, "gpt-test", true);
        assert_eq!(parsed.raw["native_tool_activity"], true);
        assert!(!parsed.complete);

        let limited = ranked_stream(
            "gpt-test",
            "high",
            &[event(
                "session.error",
                json!({"errorType":"rate_limit","message":"You've hit your rate limit."}),
            )],
        );
        let parsed = parse(&limited, "gpt-test", true);
        assert_eq!(parsed.raw["cli_quota_signal"], "rate_limit");

        let overage = ranked_stream(
            "gpt-test",
            "high",
            &[event(
                "session.info",
                json!({"infoType":"quota","message":"Plan: additional usage"}),
            )],
        );
        let parsed = parse(&overage, "gpt-test", true);
        assert_eq!(
            parsed.raw["cli_quota_signal"],
            "paid_overage_or_premium_allowance"
        );

        // Model output that talks about quotas is never read as a stop.
        let chatty = ranked_stream("gpt-test", "high", &[])
            .replace("synthetic answer", "your quota and rate limit are fine");
        let parsed = parse(&chatty, "gpt-test", true);
        assert!(parsed.complete);
        assert!(parsed.raw.get("cli_quota_signal").is_none());

        let malformed = format!("{}\nnot json", ranked_stream("gpt-test", "high", &[]));
        let parsed = parse(&malformed, "gpt-test", true);
        assert_eq!(parsed.raw["cli_stream_invalid"], true);

        let missing_usage = parse(&ranked_stream("gpt-test", "high", &[]), "gpt-test", false);
        assert!(!missing_usage.complete);
    }

    #[test]
    fn ranked_build_passes_model_effort_and_turns_spawning_off() {
        let config = CliConfig::new("gpt-test", "/native/copilot", 60.0);
        let dir = tempfile::tempdir().unwrap();
        let invocation = CopilotRankedAdapter.build(
            &config,
            &ModelRequest::default(),
            Some("medium"),
            dir.path(),
            dir.path(),
        );
        let argv = invocation.argv.join(" ");
        assert!(argv.contains("--model gpt-test --reasoning-effort medium"));
        assert!(argv.contains("--available-tools=none"));
        assert!(argv.contains("--no-custom-instructions"));
        assert!(
            CopilotRankedAdapter
                .env_set()
                .contains(&("COPILOT_ALLOW_PROCESS_SPAWN", "0"))
        );
        let provider = CliProvider::new(CopilotRankedAdapter, config);
        let env = provider.child_env(Some(
            &[
                ("COPILOT_GITHUB_TOKEN", "synthetic"),
                ("COPILOT_PROVIDER_BASE_URL", "http://byok.invalid"),
                ("GH_TOKEN", "synthetic"),
                ("PATH", "/usr/bin"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        ));
        assert!(env.contains_key("COPILOT_GITHUB_TOKEN"));
        assert!(!env.contains_key("COPILOT_PROVIDER_BASE_URL"));
        assert!(!env.contains_key("GH_TOKEN"));
    }
}
