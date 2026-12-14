//! `codex exec` (OpenAI Codex CLI, headless) provider.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::base::{ModelRequest, ModelResponse, SystemChannel, Usage};
use crate::cli::boundary::{BoundaryAdapter, BoundaryProvider, private_tmpdir};
use crate::cli::{
    CallDirGuard, CliAdapter, CliConfig, CliProvider, Invocation, Isolation, as_dict, as_int,
    link_credentials, prepend_system, read_sidecar_text, render_transcript, run_offline_subcommand,
    visit_jsonl,
};
use crate::subprocess::{ProcessResult, user_home_dir};

pub const OUTPUT_FILE: &str = "last_message.txt";
pub const DEFAULT_EFFORT: &str = "medium";
const MAX_RETAINED_RAW_USAGE_EVENTS: usize = 32;

pub const DISABLED_FEATURES: &[&str] = &[
    "apps",
    "plugins",
    "remote_plugin",
    "plugin_hooks",
    "recommended_plugins",
    "tool_suggest",
    "shell_tool",
    "unified_exec",
    "js_repl",
    "view_image",
    "memories",
    "hooks",
    "skill_search",
    "skill_mcp_dependency_install",
    "multi_agent",
    "multi_agent_v2",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "image_generation",
    "web_search_request",
    "web_search_cached",
    "standalone_web_search",
    "search_tool",
    "tool_search",
    "sleep_tool",
    "request_permissions_tool",
    "goals",
    "workspace_dependencies",
];

pub const CONFIG_OVERRIDES: &[&str] = &[
    "skills.bundled.enabled=false",
    "skills.include_instructions=false",
    "web_search=\"disabled\"",
];

#[must_use]
pub fn real_codex_home() -> PathBuf {
    if let Ok(configured) = std::env::var("CODEX_HOME")
        && !configured.is_empty()
    {
        return PathBuf::from(configured);
    }
    user_home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".codex")
}

fn event_error(event: &Map<String, Value>) -> Option<String> {
    let kind = event.get("type").and_then(Value::as_str)?;
    if kind == "error" {
        let msg = event.get("message").and_then(Value::as_str).unwrap_or("");
        return Some(if msg.is_empty() {
            "error event".to_string()
        } else {
            msg.to_string()
        });
    }
    if kind == "turn.failed" {
        let err_map = as_dict(event.get("error"));
        let msg = err_map.get("message").and_then(Value::as_str).unwrap_or("");
        return Some(if msg.is_empty() {
            "turn failed".to_string()
        } else {
            msg.to_string()
        });
    }
    None
}

fn agent_message(event: &Map<String, Value>) -> Option<String> {
    if event.get("type").and_then(Value::as_str) != Some("item.completed") {
        return None;
    }
    let item = as_dict(event.get("item"));
    let item_kind = item
        .get("type")
        .or_else(|| item.get("item_type"))
        .and_then(Value::as_str);
    if matches!(item_kind, Some("agent_message" | "assistant_message")) {
        return item.get("text").and_then(Value::as_str).map(str::to_string);
    }
    None
}

fn is_codex_discovery_mcp_tool(item: &Map<String, Value>) -> bool {
    item.get("server").and_then(Value::as_str) == Some("codex")
        && matches!(
            item.get("tool").and_then(Value::as_str),
            Some("list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource")
        )
}

fn is_empty_codex_mcp_result(item: &Map<String, Value>) -> bool {
    let status = item.get("status").and_then(Value::as_str);
    if status == Some("failed") {
        return true;
    }
    if status != Some("completed") {
        return false;
    }
    let Some(result) = item.get("result") else {
        return false;
    };
    let Some(result_obj) = result.as_object() else {
        return false;
    };
    let Some(content) = result_obj.get("content").and_then(Value::as_array) else {
        return false;
    };
    if content.is_empty() {
        return true;
    }
    if content.len() != 1 {
        return false;
    }
    let Some(entry) = content[0].as_object() else {
        return false;
    };
    if entry.get("type").and_then(Value::as_str) != Some("text") {
        return false;
    }
    let Some(raw_text) = entry.get("text").and_then(Value::as_str) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(raw_text) else {
        return false;
    };
    let Some(obj) = parsed.as_object() else {
        return false;
    };
    let empty_resources = obj
        .get("resources")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);
    let empty_templates = obj
        .get("resourceTemplates")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);
    (empty_resources && obj.len() == 1) || (empty_templates && obj.len() == 1)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CodexAdapter;

impl CliAdapter for CodexAdapter {
    fn kind(&self) -> &'static str {
        "codex_cli"
    }

    fn env_drop(&self) -> &'static [&'static str] {
        &["OPENAI_BASE_URL", "OPENAI_API_KEY", "CODEX_HOME"]
    }

    fn env_drop_prefixes(&self) -> &'static [&'static str] {
        &["CODEX_", "OPENAI_"]
    }

    fn stale_outputs(&self, io_dir: &Path) -> Vec<PathBuf> {
        vec![io_dir.join(OUTPUT_FILE)]
    }

    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        let private = home.join(".codex");
        let links = link_credentials(&real_codex_home(), &private, &["auth.json"], &[])?;
        let mut env = BTreeMap::new();
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        env.insert(
            "CODEX_HOME".to_string(),
            private.to_string_lossy().into_owned(),
        );
        Ok(Isolation { env, links })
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
        work_dir: &Path,
    ) -> Invocation {
        let prompt = prepend_system(&request.system, &render_transcript(&request.messages));
        let mut argv = vec![
            config.binary.clone(),
            "exec".to_string(),
            "-m".to_string(),
            config.model.clone(),
        ];
        if let Some(eff) = effort {
            argv.push("-c".to_string());
            argv.push(format!("model_reasoning_effort=\"{eff}\""));
        }
        argv.extend([
            "-s".to_string(),
            "read-only".to_string(),
            "--skip-git-repo-check".to_string(),
            "--ephemeral".to_string(),
            "--ignore-user-config".to_string(),
            "--ignore-rules".to_string(),
        ]);
        for feature in DISABLED_FEATURES {
            argv.push("--disable".to_string());
            argv.push((*feature).to_string());
        }
        for ov in CONFIG_OVERRIDES {
            argv.push("-c".to_string());
            argv.push((*ov).to_string());
        }
        argv.push("--json".to_string());
        argv.push("-o".to_string());
        argv.push(io_dir.join(OUTPUT_FILE).to_string_lossy().into_owned());

        argv.push("-C".to_string());
        argv.push(work_dir.to_string_lossy().into_owned());
        argv.push("-".to_string());

        Invocation {
            argv,
            stdin: Some(prompt),
            raw: Map::new(),
            home_files: BTreeMap::new(),
        }
    }

    fn parse(
        &self,
        _config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        io_dir: &Path,
    ) -> ModelResponse {
        let helper = CliProvider::new(*self, CliConfig::new("", "", 0.0));
        let mut usage = Usage::default();
        let mut raw = Map::new();
        let mut raw_usage: VecDeque<Value> = VecDeque::new();
        let mut last_error: Option<String> = None;
        let mut streamed_text: Option<String> = None;
        let mut turn_completed = false;
        let mut native_tool_events: BTreeSet<String> = BTreeSet::new();
        let mut pending_codex_discovery_ids: BTreeSet<String> = BTreeSet::new();

        visit_jsonl(&result.stdout, |event| {
            let kind = event.get("type").and_then(Value::as_str);
            if kind == Some("thread.started")
                && let Some(tid) = event.get("thread_id")
                && !tid.is_null()
                && tid != &Value::String(String::new())
            {
                raw.insert("thread_id".to_string(), tid.clone());
            } else if kind == Some("turn.completed") {
                turn_completed = true;
                let counts = as_dict(event.get("usage"));
                if raw_usage.len() == MAX_RETAINED_RAW_USAGE_EVENTS {
                    raw_usage.pop_front();
                }
                raw_usage.push_back(Value::Object(counts.clone()));
                let total_in = as_int(counts.get("input_tokens"));
                let cached = as_int(counts.get("cached_input_tokens")).min(total_in);
                usage.add(&Usage {
                    input_tokens: total_in - cached,
                    cache_read_tokens: cached,
                    cache_write_tokens: 0,
                    output_tokens: as_int(counts.get("output_tokens")),
                    reasoning_tokens: as_int(counts.get("reasoning_output_tokens")),
                });
            } else if matches!(
                kind,
                Some("item.started" | "item.updated" | "item.completed")
            ) && let Some(item_obj) = event.get("item").and_then(Value::as_object)
                && let Some(item_kind) = item_obj
                    .get("type")
                    .or_else(|| item_obj.get("item_type"))
                    .and_then(Value::as_str)
            {
                if matches!(
                    item_kind,
                    "command_execution"
                        | "file_change"
                        | "dynamic_tool_call"
                        | "web_search"
                        | "collab_tool_call"
                ) {
                    raw.insert(
                        crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                        Value::Bool(true),
                    );
                    native_tool_events.insert(item_kind.to_owned());
                } else if item_kind == "mcp_tool_call" {
                    if is_codex_discovery_mcp_tool(item_obj) {
                        let item_id = item_obj.get("id").and_then(Value::as_str);
                        if kind == Some("item.completed") {
                            if let Some(id) = item_id {
                                pending_codex_discovery_ids.remove(id);
                            }
                            if !is_empty_codex_mcp_result(item_obj) {
                                raw.insert(
                                    crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                                    Value::Bool(true),
                                );
                                native_tool_events.insert(item_kind.to_owned());
                            }
                        } else if let Some(id) = item_id {
                            pending_codex_discovery_ids.insert(id.to_owned());
                        } else {
                            raw.insert(
                                crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                                Value::Bool(true),
                            );
                            native_tool_events.insert(item_kind.to_owned());
                        }
                    } else {
                        raw.insert(
                            crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                            Value::Bool(true),
                        );
                        native_tool_events.insert(item_kind.to_owned());
                    }
                } else if let Some(message) = agent_message(event) {
                    streamed_text = Some(message);
                }
            } else if let Some(err) = event_error(event) {
                last_error = Some(err);
            }
        });
        if !pending_codex_discovery_ids.is_empty() {
            raw.insert(
                crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                Value::Bool(true),
            );
            native_tool_events.insert("mcp_tool_call".to_owned());
        }

        let (sidecar_text, output_file_rejected) =
            match read_sidecar_text(&io_dir.join(OUTPUT_FILE)) {
                Ok(sidecar) => (Some(sidecar), false),
                Err(error) if error.kind() == ErrorKind::NotFound => (None, false),
                Err(_) => (None, true),
            };
        // Preserve the full visible reply without trimming, and keep a present empty or
        // whitespace-only message distinct from a missing transport event (SPEC-v5.2 §3.1, §7.1).
        let text = match (sidecar_text, streamed_text) {
            (Some(sidecar), Some(streamed)) if sidecar.is_empty() && !streamed.is_empty() => {
                Some(streamed)
            }
            (Some(sidecar), None) if sidecar.is_empty() && !turn_completed => None,
            (Some(sidecar), _) => Some(sidecar),
            (None, Some(streamed)) => Some(streamed),
            (None, None) => None,
        };
        if !native_tool_events.is_empty() {
            raw.insert(
                crate::base::NATIVE_TOOL_EVENTS.to_owned(),
                Value::Array(native_tool_events.into_iter().map(Value::String).collect()),
            );
        }
        if !raw_usage.is_empty() {
            raw.insert(
                "raw_usage".to_string(),
                Value::Array(raw_usage.into_iter().collect()),
            );
        }
        if output_file_rejected {
            raw.insert("output_file_rejected".to_string(), Value::Bool(true));
        }

        let missing_text = text.is_none();
        let mut response = ModelResponse {
            text,
            usage,
            stop_reason: if turn_completed {
                Some("completed".to_string())
            } else {
                None
            },
            raw: if raw.is_empty() { None } else { Some(raw) },
            ..ModelResponse::default()
        };

        if missing_text {
            let reason = if output_file_rejected {
                "final output sidecar was rejected"
            } else {
                last_error.as_deref().unwrap_or("no final message")
            };
            response.error = Some(helper.error_text(reason, Some(result), Some(request)));
            return response;
        }

        if result.returncode != 0 && !turn_completed {
            let reason = last_error
                .as_deref()
                .unwrap_or("exited without completing the turn");
            response.error = Some(helper.error_text(reason, Some(result), Some(request)));
            return response;
        }

        response
    }
}

pub type CodexCliProvider = CliProvider<CodexAdapter>;

/// The feature that lets the Codex client reconnect a dropped stream without limit.
pub const RETRY_FEATURE: &str = "unbounded_connection_retries";
/// Item kinds that are the model's own words. Every other item kind, `mcp_tool_call`
/// included, is tool activity at the boundary, where no tool is offered at all.
const TEXT_ITEMS: &[&str] = &["agent_message", "assistant_message", "reasoning"];
/// Top-level `codex exec --json` events that frame a turn and carry nothing else.
const FRAME_EVENTS: &[&str] = &["thread.started", "turn.started"];

/// Features the v5.3 invocation disables that codex-cli 0.172.0 no longer honours: it reports
/// each as deprecated (`web_search="disabled"` already turns web search off) in an `error`
/// item. The boundary does not pass them.
pub const BOUNDARY_OMITTED_FEATURES: &[&str] = &["web_search_request", "web_search_cached"];

/// The configuration notices codex-cli 0.172.0 emits as `error` items, verbatim, by feature.
/// Any other `error` item, such as the WebSocket-to-HTTPS fallback, is a retry or stream
/// error.
const CONFIG_NOTICES: &[(&str, &str)] = &[
    (
        "web_search_cached",
        "`[features].web_search_cached` is deprecated because web search is enabled by default. (Set `web_search` to `\"live\"`, `\"indexed\"`, `\"cached\"`, or `\"disabled\"` at the top level (or under a profile) in config.toml if you want to override it.)",
    ),
    (
        "web_search_request",
        "`[features].web_search_request` is deprecated because web search is enabled by default. (Set `web_search` to `\"live\"`, `\"indexed\"`, `\"cached\"`, or `\"disabled\"` at the top level (or under a profile) in config.toml if you want to override it.)",
    ),
];

/// Settings only the boundary passes. With them and the derived model catalog, codex-cli
/// 0.172.0 offers the model no tool and adds no permission, collaboration-mode, apps or
/// environment (working directory, date) message of its own.
pub const BOUNDARY_CONFIG_OVERRIDES: &[&str] = &[
    "tools.experimental_request_user_input={enabled=false}",
    "include_permissions_instructions=false",
    "include_collaboration_mode_instructions=false",
    "include_apps_instructions=false",
    "include_environment_context=false",
];

/// The derived model catalog, relative to the call's private home.
pub const BOUNDARY_CATALOG_FILE: &str = ".codex/identitybench-model-catalog.json";
/// Catalog fields of a bundled model entry that give the model tools of their own: code mode
/// (`exec`, with `apply_patch`, the MCP-resource tools and `clock` nested in it), the
/// multi-agent collaboration tools, the `apply_patch` tool and the experimental tools.
pub const CATALOG_TOOL_FIELDS: &[&str] = &[
    "tool_mode",
    "multi_agent_version",
    "multi_agent_reasoning_effort",
    "multi_agent_tools_in_code_mode",
    "apply_patch_tool_type",
];
/// A catalog the CLI refuses to load: written when the derived one is unavailable or would
/// offer a tool, so that the call fails before any request is sent.
const REFUSED_CATALOG: &str = "{\"models\":[]}";
const OFFLINE_TIMEOUT: Duration = Duration::from_secs(60);
const OFFLINE_CAPTURE_BYTES: usize = 16 * 1024 * 1024;

/// `text` as a TOML basic string, for a `-c key=value` override whose value must never fall
/// back to a raw literal. Quotes, backslashes and every control character are escaped, so the
/// encoding is injective and the CLI receives exactly `text`.
#[must_use]
pub fn toml_basic_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The boundary's catalog: the pinned CLI's bundled entry for `model`, unchanged except that
/// the tool fields are removed and the experimental tool list is empty. `dump` is the output
/// of `codex debug models --bundled`.
pub fn boundary_catalog_from(dump: &str, model: &str) -> Result<String, &'static str> {
    let parsed: Value = serde_json::from_str(dump).map_err(|_| "catalog_not_json")?;
    let mut entries = parsed
        .get("models")
        .and_then(Value::as_array)
        .ok_or("catalog_has_no_models")?
        .iter()
        .filter(|entry| entry.get("slug").and_then(Value::as_str) == Some(model));
    let (Some(entry), None) = (entries.next(), entries.next()) else {
        return Err("model_not_in_bundled_catalog");
    };
    let mut entry = entry.as_object().ok_or("catalog_entry_not_object")?.clone();
    for field in CATALOG_TOOL_FIELDS {
        entry.remove(*field);
    }
    entry.insert("experimental_supported_tools".into(), json!([]));
    serde_json::to_string(&json!({"models": [entry]})).map_err(|_| "catalog_not_serializable")
}

/// An environment for a local, no-inference subcommand: no login and no user configuration.
fn offline_env(home: &Path) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("HOME".to_owned(), home.to_string_lossy().into_owned()),
        (
            "CODEX_HOME".to_owned(),
            home.join(".codex").to_string_lossy().into_owned(),
        ),
    ])
}

fn offline_dir() -> Option<(CallDirGuard, PathBuf)> {
    let directory = CallDirGuard::new("identitybench-codex-offline-").ok()?;
    let home = directory.path().join("home");
    std::fs::create_dir_all(home.join(".codex")).ok()?;
    Some((directory, home))
}

type CatalogCache = Mutex<BTreeMap<(String, String), Result<String, &'static str>>>;
type SurfaceCache = Mutex<BTreeMap<(String, String, Option<String>), Value>>;
static CATALOGS: OnceLock<CatalogCache> = OnceLock::new();
static SURFACES: OnceLock<SurfaceCache> = OnceLock::new();

/// [`boundary_catalog_from`] the pinned executable's own bundled catalog, read once per
/// executable and model. No network and no model call: `--bundled` skips the refresh.
fn boundary_catalog(binary: &str, model: &str) -> Result<String, &'static str> {
    let key = (binary.to_owned(), model.to_owned());
    let cache = CATALOGS.get_or_init(Default::default);
    if let Some(cached) = cache.lock().ok().and_then(|cache| cache.get(&key).cloned()) {
        return cached;
    }
    let derived = (|| {
        let (directory, home) = offline_dir().ok_or("no_scratch_directory")?;
        let result = run_offline_subcommand(
            vec![
                binary.into(),
                "debug".into(),
                "models".into(),
                "--bundled".into(),
            ],
            offline_env(&home),
            directory.path(),
            OFFLINE_TIMEOUT,
            OFFLINE_CAPTURE_BYTES,
        )
        .ok_or("catalog_dump_failed")?;
        if result.returncode != 0 || result.timed_out || result.launch_error.is_some() {
            return Err("catalog_dump_failed");
        }
        boundary_catalog_from(&result.stdout, model)
    })();
    if let Ok(mut cache) = cache.lock() {
        cache.insert(key, derived.clone());
    }
    derived
}

/// The settings the boundary adds to the v5.3 invocation, as `--disable` and `-c` arguments.
/// `system` reaches the model as developer instructions; an empty one adds nothing.
fn boundary_settings(catalog_path: &str, system: &str) -> Vec<String> {
    let mut settings = vec!["--disable".to_owned(), RETRY_FEATURE.to_owned()];
    settings.push("-c".to_owned());
    settings.push(format!(
        "model_catalog_json={}",
        toml_basic_string(catalog_path)
    ));
    for setting in BOUNDARY_CONFIG_OVERRIDES {
        settings.push("-c".to_owned());
        settings.push((*setting).to_owned());
    }
    if !system.is_empty() {
        settings.push("-c".to_owned());
        settings.push(format!(
            "developer_instructions={}",
            toml_basic_string(system)
        ));
    }
    settings
}

fn tool_names(tools: &[Value], prefix: &str, names: &mut Vec<Value>) {
    for tool in tools {
        let name = tool
            .get("name")
            .or_else(|| tool.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("<unnamed>");
        match tool.get("tools").and_then(Value::as_array) {
            Some(nested) => tool_names(nested, &format!("{prefix}{name}."), names),
            None => names.push(Value::String(format!("{prefix}{name}"))),
        }
    }
}

/// Summarise the output of `codex debug prompt-input`: every tool name offered to the model,
/// and each input item by type, role and the digest and length of its text. Item ids are
/// fresh per render and are left out.
pub fn summarize_prompt_input(rendered: &str) -> Result<Value, &'static str> {
    let items: Vec<Value> = serde_json::from_str(rendered).map_err(|_| "render_not_json")?;
    let mut tools = Vec::new();
    let mut summary = Vec::new();
    for item in &items {
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("<untyped>");
        let role = item.get("role").cloned().unwrap_or(Value::Null);
        if let Some(listed) = item.get("tools").and_then(Value::as_array) {
            let mut names = Vec::new();
            tool_names(listed, "", &mut names);
            tools.extend(names.iter().cloned());
            summary.push(json!({"type": kind, "role": role, "tools": names}));
            continue;
        }
        let parts: Vec<Value> = item
            .get("content")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .map(|part| {
                        let text = part.get("text").and_then(Value::as_str).unwrap_or("");
                        json!({
                            "type": part.get("type").cloned().unwrap_or(Value::Null),
                            "bytes": text.len(),
                            "sha256": hex::encode(Sha256::digest(text.as_bytes())),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        summary.push(json!({"type": kind, "role": role, "content": parts}));
    }
    Ok(json!({
        "source": "codex debug prompt-input",
        "tools": tools,
        "items": summary,
    }))
}

/// Render the model-visible prompt for the boundary setup with the pinned CLI, without
/// inference, and summarise it; `{"error": code}` when it cannot be rendered.
fn render_prompt_surface(binary: &str, model: &str, effort: Option<&str>) -> Value {
    let catalog = match boundary_catalog(binary, model) {
        Ok(catalog) => catalog,
        Err(code) => return json!({"error": code}),
    };
    let rendered = (|| {
        let (directory, home) = offline_dir().ok_or("no_scratch_directory")?;
        let catalog_path = directory.path().join("catalog.json");
        std::fs::write(&catalog_path, catalog).map_err(|_| "catalog_not_written")?;
        let mut argv = vec![
            binary.to_owned(),
            "debug".to_owned(),
            "prompt-input".to_owned(),
            "-c".to_owned(),
            format!("model={}", toml_basic_string(model)),
        ];
        if let Some(effort) = effort {
            argv.push("-c".to_owned());
            argv.push(format!(
                "model_reasoning_effort={}",
                toml_basic_string(effort)
            ));
        }
        for feature in DISABLED_FEATURES
            .iter()
            .filter(|feature| !BOUNDARY_OMITTED_FEATURES.contains(feature))
        {
            argv.push("--disable".to_owned());
            argv.push((*feature).to_owned());
        }
        for setting in CONFIG_OVERRIDES {
            argv.push("-c".to_owned());
            argv.push((*setting).to_owned());
        }
        argv.push("-c".to_owned());
        argv.push("sandbox_mode=\"read-only\"".to_owned());
        argv.extend(boundary_settings(
            &catalog_path.to_string_lossy(),
            "<system>",
        ));
        argv.push("<prompt>".to_owned());
        let result = run_offline_subcommand(
            argv,
            offline_env(&home),
            directory.path(),
            OFFLINE_TIMEOUT,
            OFFLINE_CAPTURE_BYTES,
        )
        .ok_or("render_failed")?;
        if result.returncode != 0 || result.timed_out || result.launch_error.is_some() {
            return Err("render_failed");
        }
        summarize_prompt_input(&result.stdout)
    })();
    rendered.unwrap_or_else(|code| json!({"error": code}))
}

/// `codex exec` at a process boundary. The v5.3 invocation with: unbounded reconnects off;
/// the two deprecated web-search features left out; unknown configuration refused
/// (`--strict-config`); a model catalog derived from the pinned CLI's bundled entry with its
/// tool fields removed, so that no tool is offered; the CLI's own permission,
/// collaboration-mode, apps and environment messages off; and the benchmark system text as
/// developer instructions, with only the transcript on stdin. Item kinds are held to an
/// allow-list, every turn is counted, and any error or reconnect event is reported even when
/// a final message followed.
#[derive(Debug, Default, Clone, Copy)]
pub struct CodexBoundaryAdapter;

impl CodexBoundaryAdapter {
    /// The derived catalog to write for `config`, or the reason it is refused: no catalog,
    /// no offline render of the registered setup, or a render that lists any tool.
    fn catalog(config: &CliConfig) -> Result<String, String> {
        let catalog = boundary_catalog(&config.binary, &config.model).map_err(str::to_owned)?;
        let surface = Self.prompt_surface(config);
        if let Some(code) = surface.get("error").and_then(Value::as_str) {
            return Err(code.to_owned());
        }
        if surface
            .get("tools")
            .and_then(Value::as_array)
            .is_none_or(|tools| !tools.is_empty())
        {
            return Err("rendered_prompt_offers_tools".to_owned());
        }
        Ok(catalog)
    }

    fn surface(self, binary: &str, model: &str, effort: Option<&str>) -> Value {
        let key = (
            binary.to_owned(),
            model.to_owned(),
            effort.map(str::to_owned),
        );
        let cache = SURFACES.get_or_init(Default::default);
        if let Some(cached) = cache.lock().ok().and_then(|cache| cache.get(&key).cloned()) {
            return cached;
        }
        let surface = render_prompt_surface(binary, model, effort);
        if let Ok(mut cache) = cache.lock() {
            cache.insert(key, surface.clone());
        }
        surface
    }
}

/// The configuration notice a `codex exec` item is, by feature name, if it is exactly one the
/// pinned CLI emits.
fn config_notice(event: &Map<String, Value>, item: &Value) -> Option<&'static str> {
    if event.get("type").and_then(Value::as_str) != Some("item.completed") {
        return None;
    }
    let message = item.get("message").and_then(Value::as_str)?;
    CONFIG_NOTICES
        .iter()
        .find(|(_, notice)| *notice == message)
        .map(|(feature, _)| *feature)
}

impl CliAdapter for CodexBoundaryAdapter {
    fn kind(&self) -> &'static str {
        CodexAdapter.kind()
    }

    fn env_drop(&self) -> &'static [&'static str] {
        CodexAdapter.env_drop()
    }

    fn env_drop_prefixes(&self) -> &'static [&'static str] {
        CodexAdapter.env_drop_prefixes()
    }

    fn stale_outputs(&self, io_dir: &Path) -> Vec<PathBuf> {
        CodexAdapter.stale_outputs(io_dir)
    }

    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        let mut isolation = CodexAdapter.isolate(home)?;
        private_tmpdir(home, &mut isolation)?;
        Ok(isolation)
    }

    /// The system text travels in its own configuration value, never in the user text.
    fn system_channel(&self) -> SystemChannel {
        SystemChannel::Native
    }

    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        io_dir: &Path,
        work_dir: &Path,
    ) -> Invocation {
        let base = CodexAdapter.build(config, request, effort, io_dir, work_dir);
        let mut argv = Vec::with_capacity(base.argv.len() + 24);
        let mut args = base.argv.into_iter();
        while let Some(arg) = args.next() {
            if arg == "--disable" {
                let feature = args.next().unwrap_or_default();
                if !BOUNDARY_OMITTED_FEATURES.contains(&feature.as_str()) {
                    argv.push(arg);
                    argv.push(feature);
                }
                continue;
            }
            argv.push(arg);
        }
        // The call directory holds `io`, `work` and the private `home` side by side.
        let home = io_dir
            .parent()
            .map_or_else(|| io_dir.join("home"), |root| root.join("home"));
        let catalog_path = home.join(BOUNDARY_CATALOG_FILE);
        let mut settings = vec!["--strict-config".to_owned()];
        settings.extend(boundary_settings(
            &catalog_path.to_string_lossy(),
            &request.system,
        ));
        if let Some(json_flag) = argv.iter().rposition(|arg| arg == "--json") {
            argv.splice(json_flag..json_flag, settings);
        }
        let mut raw = Map::new();
        let catalog = Self::catalog(config).unwrap_or_else(|reason| {
            raw.insert("boundary_catalog_refused".to_owned(), Value::String(reason));
            REFUSED_CATALOG.to_owned()
        });
        Invocation {
            argv,
            stdin: Some(render_transcript(&request.messages)),
            raw,
            home_files: BTreeMap::from([(BOUNDARY_CATALOG_FILE.to_owned(), catalog)]),
        }
    }

    fn parse(
        &self,
        config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        io_dir: &Path,
    ) -> ModelResponse {
        let mut response = CodexAdapter.parse(config, result, request, io_dir);
        let mut turns = 0u64;
        let mut retried = false;
        let mut notices: BTreeSet<&'static str> = BTreeSet::new();
        let mut unlisted: BTreeSet<String> = BTreeSet::new();
        // Kinds are CLI-chosen text: keep only a plain identifier.
        let plain = |kind: &str| {
            kind.len() <= 40
                && kind
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'.')
        };
        visit_jsonl(&result.stdout, |event| {
            let kind = event.get("type").and_then(Value::as_str);
            match kind {
                Some(frame) if FRAME_EVENTS.contains(&frame) => {}
                Some("turn.completed") => turns += 1,
                Some("error" | "turn.failed") => retried = true,
                Some("item.started" | "item.updated" | "item.completed") => {
                    let item = event.get("item").unwrap_or(&Value::Null);
                    let item_kind = item
                        .get("type")
                        .or_else(|| item.get("item_type"))
                        .and_then(Value::as_str);
                    match item_kind {
                        Some(item_kind) if TEXT_ITEMS.contains(&item_kind) => {}
                        Some("error") => match config_notice(event, item) {
                            Some(feature) => {
                                notices.insert(feature);
                            }
                            None => retried = true,
                        },
                        Some(item_kind) if plain(item_kind) => {
                            unlisted.insert(item_kind.to_owned());
                        }
                        _ => {
                            unlisted.insert("unlisted_item_kind".to_owned());
                        }
                    }
                }
                Some(other) if plain(other) => {
                    unlisted.insert(format!("unlisted_event:{other}"));
                }
                _ => {
                    unlisted.insert("unlisted_event".to_owned());
                }
            }
        });
        let raw = response.raw.get_or_insert_with(Map::new);
        raw.insert("cli_turns".to_string(), turns.into());
        raw.insert("served_model_unreported".to_string(), Value::Bool(true));
        if retried {
            raw.insert("cli_client_retry".to_string(), Value::Bool(true));
        }
        if !notices.is_empty() {
            raw.insert(
                "cli_config_notices".to_string(),
                Value::Array(notices.into_iter().map(Value::from).collect()),
            );
        }
        if !unlisted.is_empty() {
            raw.insert(
                crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                Value::Bool(true),
            );
            if let Some(Value::Array(events)) = raw.get(crate::base::NATIVE_TOOL_EVENTS) {
                unlisted.extend(events.iter().filter_map(Value::as_str).map(str::to_owned));
            }
            raw.insert(
                crate::base::NATIVE_TOOL_EVENTS.to_owned(),
                Value::Array(unlisted.into_iter().map(Value::String).collect()),
            );
        }
        response
    }
}

impl BoundaryAdapter for CodexBoundaryAdapter {
    fn managed_policy_paths(&self) -> &'static [&'static str] {
        &[
            "/etc/codex/managed_config.toml",
            "/etc/codex/requirements.toml",
            "/Library/Managed Preferences/com.openai.codex.plist",
        ]
    }

    fn helper_executables(&self) -> &'static [&'static str] {
        &[]
    }

    fn output_cap(&self) -> Value {
        json!({"class": "cli_native", "setting": null})
    }

    fn client_retry_pins(&self) -> Value {
        json!({"disabled_features": [RETRY_FEATURE]})
    }

    fn reports_served_model(&self) -> bool {
        false
    }

    fn reports_tool_list(&self) -> bool {
        false
    }

    fn instruction_placement(&self) -> &'static str {
        "developer_instructions_config"
    }

    fn prompt_surface(&self, config: &CliConfig) -> Value {
        self.surface(&config.binary, &config.model, config.effort.as_deref())
    }
}

pub type CodexBoundaryProvider = BoundaryProvider<CodexBoundaryAdapter>;
