//! `claude -p` (Claude Code, headless) provider.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::base::{ModelRequest, ModelResponse, Usage};
use crate::cli::boundary::{BoundaryAdapter, BoundaryProvider, private_tmpdir};
use crate::cli::{
    CliAdapter, CliConfig, CliProvider, Invocation, Isolation, as_dict, as_float, as_int,
    parse_json_payload, render_transcript, served_models, structured_text, system_override,
    visit_jsonl,
};
use crate::subprocess::ProcessResult;

const RAW_KEYS: &[&str] = &[
    "subtype",
    "num_turns",
    "duration_ms",
    "stop_reason",
    "session_id",
];

#[derive(Debug, Default, Clone, Copy)]
pub struct ClaudeAdapter;

impl CliAdapter for ClaudeAdapter {
    fn kind(&self) -> &'static str {
        "claude_cli"
    }

    fn env_drop(&self) -> &'static [&'static str] {
        &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDECODE",
            "CLAUDE_PID",
            "CLAUDE_EFFORT",
        ]
    }

    fn env_drop_prefixes(&self) -> &'static [&'static str] {
        &["ANTHROPIC_", "CLAUDE_"]
    }

    fn env_keep(&self) -> &'static [&'static str] {
        &["CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CONFIG_DIR"]
    }

    fn env_set(&self) -> &'static [(&'static str, &'static str)] {
        &[("DISABLE_AUTOUPDATER", "1")]
    }

    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        _io_dir: &Path,
        _work_dir: &Path,
    ) -> Invocation {
        let (system, body, notes) =
            system_override(&request.system, &render_transcript(&request.messages), "");
        let mut argv = vec![
            config.binary.clone(),
            "-p".to_string(),
            "--model".to_string(),
            config.model.clone(),
            "--system-prompt".to_string(),
            system,
            "--tools".to_string(),
            String::new(),
            "--strict-mcp-config".to_string(),
            "--setting-sources".to_string(),
            String::new(),
            "--no-session-persistence".to_string(),
            "--safe-mode".to_string(),
            "--disable-slash-commands".to_string(),
            "--no-chrome".to_string(),
            "--output-format".to_string(),
            "json".to_string(),
        ];
        if let Some(eff) = effort {
            argv.push("--effort".to_string());
            argv.push(eff.to_string());
        }
        Invocation {
            argv,
            stdin: Some(body),
            raw: notes,
            home_files: Default::default(),
        }
    }

    fn parse(
        &self,
        _config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        _io_dir: &Path,
    ) -> ModelResponse {
        let helper = CliProvider::new(*self, CliConfig::new("", "", 0.0));
        let Some(payload) = parse_json_payload(&result.stdout) else {
            return helper.fail("no JSON result on stdout", Some(result), Some(request));
        };

        let usage_in = as_dict(payload.get("usage"));
        let usage = Usage {
            input_tokens: as_int(usage_in.get("input_tokens")),
            output_tokens: as_int(usage_in.get("output_tokens")),
            cache_read_tokens: as_int(usage_in.get("cache_read_input_tokens")),
            cache_write_tokens: as_int(usage_in.get("cache_creation_input_tokens")),
            reasoning_tokens: as_int(
                as_dict(usage_in.get("output_tokens_details")).get("thinking_tokens"),
            ),
        };
        let subtype = payload.get("subtype").and_then(Value::as_str);
        let stop_reason = payload
            .get("stop_reason")
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut raw = Map::new();
        raw.insert("raw_usage".to_string(), Value::Object(usage_in));
        for key in RAW_KEYS {
            if let Some(val) = payload.get(*key) {
                raw.insert((*key).to_string(), val.clone());
            }
        }

        let mut response = ModelResponse {
            usage,
            stop_reason,
            served_model: served_models(payload.get("modelUsage")),
            reported_cost_usd: as_float(payload.get("total_cost_usd")),
            raw: Some(raw),
            ..ModelResponse::default()
        };

        let is_err = payload
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_err || subtype.is_some_and(|s| s != "success") {
            let message = payload
                .get("result")
                .or_else(|| payload.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("the CLI reported an error");
            let label = subtype.unwrap_or("error");
            response.error = Some(helper.error_text(
                &format!("{label}: {message}"),
                Some(result),
                Some(request),
            ));
            return response;
        }
        if response.stop_reason.as_deref() == Some("refusal") {
            response.refused = true;
        }

        response.parsed = payload
            .get("structured_output")
            .and_then(Value::as_object)
            .cloned();
        let (text, cli_text) = structured_text(payload.get("result"), response.parsed.as_ref());
        response.text = text;
        if let Some(ct) = cli_text
            && let Some(ref mut r) = response.raw
        {
            r.insert("cli_text".to_string(), Value::String(ct));
        }
        if result.returncode != 0 {
            response.error = Some(helper.error_text(
                "nonzero exit after a success result",
                Some(result),
                Some(request),
            ));
        }
        response
    }
}

pub type ClaudeCliProvider = CliProvider<ClaudeAdapter>;

/// Larger than any model's output limit; the CLI clamps it to its own per-model upper limit.
pub const BOUNDARY_OUTPUT_TOKENS: &str = "1000000";
const CAP_LOWERED_NOTICE: &str = "[max_tokens] ";
/// Assistant content that is the model's own words. Every other block is a tool event.
const TEXT_BLOCKS: &[&str] = &["text", "thinking", "redacted_thinking"];
/// Result fields that repeat the model's final reply.
const RESULT_MODEL_TEXT: &[&str] = &["result", "structured_output"];

fn any_string(value: &Value, found: &impl Fn(&str) -> bool) -> bool {
    match value {
        Value::String(text) => found(text),
        Value::Array(items) => items.iter().any(|item| any_string(item, found)),
        Value::Object(fields) => fields.values().any(|field| any_string(field, found)),
        _ => false,
    }
}

/// Whether stdout carries the CLI's cap-lowered notice anywhere the model did not write it:
/// a plain line that is no JSON event, or a string in an event other than the conversation
/// messages and the result's copy of the final reply. A model that prints the notice in its
/// own answer therefore cannot void its own call; an event cut short mid-line may hold model
/// text and is not searched.
fn cap_notice_outside_model_text(stdout: &str) -> bool {
    let noticed = |text: &str| text.contains(CAP_LOWERED_NOTICE);
    stdout.lines().any(|line| {
        let Ok(Value::Object(event)) = serde_json::from_str::<Value>(line.trim()) else {
            return !line.trim_start().starts_with('{') && noticed(line);
        };
        match event.get("type").and_then(Value::as_str) {
            Some("assistant" | "user" | "stream_event") => false,
            kind => event.iter().any(|(field, value)| {
                !(kind == Some("result") && RESULT_MODEL_TEXT.contains(&field.as_str()))
                    && any_string(value, &noticed)
            }),
        }
    })
}

/// `claude -p` at a process boundary: the same invocation as [`ClaudeAdapter`], streamed so
/// that the tool list, every retry and every content block are visible, with the vendor
/// client's retries off and its output limit raised to the CLI's own maximum.
#[derive(Debug, Default, Clone, Copy)]
pub struct ClaudeBoundaryAdapter;

impl CliAdapter for ClaudeBoundaryAdapter {
    fn kind(&self) -> &'static str {
        ClaudeAdapter.kind()
    }

    fn env_drop(&self) -> &'static [&'static str] {
        ClaudeAdapter.env_drop()
    }

    fn env_drop_prefixes(&self) -> &'static [&'static str] {
        ClaudeAdapter.env_drop_prefixes()
    }

    fn env_keep(&self) -> &'static [&'static str] {
        ClaudeAdapter.env_keep()
    }

    fn env_set(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("DISABLE_AUTOUPDATER", "1"),
            ("CLAUDE_CODE_MAX_RETRIES", "0"),
            ("CLAUDE_CODE_MAX_OUTPUT_TOKENS", BOUNDARY_OUTPUT_TOKENS),
        ]
    }

    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        let mut isolation = ClaudeAdapter.isolate(home)?;
        private_tmpdir(home, &mut isolation)?;
        Ok(isolation)
    }

    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        io_dir: &Path,
        work_dir: &Path,
    ) -> Invocation {
        let mut invocation = ClaudeAdapter.build(config, request, effort, io_dir, work_dir);
        // The flag is searched from the end: the system prompt earlier in argv is free text.
        if let Some(flag) = invocation
            .argv
            .iter()
            .rposition(|arg| arg == "--output-format")
        {
            invocation.argv[flag + 1] = "stream-json".to_string();
            invocation.argv.insert(flag + 2, "--verbose".to_string());
        }
        invocation
    }

    fn parse(
        &self,
        config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        io_dir: &Path,
    ) -> ModelResponse {
        let mut response = ClaudeAdapter.parse(config, result, request, io_dir);
        let mut tool_events = BTreeSet::new();
        let mut init_events = 0u64;
        let mut result_events = 0u64;
        let mut turns = 0u64;
        let mut turns_reported = true;
        let mut retried = false;
        let mut served: Option<Vec<Value>> = None;
        let mut rate_limit: Option<Value> = None;
        let mut rate_limit_events = 0u64;
        let mut quota_signal: Option<String> = None;
        visit_jsonl(&result.stdout, |event| {
            let kind = event.get("type").and_then(Value::as_str);
            let subtype = event.get("subtype").and_then(Value::as_str);
            match (kind, subtype) {
                (Some("rate_limit_event"), _) => {
                    rate_limit_events += 1;
                    let (record, signal) = rate_limit_record(event.get("rate_limit_info"));
                    rate_limit = Some(record);
                    if quota_signal.is_none() {
                        quota_signal = signal;
                    }
                }
                (Some("system"), Some("init")) => {
                    init_events += 1;
                    for (field, label) in [
                        ("tools", "init_tools_present"),
                        ("mcp_servers", "init_mcp_servers_present"),
                    ] {
                        if event
                            .get(field)
                            .and_then(Value::as_array)
                            .is_none_or(|list| !list.is_empty())
                        {
                            tool_events.insert(label);
                        }
                    }
                }
                (Some("system"), Some("api_retry")) => retried = true,
                (Some("assistant" | "user"), _) => {
                    let blocks = event
                        .get("message")
                        .and_then(|message| message.get("content"))
                        .and_then(Value::as_array);
                    if blocks.is_none_or(|blocks| {
                        blocks.iter().any(|block| {
                            !block
                                .get("type")
                                .and_then(Value::as_str)
                                .is_some_and(|kind| TEXT_BLOCKS.contains(&kind))
                        })
                    }) {
                        tool_events.insert("non_text_content_block");
                    }
                }
                (Some("result"), _) => {
                    result_events += 1;
                    match event.get("num_turns").and_then(Value::as_u64) {
                        Some(count) => turns = turns.saturating_add(count),
                        None => turns_reported = false,
                    }
                    if event.get("permission_denials").is_some_and(|denials| {
                        denials.as_array().is_none_or(|list| !list.is_empty())
                    }) {
                        tool_events.insert("permission_denials");
                    }
                    if as_dict(as_dict(event.get("usage")).get("server_tool_use"))
                        .values()
                        .any(|count| count.as_u64() != Some(0))
                    {
                        tool_events.insert("server_tool_use");
                    }
                    served = event
                        .get("modelUsage")
                        .and_then(Value::as_object)
                        .filter(|usage| !usage.is_empty())
                        .map(|usage| usage.keys().cloned().map(Value::String).collect());
                }
                _ => {}
            }
        });
        let raw = response.raw.get_or_insert_with(Map::new);
        if init_events == 1 {
            raw.insert("cli_tool_list_verified".to_string(), Value::Bool(true));
        }
        if result_events > 0 && turns_reported {
            raw.insert("cli_turns".to_string(), turns.max(result_events).into());
        }
        if let Some(served) = served {
            raw.insert("served_models".to_string(), Value::Array(served));
        }
        if retried {
            raw.insert("cli_client_retry".to_string(), Value::Bool(true));
        }
        if result.stderr.contains(CAP_LOWERED_NOTICE)
            || cap_notice_outside_model_text(&result.stdout)
        {
            raw.insert("cli_output_cap_lowered".to_string(), Value::Bool(true));
        }
        if !tool_events.is_empty() {
            raw.insert(
                crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                Value::Bool(true),
            );
            raw.insert(
                crate::base::NATIVE_TOOL_EVENTS.to_owned(),
                Value::Array(tool_events.into_iter().map(Value::from).collect()),
            );
        }
        if let Some(latest) = rate_limit {
            raw.insert("cli_rate_limit".to_string(), latest);
            raw.insert(
                "cli_rate_limit_events".to_string(),
                rate_limit_events.into(),
            );
        }
        if let Some(status) = quota_signal {
            raw.insert(
                "cli_quota_signal".to_string(),
                Value::String(status.clone()),
            );
            if response.error.is_none() {
                let helper = CliProvider::new(*self, CliConfig::new("", "", 0.0));
                response.error = Some(helper.error_text(
                    &format!(
                        "rate limit status {status}: the vendor's quota signal voids the call"
                    ),
                    Some(result),
                    Some(request),
                ));
            }
        }
        response
    }
}

/// Plain CLI-chosen text, kept only when it is a short identifier.
fn rate_limit_label(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_str)
        .filter(|label| {
            label.len() <= 40
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .map_or(Value::Null, Value::from)
}

/// One `rate_limit_event` as recorded metadata (status, window, utilisation and reset time,
/// overall and per window), and the status that voids the call: any status other than
/// `allowed` or `allowed_warning`, in the event or in any window, or none at all.
fn rate_limit_record(info: Option<&Value>) -> (Value, Option<String>) {
    let info = as_dict(info);
    let status = rate_limit_label(info.get("status"));
    let window = rate_limit_label(info.get("rateLimitType"));
    let mut windows = Map::new();
    let mut signal = match status.as_str() {
        Some(s) if is_allowed_rate_limit_status(s) => None,
        Some(other) => Some(other.to_owned()),
        None => Some("unreported".to_owned()),
    };
    for (name, detail) in as_dict(info.get("unifiedWindows")) {
        let Value::String(name) = rate_limit_label(Some(&Value::String(name))) else {
            continue;
        };
        let window_status = rate_limit_label(detail.get("status"));
        if signal.is_none()
            && let Some(other) = window_status
                .as_str()
                .filter(|status| !is_allowed_rate_limit_status(status))
        {
            signal = Some(other.to_owned());
        }
        windows.insert(
            name,
            json!({
                "status": window_status,
                "utilization": detail.get("utilization").and_then(Value::as_f64),
                "resets_at": reset_time(detail.get("resetsAt")),
            }),
        );
    }
    let utilization = window
        .as_str()
        .and_then(|name| windows.get(name))
        .and_then(|detail| detail.get("utilization"))
        .cloned()
        .or_else(|| {
            info.get("utilization")
                .and_then(Value::as_f64)
                .map(Value::from)
        })
        .unwrap_or(Value::Null);
    (
        json!({
            "status": status,
            "window": window,
            "utilization": utilization,
            "resets_at": reset_time(info.get("resetsAt")),
            "overage_status": rate_limit_label(info.get("overageStatus")),
            "windows": windows,
        }),
        signal,
    )
}

/// A reset time in Unix seconds, as decimal text: recorded metadata holds no integer above
/// the token-count ceiling.
fn reset_time(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_i64)
        .map_or(Value::Null, |seconds| Value::String(seconds.to_string()))
}

/// `rate_limit_event` statuses under which a completed call stands (`allowed_warning` is
/// emitted by Claude CLI once a window crosses 75% utilisation while the call is still allowed).
fn is_allowed_rate_limit_status(status: &str) -> bool {
    matches!(status, "allowed" | "allowed_warning")
}

impl BoundaryAdapter for ClaudeBoundaryAdapter {
    fn managed_policy_paths(&self) -> &'static [&'static str] {
        &[
            "/Library/Application Support/ClaudeCode/managed-settings.json",
            "/Library/Application Support/ClaudeCode/managed-settings.d",
            "/Library/Application Support/ClaudeCode/managed-mcp.json",
            "/etc/claude-code/managed-settings.json",
            "/etc/claude-code/managed-settings.d",
            "/etc/claude-code/managed-mcp.json",
        ]
    }

    fn helper_executables(&self) -> &'static [&'static str] {
        // The macOS keychain reader the CLI runs to load its own login.
        &["/usr/bin/security"]
    }

    fn output_cap(&self) -> Value {
        json!({
            "class": "cli_native",
            "setting": "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            "value": BOUNDARY_OUTPUT_TOKENS,
            "effective": "clamped_by_cli_to_its_per_model_upper_limit",
        })
    }

    fn client_retry_pins(&self) -> Value {
        json!({"CLAUDE_CODE_MAX_RETRIES": "0"})
    }

    fn reports_served_model(&self) -> bool {
        true
    }

    fn reports_tool_list(&self) -> bool {
        true
    }
}

pub type ClaudeBoundaryProvider = BoundaryProvider<ClaudeBoundaryAdapter>;
