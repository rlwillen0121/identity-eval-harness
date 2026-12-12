//! `agy -p` (Google Antigravity CLI, headless) provider.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use ib_core::pyjson::{DumpOptions, dumps};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::base::{ModelRequest, ModelResponse, Usage};
use crate::cli::{
    CliAdapter, CliConfig, CliProvider, Invocation, Isolation, NEUTRAL_SYSTEM, as_dict, as_int,
    read_sidecar_text, render_transcript, structured_text, visit_jsonl,
};
use crate::subprocess::{ProcessResult, user_home_dir};

pub const AGENT_NAME: &str = "identitybench";
pub const AGENT_FILE: &str = ".gemini/config/agents/identitybench/agent.md";
pub const LOG_FILE: &str = "agy.log";
/// Largest user message, in UTF-8 bytes, that `agy` delivers unmodified. The CLI truncates a
/// longer user message client-side to about `191_985` bytes and appends
/// `\n<truncated N bytes>`, so the adapter refuses to send one instead (`SPEC-v5.2` §7.2: silent
/// truncation is forbidden). The uniform `176_000`-byte request ceiling keeps every canonical
/// request below this bound; the guard is a defensive invariant.
pub const AGY_MAX_USER_MESSAGE_BYTES: usize = 191_000;
/// `ModelResponse::raw` `error_code` of a request refused by the capacity guard.
pub const AGY_CAPACITY_ERROR_CODE: &str = "CLI_MESSAGE_CAPACITY_EXCEEDED";

const RAW_KEYS: &[&str] = &["status", "num_turns", "duration_seconds", "conversation_id"];

static RESOLVED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"model alias "[^"]+" resolved to "([^"]+)"|Resolving model (\S+)"#)
        .expect("valid resolved regex")
});

/// The private agent file: no tools, no inherited components, then the system prompt.
#[must_use]
pub fn agent_definition(system: &str) -> String {
    let front = [
        "---",
        &format!("name: {AGENT_NAME}"),
        "description: A single model call with no tools.",
        "mainAgent: true",
        "subagent: false",
        "excludeDefaultComponents: true",
        "inheritCustomizations: false",
        "inheritMcp: false",
        "tools: []",
        "---",
    ]
    .join("\n");
    format!("{front}\n\n{system}")
}

#[must_use]
pub fn served_model(log_text: &str) -> Option<String> {
    let mut found = None;
    for caps in RESOLVED_RE.captures_iter(log_text) {
        if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
            found = Some(m.as_str().to_string());
        }
    }
    found
}

#[must_use]
pub fn recover_completed_agent_text(events: &[Map<String, Value>]) -> Option<String> {
    let final_step_index = events.iter().rev().find_map(agent_response_step_index)?;
    let mut text = CompletedStepText::default();
    for event in events {
        if agent_response_step_index(event) == Some(final_step_index) {
            text.append(event);
        }
    }
    text.finish()
}

fn agent_response_step_index(event: &Map<String, Value>) -> Option<i64> {
    if event.get("event").and_then(Value::as_str) != Some("step_update") {
        return None;
    }
    let update = event.get("step_update")?.as_object()?;
    if update.get("step_type").and_then(Value::as_str) != Some("agent_response") {
        return None;
    }
    update.get("step_index").and_then(Value::as_i64)
}

#[derive(Default)]
struct CompletedStepText {
    chunks: String,
    done: bool,
}

impl CompletedStepText {
    fn append(&mut self, event: &Map<String, Value>) {
        let Some(update) = event.get("step_update").and_then(Value::as_object) else {
            return;
        };
        if let Some(delta) = update.get("text_delta").and_then(Value::as_str) {
            self.chunks.push_str(delta);
        }
        if update.get("state").and_then(Value::as_str) == Some("DONE") {
            self.done = true;
        }
    }

    fn finish(self) -> Option<String> {
        self.done.then_some(self.chunks)
    }
}

fn recover_agent_text_from_jsonl(stdout: &str, final_step_index: Option<i64>) -> Option<String> {
    let final_step_index = final_step_index?;
    let mut text = CompletedStepText::default();
    visit_jsonl(stdout, |event| {
        if agent_response_step_index(event) == Some(final_step_index) {
            text.append(event);
        }
    });
    text.finish()
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AgyAdapter;

impl CliAdapter for AgyAdapter {
    fn kind(&self) -> &'static str {
        "agy_cli"
    }

    fn env_drop(&self) -> &'static [&'static str] {
        &[
            "GOOGLE_API_KEY",
            "GOOGLE_GEMINI_BASE_URL",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_CLOUD_PROJECT",
            "GOOGLE_CLOUD_QUOTA_PROJECT",
            "GOOGLE_CLOUD_LOCATION",
            "GOOGLE_CLOUD_REGION",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_GENAI_USE_ENTERPRISE",
            "CLOUD_CODE_URL",
        ]
    }

    fn env_drop_prefixes(&self) -> &'static [&'static str] {
        &["GEMINI_", "AGY_", "ANTIGRAVITY_", "JETSKI_", "GOOGLE_"]
    }

    fn env_set(&self) -> &'static [(&'static str, &'static str)] {
        &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")]
    }

    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        if let Some(user_home) = user_home_dir() {
            let real_keychains = user_home.join("Library").join("Keychains");
            if real_keychains.is_dir() {
                let target = home.join("Library").join("Keychains");
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&real_keychains, &target)?;
                }
            }
        }
        let mut env = BTreeMap::new();
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        Ok(Isolation {
            env,
            links: Vec::new(),
        })
    }

    fn stale_outputs(&self, io_dir: &Path) -> Vec<PathBuf> {
        vec![io_dir.join(LOG_FILE)]
    }

    fn preflight(&self, request: &ModelRequest) -> Result<(), (&'static str, String)> {
        let bytes = render_transcript(&request.messages).len();
        if bytes > AGY_MAX_USER_MESSAGE_BYTES {
            return Err((
                AGY_CAPACITY_ERROR_CODE,
                format!(
                    "user message is {bytes} bytes, over the {AGY_MAX_USER_MESSAGE_BYTES}-byte agy capacity guard; refusing to send a message the CLI would truncate"
                ),
            ));
        }
        Ok(())
    }

    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        io_dir: &Path,
        _work_dir: &Path,
    ) -> Invocation {
        let mut notes = Map::new();
        let system = if request.system.trim().is_empty() {
            notes.insert(
                "substituted_system".to_string(),
                Value::String(NEUTRAL_SYSTEM.to_string()),
            );
            NEUTRAL_SYSTEM
        } else {
            &request.system
        };
        let mut msg_inner = Map::new();
        msg_inner.insert("role".to_string(), Value::String("user".to_string()));
        msg_inner.insert(
            "content".to_string(),
            Value::String(render_transcript(&request.messages)),
        );
        let mut msg_outer = Map::new();
        msg_outer.insert("event".to_string(), Value::String("user".to_string()));
        msg_outer.insert("message".to_string(), Value::Object(msg_inner));

        let mut argv = vec![
            config.binary.clone(),
            "--model".to_string(),
            config.model.clone(),
            "--agent".to_string(),
            AGENT_NAME.to_string(),
            "--disable-slash-commands".to_string(),
            "--input-format".to_string(),
            "stream-json".to_string(),
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--log-file".to_string(),
            io_dir.join(LOG_FILE).to_string_lossy().into_owned(),
        ];
        if let Some(eff) = effort {
            argv.push("--effort".to_string());
            argv.push(eff.to_string());
        }
        argv.push("-p".to_string());
        argv.push(String::new());

        let stdin_line = dumps(
            &Value::Object(msg_outer),
            &DumpOptions {
                ensure_ascii: false,
                ..DumpOptions::default()
            },
        )
        .unwrap_or_else(|_| "{}".to_string());

        let mut home_files = BTreeMap::new();
        home_files.insert(AGENT_FILE.to_string(), agent_definition(system));

        Invocation {
            argv,
            stdin: Some(format!("{stdin_line}\n")),
            raw: notes,
            home_files,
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
        let mut result_payload: Option<Map<String, Value>> = None;
        let mut final_step_index = None;
        let mut native_tool_events: BTreeSet<String> = BTreeSet::new();
        visit_jsonl(&result.stdout, |event| {
            if let Some(step_index) = agent_response_step_index(event) {
                final_step_index = Some(step_index);
            }
            if event.get("event").and_then(Value::as_str) == Some("step_update")
                && let Some(step_type) = event
                    .get("step_update")
                    .and_then(Value::as_object)
                    .and_then(|u| u.get("step_type"))
                    .and_then(Value::as_str)
                && matches!(
                    step_type,
                    "command_execution"
                        | "file_change"
                        | "mcp_tool_call"
                        | "tool_call"
                        | "function_call"
                        | "web_search"
                )
            {
                native_tool_events.insert(step_type.to_owned());
            }
            if event.get("event").and_then(Value::as_str) == Some("result") {
                result_payload = Some(as_dict(event.get("result")));
            }
        });

        let Some(payload) = result_payload.as_ref() else {
            let mut failed = helper.fail("no result event on stdout", Some(result), Some(request));
            let mut meta = Map::new();
            meta.insert("cli_buffered_error".to_string(), Value::Bool(true));
            meta.insert(
                "error_code".to_string(),
                Value::String("CLI_NO_RESULT_EVENT".to_string()),
            );
            meta.insert(
                "error_class".to_string(),
                Value::String("AMBIGUOUS_FAILURE".to_string()),
            );
            failed.raw = Some(meta);
            return failed;
        };

        let usage_in = as_dict(payload.get("usage"));
        let cache_read = as_int(usage_in.get("cache_read_tokens"));
        let parsed = payload
            .get("structured_output")
            .and_then(Value::as_object)
            .cloned();
        let (text, cli_text) = structured_text(payload.get("response"), parsed.as_ref());

        let mut raw = Map::new();
        raw.insert("raw_usage".to_string(), Value::Object(usage_in.clone()));
        for key in RAW_KEYS {
            if let Some(val) = payload.get(*key) {
                raw.insert((*key).to_string(), val.clone());
            }
        }
        if let Some(ct) = cli_text {
            raw.insert("cli_text".to_string(), Value::String(ct));
        }
        if !native_tool_events.is_empty() {
            raw.insert(
                crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                Value::Bool(true),
            );
            raw.insert(
                crate::base::NATIVE_TOOL_EVENTS.to_owned(),
                Value::Array(native_tool_events.into_iter().map(Value::String).collect()),
            );
        }

        let log_path = io_dir.join(LOG_FILE);
        let (log_text, provider_log_rejected) = match read_sidecar_text(&log_path) {
            Ok(text) => (text, false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (String::new(), false),
            Err(_) => (String::new(), true),
        };
        if provider_log_rejected {
            raw.insert("provider_log_rejected".to_string(), Value::Bool(true));
        }

        let mut response = ModelResponse {
            text,
            parsed,
            usage: Usage {
                input_tokens: as_int(usage_in.get("input_tokens")).saturating_sub(cache_read),
                output_tokens: as_int(usage_in.get("output_tokens")),
                cache_read_tokens: cache_read,
                cache_write_tokens: 0,
                reasoning_tokens: as_int(usage_in.get("thinking_tokens")),
            },
            served_model: served_model(&log_text),
            raw: if raw.is_empty() { None } else { Some(raw) },
            ..ModelResponse::default()
        };

        let status = payload
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("None");

        if status != "SUCCESS" {
            let err_str = payload.get("error").and_then(Value::as_str).unwrap_or("");
            if result.returncode == 0
                && err_str
                    .to_lowercase()
                    .contains("function call is empty - no input to parse")
                && let Some(recovered) =
                    recover_agent_text_from_jsonl(&result.stdout, final_step_index)
            {
                response.text = Some(recovered);
                response.parsed = None;
                let mut meta = response.raw.take().unwrap_or_default();
                meta.insert(
                    "recovered_empty_function_call".to_string(),
                    Value::Bool(true),
                );
                response.raw = Some(meta);
                return response;
            }

            let message = payload
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("status {status:?}"));
            response.error = Some(helper.error_text(&message, Some(result), Some(request)));
            let haystack = format!("{message}\n{log_text}").to_lowercase();
            let mut meta = response.raw.take().unwrap_or_default();
            meta.insert("cli_buffered_error".to_string(), Value::Bool(true));

            if [
                "malformed function call",
                "improperly formatted function call",
                "function call",
                "unknown tool",
            ]
            .iter()
            .any(|needle| haystack.contains(needle))
            {
                meta.insert(
                    "error_code".to_string(),
                    Value::String("CLI_MALFORMED_FUNCTION_CALL".to_string()),
                );
            } else if [
                "429",
                "rate limit",
                "resource_exhausted",
                "at capacity",
                "overloaded",
                "503",
                "unavailable",
            ]
            .iter()
            .any(|needle| haystack.contains(needle))
            {
                meta.insert(
                    "error_code".to_string(),
                    Value::String("CLI_TRANSIENT_CAPACITY".to_string()),
                );
                meta.insert(
                    "error_class".to_string(),
                    Value::String("TRANSIENT_FAILURE".to_string()),
                );
            } else if haystack.contains("quota") || haystack.contains("billing") {
                meta.insert(
                    "error_code".to_string(),
                    Value::String("CLI_QUOTA".to_string()),
                );
                meta.insert(
                    "error_class".to_string(),
                    Value::String("QUOTA_INTERRUPTION".to_string()),
                );
            } else {
                meta.insert(
                    "error_code".to_string(),
                    Value::String(format!("CLI_STATUS_{status}")),
                );
            }
            response.raw = Some(meta);
        } else if result.returncode != 0 {
            response.error = Some(helper.error_text(
                "nonzero exit after a success result",
                Some(result),
                Some(request),
            ));
        }

        response
    }
}

pub type AgyCliProvider = CliProvider<AgyAdapter>;

/// What the Antigravity log file keeps once retained: the model-resolution lines only. The log
/// also names the account and host paths, which never enter a record; the served model is
/// read from these lines, live and offline alike.
#[must_use]
pub fn retained_log(log_text: &str) -> String {
    RESOLVED_RE
        .find_iter(log_text)
        .map(|found| found.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `agy -p` at a process boundary (ranked and probe profile). The benchmark system text is
/// the body of a private agent definition with `tools: []`, no default components and no
/// inherited customizations or MCP servers; the rendered transcript is the single stream-json
/// user message. Model and effort are explicit flags, the served model is read from the
/// CLI's own model-resolution log line, and any tool, command, file or web step voids the
/// call. The login is the operator's own keychain item, reached through the linked keychain
/// directory; no credential file is read or copied.
#[derive(Debug, Default, Clone, Copy)]
pub struct AgyBoundaryAdapter;

const AGY_TOOL_STEPS: &[&str] = &[
    "command_execution",
    "file_change",
    "mcp_tool_call",
    "tool_call",
    "function_call",
    "web_search",
    "browser_action",
    "code_action",
];

impl CliAdapter for AgyBoundaryAdapter {
    fn kind(&self) -> &'static str {
        AgyAdapter.kind()
    }

    fn env_drop(&self) -> &'static [&'static str] {
        AgyAdapter.env_drop()
    }

    fn env_drop_prefixes(&self) -> &'static [&'static str] {
        AgyAdapter.env_drop_prefixes()
    }

    fn env_set(&self) -> &'static [(&'static str, &'static str)] {
        AgyAdapter.env_set()
    }

    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        let mut isolation = AgyAdapter.isolate(home)?;
        crate::cli::boundary::private_tmpdir(home, &mut isolation)?;
        Ok(isolation)
    }

    fn stale_outputs(&self, io_dir: &Path) -> Vec<PathBuf> {
        AgyAdapter.stale_outputs(io_dir)
    }

    fn preflight(&self, request: &ModelRequest) -> Result<(), (&'static str, String)> {
        AgyAdapter.preflight(request)
    }

    fn system_channel(&self) -> crate::base::SystemChannel {
        crate::base::SystemChannel::Native
    }

    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        io_dir: &Path,
        work_dir: &Path,
    ) -> Invocation {
        // The v5.3 invocation, with the effort always explicit: the boundary admits no default.
        let mut invocation = AgyAdapter.build(config, request, effort, io_dir, work_dir);
        if effort.is_none() {
            let at = invocation.argv.len() - 2;
            invocation.argv.splice(
                at..at,
                ["--effort".to_owned(), "__unset_effort__".to_owned()],
            );
        }
        invocation
    }

    fn parse(
        &self,
        _config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        io_dir: &Path,
    ) -> ModelResponse {
        let helper = CliProvider::new(*self, CliConfig::new("", "", 0.0));
        let mut results: Vec<Map<String, Value>> = Vec::new();
        let mut native_tool_events: BTreeSet<String> = BTreeSet::new();
        let mut stream_errors: BTreeSet<&'static str> = BTreeSet::new();
        let mut status_text = String::new();
        for line in result
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
        {
            let Ok(Value::Object(event)) = serde_json::from_str::<Value>(line) else {
                stream_errors.insert("unparsed_stdout_line");
                continue;
            };
            if !results.is_empty() {
                stream_errors.insert("event_after_terminal_result");
            }
            let kind = event.get("event").and_then(Value::as_str).unwrap_or("");
            match kind {
                "step_update" => {
                    let step_type = event
                        .get("step_update")
                        .and_then(|update| update.get("step_type"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if AGY_TOOL_STEPS.contains(&step_type) || step_type.contains("tool") {
                        native_tool_events.insert(step_type.to_owned());
                    }
                }
                "result" => results.push(as_dict(event.get("result"))),
                "error" => {
                    for key in ["message", "error"] {
                        if let Some(text) = event.get(key).and_then(Value::as_str) {
                            status_text.push_str(text);
                            status_text.push('\n');
                        }
                    }
                    stream_errors.insert("error_event");
                }
                _ => {}
            }
        }
        let payload = results.last().cloned().unwrap_or_default();
        if let Some(error) = payload.get("error").and_then(Value::as_str) {
            status_text.push_str(error);
        }
        let status = payload.get("status").and_then(Value::as_str);
        let mut raw = Map::new();
        // Restated in the shape the v6 normalizer reads for a codex-shaped CLI: input is
        // cache-inclusive as Antigravity reports it; nothing is estimated.
        let usage_in = payload.get("usage").and_then(Value::as_object);
        if let Some(usage_in) = usage_in {
            let mut usage = Map::new();
            for (reported, canonical) in [
                ("input_tokens", "input_tokens"),
                ("output_tokens", "output_tokens"),
                ("cache_read_tokens", "cached_input_tokens"),
                ("thinking_tokens", "reasoning_output_tokens"),
            ] {
                if let Some(value) = usage_in.get(reported).and_then(Value::as_u64) {
                    usage.insert(canonical.to_owned(), value.into());
                }
            }
            raw.insert("raw_usage".to_owned(), Value::Object(usage));
        }
        if let Some(turns) = payload.get("num_turns").and_then(Value::as_u64) {
            raw.insert("cli_turns".to_owned(), turns.into());
        }
        if let Some(id) = payload
            .get("conversation_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            raw.insert("session_id".to_owned(), id.into());
        }
        for key in ["status", "duration_seconds"] {
            if let Some(value) = payload.get(key) {
                raw.insert(key.to_owned(), value.clone());
            }
        }
        let (log_text, log_rejected) = match read_sidecar_text(&io_dir.join(LOG_FILE)) {
            Ok(text) => (retained_log(&text), false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (String::new(), false),
            Err(_) => (String::new(), true),
        };
        let served = served_model(&log_text);
        if let Some(model) = &served {
            raw.insert("served_models".to_owned(), json!([model]));
        }
        if log_rejected {
            stream_errors.insert("provider_log_rejected");
        }
        if status != Some("SUCCESS")
            && let Some(signal) = crate::cli::boundary::quota_signal(&status_text)
        {
            raw.insert("cli_quota_signal".to_owned(), signal.into());
        }
        if !native_tool_events.is_empty() {
            raw.insert(
                crate::base::NATIVE_TOOL_ACTIVITY.to_owned(),
                Value::Bool(true),
            );
            raw.insert(
                crate::base::NATIVE_TOOL_EVENTS.to_owned(),
                json!(native_tool_events),
            );
        }
        if results.len() > 1 {
            stream_errors.insert("more_than_one_result");
        }
        if !stream_errors.is_empty() {
            raw.insert("cli_stream_invalid".to_owned(), Value::Bool(true));
            raw.insert("cli_stream_errors".to_owned(), json!(stream_errors));
        }
        let text = payload.get("response").and_then(Value::as_str);
        let complete = results.len() == 1
            && status == Some("SUCCESS")
            && text.is_some()
            && native_tool_events.is_empty()
            && stream_errors.is_empty()
            && result.returncode == 0
            && !result.timed_out;
        let mut response = ModelResponse {
            stop_reason: (status == Some("SUCCESS")).then(|| "completed".to_owned()),
            served_model: served,
            usage: Usage {
                input_tokens: usage_in
                    .map_or(0, |u| as_int(u.get("input_tokens")))
                    .saturating_sub(usage_in.map_or(0, |u| as_int(u.get("cache_read_tokens")))),
                output_tokens: usage_in.map_or(0, |u| as_int(u.get("output_tokens"))),
                cache_read_tokens: usage_in.map_or(0, |u| as_int(u.get("cache_read_tokens"))),
                cache_write_tokens: 0,
                reasoning_tokens: usage_in.map_or(0, |u| as_int(u.get("thinking_tokens"))),
            },
            raw: Some(raw),
            ..ModelResponse::default()
        };
        if complete {
            response.text = text.map(str::to_owned);
        } else {
            let message = if results.is_empty() {
                "no result event on stdout"
            } else if !native_tool_events.is_empty() {
                "the Antigravity stream contains native tool activity"
            } else if !stream_errors.is_empty() {
                "the Antigravity stream contains malformed or error events"
            } else if status != Some("SUCCESS") {
                "the CLI reported an unsuccessful result"
            } else {
                "the CLI result carries no response text"
            };
            response.error = Some(helper.error_text(message, None, Some(request)));
        }
        response
    }
}

impl crate::cli::boundary::BoundaryAdapter for AgyBoundaryAdapter {
    fn managed_policy_paths(&self) -> &'static [&'static str] {
        &[]
    }

    fn helper_executables(&self) -> &'static [&'static str] {
        // The macOS keychain reader the CLI runs to load its own login.
        &["/usr/bin/security"]
    }

    fn output_cap(&self) -> Value {
        json!({"class": "cli_native", "setting": null})
    }

    fn client_retry_pins(&self) -> Value {
        json!({"setting": null, "observed_retries": "unreported"})
    }

    fn reports_served_model(&self) -> bool {
        true
    }

    fn reports_tool_list(&self) -> bool {
        false
    }

    fn instruction_placement(&self) -> &'static str {
        "private_agent_definition_body"
    }

    fn retained_sidecar(&self, _name: &str, bytes: Vec<u8>) -> Vec<u8> {
        retained_log(&String::from_utf8_lossy(&bytes)).into_bytes()
    }
}

pub type AgyBoundaryProvider = crate::cli::boundary::BoundaryProvider<AgyBoundaryAdapter>;

#[cfg(test)]
mod ranked_tests {
    use super::*;
    use crate::cli::boundary::BoundaryAdapter;

    fn result_line(status: &str, extra: Value) -> String {
        let mut result = json!({"status":status,"response":"answer","num_turns":1,
            "conversation_id":"conv-1","duration_seconds":1.5,
            "usage":{"input_tokens":12,"output_tokens":5,"cache_read_tokens":2,"thinking_tokens":1}});
        if let (Some(result), Value::Object(extra)) = (result.as_object_mut(), extra) {
            result.extend(extra);
        }
        json!({"event":"result","result":result}).to_string()
    }

    fn parse(stdout: &str, log: Option<&str>, returncode: i32) -> ModelResponse {
        let dir = tempfile::tempdir().unwrap();
        if let Some(log) = log {
            fs::write(dir.path().join(LOG_FILE), log).unwrap();
        }
        AgyBoundaryAdapter.parse(
            &CliConfig::new("", "", 0.0),
            &ProcessResult {
                returncode,
                stdout: stdout.to_owned(),
                stderr: String::new(),
                duration_s: 0.0,
                timed_out: false,
                launch_error: None,
            },
            &ModelRequest::default(),
            dir.path(),
        )
    }

    const LOG: &str = "signed in as someone@example.invalid (org Example)\nmodel alias \"agy-model\" resolved to \"agy-model-001\"\n";

    #[test]
    fn agy_success_maps_usage_turns_session_and_served_model() {
        let response = parse(&result_line("SUCCESS", json!({})), Some(LOG), 0);
        assert_eq!(response.text.as_deref(), Some("answer"));
        let raw = response.raw.unwrap();
        assert_eq!(raw["served_models"], json!(["agy-model-001"]));
        assert_eq!(raw["cli_turns"], 1);
        assert_eq!(raw["session_id"], "conv-1");
        assert_eq!(
            raw["raw_usage"],
            json!({"input_tokens":12,"output_tokens":5,"cached_input_tokens":2,
                "reasoning_output_tokens":1})
        );
    }

    #[test]
    fn agy_retained_log_keeps_only_model_resolution() {
        let kept = AgyBoundaryAdapter.retained_sidecar(LOG_FILE, LOG.as_bytes().to_vec());
        let kept = String::from_utf8(kept).unwrap();
        assert!(!kept.contains('@') && !kept.contains("Example"));
        assert_eq!(served_model(&kept).as_deref(), Some("agy-model-001"));
        assert_eq!(retained_log(&kept), kept);
    }

    #[test]
    fn agy_missing_usage_tool_quota_and_malformed_streams() {
        let bare = json!({"event":"result","result":{"status":"SUCCESS","response":"answer",
            "num_turns":1,"conversation_id":"conv-2"}})
        .to_string();
        let response = parse(&bare, Some(LOG), 0);
        assert!(response.error.is_none());
        assert!(response.raw.unwrap().get("raw_usage").is_none());

        let tool = format!(
            "{}\n{}",
            json!({"event":"step_update","step_update":{"step_type":"command_execution","step_index":1}}),
            result_line("SUCCESS", json!({}))
        );
        let response = parse(&tool, Some(LOG), 0);
        assert!(response.error.is_some());
        assert_eq!(
            response.raw.unwrap()[crate::base::NATIVE_TOOL_ACTIVITY],
            true
        );

        let quota = result_line(
            "ERROR",
            json!({"error":"RESOURCE_EXHAUSTED: you have exhausted your quota"}),
        );
        let response = parse(&quota, None, 1);
        assert!(response.error.is_some());
        assert_eq!(response.raw.unwrap()["cli_quota_signal"], "rate_limit");

        let malformed = format!("{}\n{{", result_line("SUCCESS", json!({})));
        let response = parse(&malformed, Some(LOG), 0);
        assert_eq!(response.raw.unwrap()["cli_stream_invalid"], true);
    }

    #[test]
    fn agy_build_is_explicit_about_model_effort_and_tools() {
        let config = CliConfig::new("agy-model", "/opt/agy", 1.0);
        let request = ModelRequest {
            system: "fixed system".into(),
            ..ModelRequest::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let invocation =
            AgyBoundaryAdapter.build(&config, &request, Some("high"), dir.path(), dir.path());
        let argv = invocation.argv.join(" ");
        assert!(argv.contains("--model agy-model --agent identitybench"));
        assert!(argv.contains("--effort high -p"));
        let agent = &invocation.home_files[AGENT_FILE];
        assert!(agent.contains("tools: []") && agent.ends_with("fixed system"));
        let unset = AgyBoundaryAdapter.build(&config, &request, None, dir.path(), dir.path());
        assert!(
            unset
                .argv
                .join(" ")
                .contains("--effort __unset_effort__ -p")
        );
    }
}
