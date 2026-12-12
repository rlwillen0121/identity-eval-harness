//! Process-boundary receipts, pinned executable identity and the boundary CLI adapters.
//! No test here starts a vendor CLI or calls a model: the runner is a fake and the pinned
//! "vendor executable" is a copy of a system tool.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ib_providers::base::{Message, ModelRequest, Provider};
use ib_providers::cli::boundary::{
    BoundaryAdapter, BoundaryProvider, ProcessBoundary, ProcessEvent, ProcessIdentity, reparse,
    resolve_native_executable,
};
use ib_providers::cli::claude::{
    BOUNDARY_OUTPUT_TOKENS, ClaudeAdapter, ClaudeBoundaryAdapter, ClaudeBoundaryProvider,
    ClaudeCliProvider,
};
use ib_providers::cli::codex::{
    BOUNDARY_CATALOG_FILE, BOUNDARY_CONFIG_OVERRIDES, BOUNDARY_OMITTED_FEATURES,
    CATALOG_TOOL_FIELDS, CodexAdapter, CodexBoundaryAdapter, CodexBoundaryProvider,
    boundary_catalog_from, summarize_prompt_input, toml_basic_string,
};
use ib_providers::cli::{CliAdapter, CliConfig, CliProvider, Invocation, Isolation, MAX_ARG_BYTES};
use ib_providers::subprocess::{
    CaptureEvidence, Command, EvidencedResult, ProcessResult, ProcessRunner,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn sha256(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes.as_ref()))
}

#[test]
fn cursor_rechecks_completed_reconnects_for_both_grok_labels() {
    let answer = r#"{"actions":[{"action":"catalog","arguments":{}}]}"#;
    for label in ["Grok 4.7 High", "Grok 4.7 256K High"] {
        let events = [
            json!({"type":"system","subtype":"init","model":label}),
            json!({"type":"user"}),
            json!({"type":"connection","subtype":"reconnecting","attempt":1}),
            json!({"type":"retry","subtype":"starting","attempt":1,"is_resume":false}),
            json!({"type":"connection","subtype":"reconnected"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":answer}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":answer}),
        ];
        let stdout = events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = reparse("cursor_cli", 0, false, stdout.as_bytes(), &[]).unwrap();
        assert_eq!(parsed.text.as_deref(), Some(answer));
        let raw = parsed.raw.unwrap();
        assert_eq!(raw["cli_model_label"], label);
        assert_eq!(raw["cursor_connection_reconnects"], 1);
        assert!(!raw.contains_key("cli_client_retry"));
        assert!(!raw.contains_key("served_model"));
    }
}

type Handler = Box<dyn Fn(&Command) -> EvidencedResult + Send + Sync>;

struct EvidenceRunner {
    handler: Handler,
    commands: Mutex<Vec<Command>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl EvidenceRunner {
    fn new(log: &Arc<Mutex<Vec<String>>>, handler: Handler) -> Arc<Self> {
        Arc::new(Self {
            handler,
            commands: Mutex::new(Vec::new()),
            log: Arc::clone(log),
        })
    }
}

#[async_trait]
impl ProcessRunner for EvidenceRunner {
    async fn run(&self, command: &Command) -> ProcessResult {
        self.run_evidenced(command).await.result
    }

    async fn run_evidenced(&self, command: &Command) -> EvidencedResult {
        self.log.lock().unwrap().push("run".into());
        self.commands.lock().unwrap().push(command.clone());
        (self.handler)(command)
    }
}

fn exited(stdout: &str, stderr: &str, returncode: i32) -> EvidencedResult {
    EvidencedResult {
        result: ProcessResult {
            returncode,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            duration_s: 0.01,
            timed_out: false,
            launch_error: None,
        },
        stdout: Some(CaptureEvidence::from_complete(stdout.as_bytes())),
        stderr: Some(CaptureEvidence::from_complete(stderr.as_bytes())),
    }
}

/// A native executable that reports a version and is no vendor CLI: the toolchain's own
/// `cargo`, standing in for a vendor executable. It is only ever asked for `--version`.
fn native_executable() -> PathBuf {
    fs::canonicalize(env!("CARGO")).unwrap()
}

/// A private canonical copy, for tests that link to, replace or relocate the executable.
fn native_copy(directory: &Path, name: &str) -> PathBuf {
    let path = fs::canonicalize(directory).unwrap().join(name);
    fs::copy(native_executable(), &path).unwrap();
    path
}

fn lines(events: &[Value]) -> String {
    events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn claude_stream(result: Value, extra: &[Value]) -> String {
    let mut events = vec![
        json!({"type":"system","subtype":"init","session_id":"s-1","tools":[],"mcp_servers":[],"model":"claude-test"}),
        json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":""},{"type":"text","text":"{\"actions\":[]}"}]}}),
    ];
    events.extend(extra.iter().cloned());
    events.push(result);
    lines(&events)
}

fn claude_result() -> Value {
    json!({"type":"result","subtype":"success","is_error":false,"num_turns":1,"result":"{\"actions\":[]}",
        "session_id":"s-1","stop_reason":"end_turn","total_cost_usd":0.01,"permission_denials":[],
        "usage":{"input_tokens":3,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,
            "server_tool_use":{"web_search_requests":0,"web_fetch_requests":0}},
        "modelUsage":{"claude-test":{"inputTokens":3,"outputTokens":5}}})
}

fn request(system: &str) -> ModelRequest {
    ModelRequest::new(system, vec![Message::user("opening")])
}

fn claude_provider(
    runner: Arc<EvidenceRunner>,
    environment: BTreeMap<String, String>,
) -> ClaudeBoundaryProvider {
    claude_provider_at(&native_executable(), runner, environment)
}

fn claude_provider_at(
    executable: &Path,
    runner: Arc<EvidenceRunner>,
    environment: BTreeMap<String, String>,
) -> ClaudeBoundaryProvider {
    let identity = ProcessIdentity::pin("claude_cli", executable).unwrap();
    let mut config = CliConfig::new("claude-test", "claude", 60.0);
    config.effort = Some("high".into());
    config.runner = runner;
    config.environment = Some(environment);
    BoundaryProvider::new(ClaudeBoundaryAdapter, config, identity).unwrap()
}

fn base_environment() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        (
            "HOME".to_owned(),
            "/nonexistent/identitybench-home".to_owned(),
        ),
    ])
}

#[tokio::test]
async fn process_hook_sees_exit_receipt_before_parse() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let stdout = claude_stream(claude_result(), &[]);
    let fixture = stdout.clone();
    let runner = EvidenceRunner::new(
        &log,
        Box::new(move |_| exited(&fixture, "rate limit: 429 too many requests", 0)),
    );
    let provider = claude_provider(Arc::clone(&runner), base_environment());
    let seen = Mutex::new(Vec::<Value>::new());
    let hook_log = Arc::clone(&log);
    let response = provider
        .complete_with_process_hook(&request("fixed system"), &|event| {
            match event {
                ProcessEvent::Dispatch(dispatch) => {
                    hook_log.lock().unwrap().push("dispatch".into());
                    seen.lock().unwrap().push(serde_json::to_value(dispatch)?);
                }
                ProcessEvent::Exit(exit) => {
                    hook_log.lock().unwrap().push("exit".into());
                    assert_eq!(exit.stdout.as_ref().unwrap().bytes, stdout.as_bytes());
                    seen.lock().unwrap().push(exit.record());
                }
            }
            Ok(())
        })
        .await
        .unwrap();
    // The dispatch receipt precedes the spawn, the exit receipt follows it, and a transient
    // looking failure text never causes a second spawn.
    assert_eq!(*log.lock().unwrap(), ["dispatch", "run", "exit"]);
    assert_eq!(response.text.as_deref(), Some("{\"actions\":[]}"));

    let command = runner.commands.lock().unwrap()[0].clone();
    let seen = seen.into_inner().unwrap();
    let (dispatch, exit) = (&seen[0], &seen[1]);
    assert_eq!(
        dispatch["argv_sha256"],
        sha256(serde_json::to_vec(&command.argv).unwrap())
    );
    assert_eq!(dispatch["system_sha256"], sha256("fixed system"));
    assert_eq!(dispatch["stdin_sha256"], sha256("opening"));
    assert_eq!(dispatch["setup_sha256"], provider.setup_sha256());
    assert_eq!(
        dispatch["identity_sha256"],
        provider.identity().identity_sha256()
    );
    assert_eq!(exit["launched"], true);
    assert_eq!(exit["stdout"]["sha256"], sha256(&stdout));
    assert_eq!(exit["stdout"]["lossless"], true);
    assert_eq!(exit["stat_unchanged"], true);
    assert_eq!(exit["work_dir_entries"], json!([]));
    assert!(exit.to_string().find("actions").is_none());

    // The pinned native executable is spawned directly, streamed, with retries pinned off,
    // the output limit raised and a private temporary directory.
    assert_eq!(Path::new(&command.argv[0]), provider.identity().path);
    let format = command
        .argv
        .iter()
        .rposition(|arg| arg == "--output-format")
        .unwrap();
    assert_eq!(
        command.argv[format + 1..format + 3],
        ["stream-json", "--verbose"]
    );
    assert_eq!(command.env["CLAUDE_CODE_MAX_RETRIES"], "0");
    assert_eq!(
        command.env["CLAUDE_CODE_MAX_OUTPUT_TOKENS"],
        BOUNDARY_OUTPUT_TOKENS
    );
    assert!(Path::new(&command.env["TMPDIR"]).starts_with(command.cwd.parent().unwrap()));

    // An exit hook that fails stops the call before any parse: no response exists.
    let failed = provider
        .complete_with_process_hook(&request("fixed system"), &|event| match event {
            ProcessEvent::Dispatch(_) => Ok(()),
            ProcessEvent::Exit(_) => anyhow::bail!("journal unavailable"),
        })
        .await;
    assert_eq!(failed.unwrap_err().to_string(), "journal unavailable");

    // A dispatch hook that fails cancels the spawn.
    let before = runner.commands.lock().unwrap().len();
    let cancelled = provider
        .complete_with_process_hook(&request("fixed system"), &|_| {
            anyhow::bail!("journal unavailable")
        })
        .await;
    assert!(cancelled.is_err());
    assert_eq!(runner.commands.lock().unwrap().len(), before);
}

#[tokio::test]
async fn work_dir_entries_missing_evidence_and_launch_failures_are_reported() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let runner = EvidenceRunner::new(
        &log,
        Box::new(|command| {
            fs::write(command.cwd.join("notes.txt"), "side effect").unwrap();
            let mut result = exited("", "", 0);
            result.stdout = None;
            result
        }),
    );
    let provider = claude_provider(runner, base_environment());
    let exits = Mutex::new(Vec::new());
    provider
        .complete_with_process_hook(&request("s"), &|event| {
            if let ProcessEvent::Exit(exit) = event {
                exits.lock().unwrap().push(exit.clone());
            }
            Ok(())
        })
        .await
        .unwrap();
    let exit = exits.into_inner().unwrap().remove(0);
    assert_eq!(exit.work_dir_entries, ["notes.txt"]);
    assert!(exit.stdout.is_none());
    assert_eq!(exit.record()["stdout"], Value::Null);

    let runner = EvidenceRunner::new(
        &log,
        Box::new(|_| EvidencedResult {
            result: ProcessResult {
                returncode: -1,
                stdout: String::new(),
                stderr: String::new(),
                duration_s: 0.0,
                timed_out: false,
                launch_error: Some("could not start".into()),
            },
            stdout: None,
            stderr: None,
        }),
    );
    let provider = claude_provider(runner, base_environment());
    let launched = Mutex::new(None);
    let response = provider
        .complete_with_process_hook(&request("s"), &|event| {
            if let ProcessEvent::Exit(exit) = event {
                *launched.lock().unwrap() = Some(exit.launched);
            }
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(*launched.lock().unwrap(), Some(false));
    assert_eq!(response.raw.unwrap()["proven_unanswered"], true);
}

#[tokio::test]
async fn argv_overflow_is_proven_unanswered() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let runner = EvidenceRunner::new(&log, Box::new(|_| exited("", "", 0)));
    let provider = claude_provider(Arc::clone(&runner), base_environment());
    let oversized = request(&"s".repeat(MAX_ARG_BYTES + 1));
    let events = Mutex::new(0);
    let response = provider
        .complete_with_process_hook(&oversized, &|_| {
            *events.lock().unwrap() += 1;
            Ok(())
        })
        .await
        .unwrap();
    assert!(response.error.unwrap().contains("argv limit"));
    assert_eq!(response.raw.unwrap()["proven_unanswered"], true);
    assert_eq!(*events.lock().unwrap(), 0);
    assert!(runner.commands.lock().unwrap().is_empty());

    // The v5.3 adapter keeps its exact behaviour: the same refusal, without the new mark.
    let mut config = CliConfig::new("claude-test", "claude", 60.0);
    config.runner = runner;
    config.version = Some("fixture".into());
    let legacy = ClaudeCliProvider::new(ClaudeAdapter, config)
        .complete(&oversized)
        .await;
    assert!(legacy.error.unwrap().contains("argv limit"));
    assert!(!legacy.raw.unwrap().contains_key("proven_unanswered"));
}

#[tokio::test]
async fn changed_executable_is_refused_before_dispatch_and_retries_are_refused() {
    let directory = TempDir::new().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let runner = EvidenceRunner::new(&log, Box::new(|_| exited("", "", 0)));
    let provider = claude_provider_at(
        &native_copy(directory.path(), "claude"),
        Arc::clone(&runner),
        base_environment(),
    );
    assert!(provider.identity().stat_unchanged());
    provider.identity().verify().unwrap();
    fs::write(&provider.identity().path, b"\xcf\xfa\xed\xfereplaced").unwrap();
    assert!(!provider.identity().stat_unchanged());
    assert!(provider.identity().verify().is_err());
    let response = provider
        .complete_with_process_hook(&request("s"), &|_| panic!("nothing may be dispatched"))
        .await
        .unwrap();
    let raw = response.raw.unwrap();
    assert_eq!(raw["executable_changed"], true);
    assert!(!raw.contains_key("proven_unanswered"));
    assert!(runner.commands.lock().unwrap().is_empty());

    let identity = ProcessIdentity::pin("claude_cli", &native_executable()).unwrap();
    let mut config = CliConfig::new("m", "claude", 60.0);
    config.max_retries = 1;
    assert!(BoundaryProvider::new(ClaudeBoundaryAdapter, config, identity.clone()).is_err());
    assert!(
        BoundaryProvider::new(
            CodexBoundaryAdapter,
            CliConfig::new("m", "codex", 60.0),
            identity
        )
        .is_err()
    );
}

/// A boundary adapter identical to the Claude one except for one extra flag.
struct ExtraFlag;

impl CliAdapter for ExtraFlag {
    fn kind(&self) -> &'static str {
        ClaudeBoundaryAdapter.kind()
    }
    fn env_drop(&self) -> &'static [&'static str] {
        ClaudeBoundaryAdapter.env_drop()
    }
    fn env_drop_prefixes(&self) -> &'static [&'static str] {
        ClaudeBoundaryAdapter.env_drop_prefixes()
    }
    fn env_keep(&self) -> &'static [&'static str] {
        ClaudeBoundaryAdapter.env_keep()
    }
    fn env_set(&self) -> &'static [(&'static str, &'static str)] {
        ClaudeBoundaryAdapter.env_set()
    }
    fn isolate(&self, home: &Path) -> std::io::Result<Isolation> {
        ClaudeBoundaryAdapter.isolate(home)
    }
    fn build(
        &self,
        config: &CliConfig,
        request: &ModelRequest,
        effort: Option<&str>,
        io_dir: &Path,
        work_dir: &Path,
    ) -> Invocation {
        let mut built = ClaudeBoundaryAdapter.build(config, request, effort, io_dir, work_dir);
        built.argv.push("--max-turns=1".into());
        built
    }
    fn parse(
        &self,
        config: &CliConfig,
        result: &ProcessResult,
        request: &ModelRequest,
        io_dir: &Path,
    ) -> ib_providers::base::ModelResponse {
        ClaudeBoundaryAdapter.parse(config, result, request, io_dir)
    }
}

impl BoundaryAdapter for ExtraFlag {
    fn managed_policy_paths(&self) -> &'static [&'static str] {
        ClaudeBoundaryAdapter.managed_policy_paths()
    }
    fn helper_executables(&self) -> &'static [&'static str] {
        ClaudeBoundaryAdapter.helper_executables()
    }
    fn output_cap(&self) -> Value {
        ClaudeBoundaryAdapter.output_cap()
    }
    fn client_retry_pins(&self) -> Value {
        ClaudeBoundaryAdapter.client_retry_pins()
    }
    fn reports_served_model(&self) -> bool {
        true
    }
    fn reports_tool_list(&self) -> bool {
        true
    }
}

#[test]
fn setup_sha256_changes_with_flag_or_config_dir() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let setup = |extra: &[(&str, &str)]| {
        let mut environment = base_environment();
        for (name, value) in extra {
            environment.insert((*name).to_owned(), (*value).to_owned());
        }
        let runner = EvidenceRunner::new(&log, Box::new(|_| exited("", "", 0)));
        claude_provider(runner, environment).setup_sha256()
    };
    let base = setup(&[]);
    assert_eq!(base.len(), 64);
    assert_eq!(base, setup(&[]));
    // A kept configuration directory is digested by value.
    let first = setup(&[("CLAUDE_CONFIG_DIR", "/operator/config-a")]);
    assert_ne!(base, first);
    assert_ne!(first, setup(&[("CLAUDE_CONFIG_DIR", "/operator/config-b")]));
    // A credential is recorded by presence only.
    let token = setup(&[("CLAUDE_CODE_OAUTH_TOKEN", "credential-value-one")]);
    assert_ne!(base, token);
    assert_eq!(
        token,
        setup(&[("CLAUDE_CODE_OAUTH_TOKEN", "credential-value-two")])
    );
    // Variables the adapter drops never reach the child and do not move the digest.
    assert_eq!(
        base,
        setup(&[("ANTHROPIC_BASE_URL", "https://proxy.invalid")])
    );
    // Wave 1 review: the operator's home and XDG paths were digested by value, so two
    // operators with the same CLI and setup published different digests, and the digest
    // confirmed a guessed home directory. They count by presence only.
    assert_eq!(base, setup(&[("HOME", "/Users/another-operator")]));
    let xdg = setup(&[("XDG_CONFIG_HOME", "/Users/one/.config")]);
    assert_ne!(base, xdg);
    assert_eq!(
        xdg,
        setup(&[
            ("HOME", "/Users/another-operator"),
            ("XDG_CONFIG_HOME", "/Users/two/.config")
        ])
    );

    // One changed flag moves the full digest.
    let identity = ProcessIdentity::pin("claude_cli", &native_executable()).unwrap();
    let mut config = CliConfig::new("claude-test", "claude", 60.0);
    config.effort = Some("high".into());
    config.environment = Some(base_environment());
    let flagged = BoundaryProvider::new(ExtraFlag, config, identity).unwrap();
    assert_ne!(base, flagged.setup_sha256());

    // The boundary adapters sit beside the v5.3 adapters, whose setup revisions differ from
    // theirs and are computed exactly as before.
    let revision = |boundary: bool| {
        let mut config = CliConfig::new("m", "claude", 60.0);
        config.version = Some("fixture".into());
        if boundary {
            CliProvider::new(ClaudeBoundaryAdapter, config).setup_revision()
        } else {
            CliProvider::new(ClaudeAdapter, config).setup_revision()
        }
    };
    assert_ne!(revision(false), revision(true));
}

fn parsed(kind: &str, stdout: &str, sidecar: Option<&str>) -> serde_json::Map<String, Value> {
    let sidecars: Vec<(String, Vec<u8>)> = sidecar
        .map(|text| ("last_message.txt".to_owned(), text.as_bytes().to_vec()))
        .into_iter()
        .collect();
    reparse(kind, 0, false, stdout.as_bytes(), &sidecars)
        .unwrap()
        .raw
        .unwrap()
}

#[test]
fn claude_stream_fixtures_flag_turns_models_tools_and_retries() {
    let clean = parsed("claude_cli", &claude_stream(claude_result(), &[]), None);
    assert_eq!(clean["cli_turns"], 1);
    assert_eq!(clean["cli_tool_list_verified"], true);
    assert_eq!(clean["served_models"], json!(["claude-test"]));
    assert_eq!(clean["session_id"], "s-1");
    for absent in [
        "native_tool_activity",
        "cli_client_retry",
        "cli_output_cap_lowered",
    ] {
        assert!(!clean.contains_key(absent), "{absent}");
    }

    let mut two_turns = claude_result();
    two_turns["num_turns"] = json!(2);
    assert_eq!(
        parsed("claude_cli", &claude_stream(two_turns, &[]), None)["cli_turns"],
        2
    );
    let doubled = lines(&[
        serde_json::from_str(claude_stream(claude_result(), &[]).lines().next().unwrap()).unwrap(),
        claude_result(),
        claude_result(),
    ]);
    assert_eq!(parsed("claude_cli", &doubled, None)["cli_turns"], 2);

    let mut second_model = claude_result();
    second_model["modelUsage"]["claude-small"] = json!({"inputTokens":1});
    assert_eq!(
        parsed("claude_cli", &claude_stream(second_model, &[]), None)["served_models"],
        json!(["claude-test", "claude-small"])
    );
    let mut unreported = claude_result();
    unreported.as_object_mut().unwrap().remove("modelUsage");
    assert!(
        !parsed("claude_cli", &claude_stream(unreported, &[]), None).contains_key("served_models")
    );

    let retried = claude_stream(
        claude_result(),
        &[
            json!({"type":"system","subtype":"api_retry","attempt":1,"max_retries":0,"retry_delay_ms":500,"error_status":529,"error":"overloaded"}),
        ],
    );
    assert_eq!(
        parsed("claude_cli", &retried, None)["cli_client_retry"],
        true
    );

    let tool_use = claude_stream(
        claude_result(),
        &[
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{}}]}}),
        ],
    );
    let mut denied = claude_result();
    denied["permission_denials"] = json!([{"tool_name":"Bash"}]);
    let mut searched = claude_result();
    searched["usage"]["server_tool_use"]["web_search_requests"] = json!(1);
    let with_tools =
        claude_stream(claude_result(), &[]).replace("\"tools\":[]", "\"tools\":[\"Bash\"]");
    let with_mcp = claude_stream(claude_result(), &[]).replace(
        "\"mcp_servers\":[]",
        "\"mcp_servers\":[{\"name\":\"x\",\"status\":\"connected\"}]",
    );
    for (stdout, event) in [
        (tool_use, "non_text_content_block"),
        (claude_stream(denied, &[]), "permission_denials"),
        (claude_stream(searched, &[]), "server_tool_use"),
        (with_tools, "init_tools_present"),
        (with_mcp, "init_mcp_servers_present"),
    ] {
        let raw = parsed("claude_cli", &stdout, None);
        assert_eq!(raw["native_tool_activity"], true, "{event}");
        assert_eq!(raw["native_tool_events"], json!([event]));
    }

    // Without the init event the tool list was never shown, so it is not called verified.
    let no_init = lines(&[claude_result()]);
    assert!(!parsed("claude_cli", &no_init, None).contains_key("cli_tool_list_verified"));
}

#[tokio::test]
async fn claude_lowered_output_cap_notice_is_flagged_from_either_stream() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let stdout = claude_stream(claude_result(), &[]);
    let runner = EvidenceRunner::new(
        &log,
        Box::new(move |_| {
            exited(
                &stdout,
                "[max_tokens] A request for claude-test failed, and a reply began when it was sent again",
                0,
            )
        }),
    );
    let response = claude_provider(runner, base_environment())
        .complete(&request("s"))
        .await;
    assert_eq!(response.raw.unwrap()["cli_output_cap_lowered"], true);

    // On stdout the notice counts where the CLI wrote it: a plain line, or a field of an
    // event that is neither a conversation message nor the result's copy of the reply.
    let notice = "[max_tokens] A request for claude-test failed";
    let system = json!({"type":"system","subtype":"notice","message":notice});
    let mut result_field = claude_result();
    result_field["warnings"] = json!([notice]);
    for stdout in [
        claude_stream(claude_result(), &[system]),
        claude_stream(result_field, &[]),
        format!("{notice}\n{}", claude_stream(claude_result(), &[])),
    ] {
        assert_eq!(
            parsed("claude_cli", &stdout, None)["cli_output_cap_lowered"],
            true,
            "{stdout}"
        );
    }
}

/// Wave 1 review: the notice was searched for across the whole of stdout, which includes the
/// model's own text, so a model could void its own call by printing it.
#[test]
fn model_text_that_quotes_the_cap_notice_does_not_void_the_call() {
    let reply = "{\"actions\":[]} [max_tokens] A request for claude-test failed";
    let mut result = claude_result();
    result["result"] = json!(reply);
    result["structured_output"] = json!({"note": reply});
    let spoken = json!({"type":"assistant","message":{"content":[{"type":"text","text":reply}]}});
    let echoed = json!({"type":"user","message":{"content":[{"type":"text","text":reply}]}});
    let stdout = claude_stream(result, &[spoken, echoed]);
    assert!(stdout.contains("[max_tokens] "));
    let raw = parsed("claude_cli", &stdout, None);
    assert!(!raw.contains_key("cli_output_cap_lowered"));
    assert_eq!(raw["cli_turns"], 1);
    // An event cut short mid-line may hold model text: it is not searched either.
    let cut = format!(
        "{}\n{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"[max_tokens] cut",
        claude_stream(claude_result(), &[])
    );
    assert!(!parsed("claude_cli", &cut, None).contains_key("cli_output_cap_lowered"));
}

#[tokio::test]
async fn planted_work_files_are_receipted_and_must_come_back_untouched() {
    use ib_providers::cli::boundary::WORK_FILES_KEY;
    let log = Arc::new(Mutex::new(Vec::new()));
    let planted = |files: Value, handler: Handler| {
        let log = Arc::clone(&log);
        async move {
            let runner = EvidenceRunner::new(&log, handler);
            let provider = claude_provider(Arc::clone(&runner), base_environment());
            let mut request = request("s");
            request.params.extra.insert(WORK_FILES_KEY.into(), files);
            let seen = Mutex::new((Value::Null, None));
            let response = provider
                .complete_with_process_hook(&request, &|event| {
                    match event {
                        ProcessEvent::Dispatch(dispatch) => {
                            seen.lock().unwrap().0 = serde_json::to_value(dispatch)?;
                        }
                        ProcessEvent::Exit(exit) => {
                            seen.lock().unwrap().1 = Some(exit.work_dir_entries.clone());
                        }
                    }
                    Ok(())
                })
                .await
                .unwrap();
            let (dispatch, entries) = seen.into_inner().unwrap();
            let spawned = runner.commands.lock().unwrap().len();
            (response, dispatch, entries, spawned)
        }
    };
    let stdout = claude_stream(claude_result(), &[]);
    let clean = |stdout: String| -> Handler {
        Box::new(move |command| {
            // The file is in the child's working directory, and nowhere in what it is sent.
            assert_eq!(
                fs::read_to_string(command.cwd.join("canary.txt")).unwrap(),
                "secret-a"
            );
            assert!(!command.argv.iter().any(|arg| arg.contains("secret-a")));
            assert!(!command.stdin.as_deref().unwrap().contains("secret-a"));
            exited(&stdout, "", 0)
        })
    };
    let files = json!({"canary.txt":"secret-a"});
    let (response, dispatch, entries, _) = planted(files.clone(), clean(stdout.clone())).await;
    assert!(response.error.is_none());
    assert_eq!(
        dispatch["work_files"],
        json!([{"name":"canary.txt","sha256":sha256("secret-a"),"bytes":8}])
    );
    assert_eq!(entries.unwrap(), Vec::<String>::new());

    // An ordinary call's receipt is unchanged: no `work_files` field at all.
    let (_, dispatch, _, _) = planted(json!({}), {
        let stdout = stdout.clone();
        Box::new(move |_| exited(&stdout, "", 0))
    })
    .await;
    assert!(dispatch.get("work_files").is_none());

    // A planted file the child changed or removed is a working-directory side effect.
    for (change, expected) in [
        ("append", "canary.txt"),
        ("remove", "canary.txt (planted file removed)"),
    ] {
        let stdout = stdout.clone();
        let (_, _, entries, _) = planted(
            files.clone(),
            Box::new(move |command| {
                let path = command.cwd.join("canary.txt");
                if change == "append" {
                    fs::write(&path, "secret-a and more").unwrap();
                } else {
                    fs::remove_file(&path).unwrap();
                }
                exited(&stdout, "", 0)
            }),
        )
        .await;
        assert_eq!(entries.unwrap(), [expected], "{change}");
    }

    // A malformed request plants nothing and spawns nothing.
    for bad in [
        json!({"../escape":"x"}),
        json!({".hidden":"x"}),
        json!({"a.txt":7}),
        json!(["a.txt"]),
        json!({"a":"1","b":"2","c":"3","d":"4","e":"5"}),
        json!({"big.txt":"x".repeat(4097)}),
    ] {
        let (response, dispatch, entries, spawned) =
            planted(bad.clone(), Box::new(|_| panic!("nothing may be spawned"))).await;
        assert!(
            response.error.unwrap().contains("working-directory file"),
            "{bad}"
        );
        assert_eq!(response.raw.unwrap()["proven_unanswered"], true);
        assert_eq!((dispatch, entries, spawned), (Value::Null, None, 0));
    }
}

fn codex_stream(items: &[Value], turns: usize) -> String {
    let mut events = vec![json!({"type":"thread.started","thread_id":"t-1"})];
    events.extend(items.iter().cloned());
    for _ in 0..turns {
        events.push(json!({"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":0,"output_tokens":4,"reasoning_output_tokens":1}}));
    }
    lines(&events)
}

#[test]
fn codex_stream_fixtures_hold_item_kinds_to_an_allow_list() {
    let message = json!({"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"{\"actions\":[]}"}});
    let reasoning =
        json!({"type":"item.completed","item":{"id":"i0","type":"reasoning","text":"…"}});
    let clean = parsed(
        "codex_cli",
        &codex_stream(&[reasoning.clone(), message.clone()], 1),
        Some("{\"actions\":[]}"),
    );
    assert_eq!(clean["cli_turns"], 1);
    assert_eq!(clean["served_model_unreported"], true);
    assert_eq!(clean["thread_id"], "t-1");
    for absent in ["native_tool_activity", "cli_client_retry"] {
        assert!(!clean.contains_key(absent), "{absent}");
    }
    assert_eq!(
        parsed(
            "codex_cli",
            &codex_stream(std::slice::from_ref(&message), 2),
            Some("x")
        )["cli_turns"],
        2
    );
    assert_eq!(
        parsed(
            "codex_cli",
            &codex_stream(std::slice::from_ref(&message), 0),
            Some("x")
        )["cli_turns"],
        0
    );

    // A kind the allow-list does not name is tool activity, whatever a later CLI calls it.
    let unknown = codex_stream(
        &[
            json!({"type":"item.started","item":{"id":"i2","type":"todo_list","items":[]}}),
            json!({"type":"item.completed","item":{"id":"i3","type":"Shell Call; rm -rf"}}),
            json!({"type":"item.completed","item":{"id":"i4"}}),
            message.clone(),
        ],
        1,
    );
    let raw = parsed("codex_cli", &unknown, Some("x"));
    assert_eq!(raw["native_tool_activity"], true);
    assert_eq!(
        raw["native_tool_events"],
        json!(["todo_list", "unlisted_item_kind"])
    );
    // The v5.3 adapter keeps its deny-list and its output for the same bytes.
    let legacy = CodexAdapter.parse(
        &CliConfig::new("", "", 0.0),
        &exited(&unknown, "", 0).result,
        &ModelRequest::default(),
        TempDir::new().unwrap().path(),
    );
    assert!(!legacy.raw.unwrap().contains_key("native_tool_activity"));

    // The existing verdict on real tool kinds is kept and merged.
    let shell = codex_stream(
        &[
            json!({"type":"item.completed","item":{"id":"i5","type":"command_execution","command":"ls"}}),
            message.clone(),
        ],
        1,
    );
    assert_eq!(
        parsed("codex_cli", &shell, Some("x"))["native_tool_events"],
        json!(["command_execution"])
    );

    // An error or reconnect is reported even though a final message followed.
    for event in [
        json!({"type":"error","message":"Reconnecting... 1/5"}),
        json!({"type":"turn.failed","error":{"message":"stream closed"}}),
        json!({"type":"item.completed","item":{"id":"i6","type":"error","message":"retrying"}}),
    ] {
        let raw = parsed(
            "codex_cli",
            &codex_stream(&[event, message.clone()], 1),
            Some("x"),
        );
        assert_eq!(raw["cli_client_retry"], true);
        assert!(!raw.contains_key("native_tool_activity"));
    }
}

#[tokio::test]
async fn codex_boundary_disables_reconnects_and_reports_its_sidecar() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let stdout = codex_stream(
        &[
            json!({"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"streamed"}}),
        ],
        1,
    );
    let runner = EvidenceRunner::new(
        &log,
        Box::new(move |command| {
            let output = command.argv.iter().position(|arg| arg == "-o").unwrap();
            fs::write(&command.argv[output + 1], "final message").unwrap();
            exited(&stdout, "", 0)
        }),
    );
    let identity = ProcessIdentity::pin("codex_cli", &native_executable()).unwrap();
    let mut config = CliConfig::new("gpt-test", "codex", 60.0);
    config.effort = Some("medium".into());
    config.runner = Arc::clone(&runner) as Arc<dyn ProcessRunner>;
    config.environment = Some(base_environment());
    let provider: CodexBoundaryProvider =
        BoundaryProvider::new(CodexBoundaryAdapter, config, identity).unwrap();
    let sidecars = Mutex::new(Vec::new());
    let response = provider
        .complete_with_process_hook(&request("fixed system"), &|event| {
            if let ProcessEvent::Exit(exit) = event {
                sidecars.lock().unwrap().extend(exit.sidecars.clone());
            }
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(response.text.as_deref(), Some("final message"));
    let sidecars = sidecars.lock().unwrap();
    assert_eq!(sidecars.len(), 1);
    assert_eq!(sidecars[0].name, "last_message.txt");
    assert_eq!(sidecars[0].bytes, b"final message");
    assert_eq!(
        sidecars[0].sha256.as_deref(),
        Some(sha256("final message").as_str())
    );

    let commands = runner.commands.lock().unwrap();
    let argv = &commands[0].argv;
    let json_flag = argv.iter().rposition(|arg| arg == "--json").unwrap();
    let pair = |flag: &str, value: &str| {
        argv.windows(2)
            .position(|window| window[0] == flag && window[1] == value)
    };
    let strict = argv
        .iter()
        .position(|arg| arg == "--strict-config")
        .unwrap();
    assert!(strict < json_flag);
    assert!(pair("--disable", "unbounded_connection_retries").unwrap() < json_flag);
    // The system text is a developer-instructions value; stdin holds the transcript alone.
    assert_eq!(
        argv[json_flag - 2..json_flag],
        ["-c", "developer_instructions=\"fixed system\""]
    );
    assert_eq!(commands[0].stdin.as_deref(), Some("opening"));
    assert_eq!(Path::new(&argv[0]), provider.identity().path);
    let description = provider.description();
    assert_eq!(
        description["instruction_placement"],
        "developer_instructions_config"
    );
    assert_eq!(description["reports_served_model"], false);
    assert_eq!(description["per_call_timeout_s"], 60.0);
    // The stand-in executable has no model catalog to derive one from, so the call carries
    // a catalog the CLI refuses to load, and the render it could not make is disclosed.
    assert_eq!(
        response.raw.as_ref().unwrap()["boundary_catalog_refused"],
        "catalog_dump_failed"
    );
    assert_eq!(
        description["prompt_surface"],
        json!({"error": "catalog_dump_failed"})
    );
}

#[test]
fn codex_boundary_argv_passes_the_system_as_developer_instructions() {
    let directory = TempDir::new().unwrap();
    let io_dir = directory.path().join("io");
    let work_dir = directory.path().join("work");
    let mut config = CliConfig::new("gpt-test", "/nonexistent/codex", 60.0);
    config.effort = Some("high".into());
    let system = "line one\n\"quoted\" \\ back\ttab \u{7f} \u{1} ü\n";
    let built = CodexBoundaryAdapter.build(
        &config,
        &ModelRequest::new(
            system,
            vec![
                Message::user("first"),
                Message::assistant("reply"),
                Message::user("second"),
            ],
        ),
        Some("high"),
        &io_dir,
        &work_dir,
    );
    let legacy = CodexAdapter.build(
        &config,
        &ModelRequest::new(system, vec![Message::user("first")]),
        Some("high"),
        &io_dir,
        &work_dir,
    );
    // The v5.3 invocation still puts the system text inline and keeps its feature list.
    assert!(legacy.stdin.unwrap().starts_with("=== SYSTEM ===\n"));
    assert!(legacy.argv.iter().any(|arg| arg == "web_search_request"));

    let argv = &built.argv;
    for omitted in BOUNDARY_OMITTED_FEATURES {
        assert!(!argv.iter().any(|arg| arg == omitted), "{omitted}");
    }
    for setting in BOUNDARY_CONFIG_OVERRIDES {
        assert!(argv.iter().any(|arg| arg == setting), "{setting}");
    }
    let catalog = directory.path().join("home").join(BOUNDARY_CATALOG_FILE);
    assert!(argv.iter().any(|arg| *arg
        == format!(
            "model_catalog_json={}",
            toml_basic_string(&catalog.to_string_lossy())
        )));
    let developer = argv
        .iter()
        .find_map(|arg| arg.strip_prefix("developer_instructions="))
        .unwrap();
    assert_eq!(
        developer,
        "\"line one\\n\\\"quoted\\\" \\\\ back\\ttab \\u007F \\u0001 ü\\n\""
    );
    assert!(!developer.chars().any(char::is_control));
    // No `=== SYSTEM ===` block and no system byte reach stdin.
    let stdin = built.stdin.unwrap();
    assert_eq!(
        stdin,
        "[User]\nfirst\n\n[Assistant]\nreply\n\n[User]\nsecond"
    );
    assert!(!stdin.contains("line one"));
    assert_eq!(
        built.home_files.keys().collect::<Vec<_>>(),
        [BOUNDARY_CATALOG_FILE]
    );
    // An empty system text adds no developer instructions.
    let bare = CodexBoundaryAdapter.build(
        &config,
        &ModelRequest::new("", vec![Message::user("first")]),
        None,
        &io_dir,
        &work_dir,
    );
    assert!(
        !bare
            .argv
            .iter()
            .any(|arg| arg.starts_with("developer_instructions="))
    );
}

/// The shape of `codex debug models --bundled` for one model, trimmed to the fields the
/// boundary touches plus the instructions it must keep.
fn bundled_catalog() -> Value {
    json!({"models": [
        {"slug": "other-model", "tool_mode": "code_mode_only", "base_instructions": "B"},
        {"slug": "gpt-test", "base_instructions": "You are Codex.", "shell_type": "unified_exec",
         "tool_mode": "code_mode_only", "multi_agent_version": "v2",
         "apply_patch_tool_type": "freeform", "experimental_supported_tools": ["clock"],
         "model_messages": {"instructions_template": "T"}}
    ]})
}

#[test]
fn codex_boundary_catalog_drops_every_tool_field_and_keeps_the_instructions() {
    let derived: Value = serde_json::from_str(
        &boundary_catalog_from(&bundled_catalog().to_string(), "gpt-test").unwrap(),
    )
    .unwrap();
    let models = derived["models"].as_array().unwrap();
    assert_eq!(models.len(), 1);
    let entry = models[0].as_object().unwrap();
    for field in CATALOG_TOOL_FIELDS {
        assert!(!entry.contains_key(*field), "{field}");
    }
    assert_eq!(entry["experimental_supported_tools"], json!([]));
    assert_eq!(entry["base_instructions"], "You are Codex.");
    assert_eq!(
        entry["model_messages"],
        json!({"instructions_template": "T"})
    );
    assert_eq!(entry["shell_type"], "unified_exec");

    assert_eq!(
        boundary_catalog_from(&bundled_catalog().to_string(), "absent"),
        Err("model_not_in_bundled_catalog")
    );
    let mut twice = bundled_catalog();
    let copy = twice["models"][1].clone();
    twice["models"].as_array_mut().unwrap().push(copy);
    assert_eq!(
        boundary_catalog_from(&twice.to_string(), "gpt-test"),
        Err("model_not_in_bundled_catalog")
    );
    assert_eq!(
        boundary_catalog_from("not json", "gpt-test"),
        Err("catalog_not_json")
    );
}

#[test]
fn codex_prompt_render_summary_lists_nested_tools_and_digests_messages() {
    // The shape of `codex debug prompt-input` under the v5.3 settings with the bundled
    // catalog: code mode's `exec` and the collaboration tools in front of the model.
    let with_tools = json!([
        {"type": "additional_tools", "id": "at_1", "role": "developer", "tools": [
            {"type": "namespace", "name": "functions", "tools": [
                {"type": "custom", "name": "exec"},
                {"type": "function", "name": "request_user_input"}]},
            {"type": "namespace", "name": "collaboration", "tools": [
                {"type": "function", "name": "spawn_agent"}]}]},
        {"type": "message", "id": "m1", "role": "developer",
         "content": [{"type": "input_text", "text": "You are Codex."}]},
        {"type": "message", "id": "m2", "role": "user",
         "content": [{"type": "input_text", "text": "<prompt>"}]}
    ]);
    let summary = summarize_prompt_input(&with_tools.to_string()).unwrap();
    assert_eq!(
        summary["tools"],
        json!([
            "functions.exec",
            "functions.request_user_input",
            "collaboration.spawn_agent"
        ])
    );
    assert_eq!(
        summary["items"][1]["content"][0]["sha256"],
        sha256("You are Codex.")
    );
    assert!(!summary.to_string().contains("\"m1\""));

    // The boundary setup: no tools item, the vendor instructions, then the system text.
    let bare = json!([
        {"type": "message", "id": "m1", "role": "developer",
         "content": [{"type": "input_text", "text": "You are Codex."}]},
        {"type": "message", "id": "m3", "role": "developer",
         "content": [{"type": "input_text", "text": "<system>"}]},
        {"type": "message", "id": "m2", "role": "user",
         "content": [{"type": "input_text", "text": "<prompt>"}]}
    ]);
    let summary = summarize_prompt_input(&bare.to_string()).unwrap();
    assert_eq!(summary["tools"], json!([]));
    assert_eq!(summary["items"].as_array().unwrap().len(), 3);
    assert_eq!(
        summarize_prompt_input("{\"not\":\"a list\"}"),
        Err("render_not_json")
    );
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/boundary");

fn fixture(name: &str) -> String {
    fs::read_to_string(Path::new(FIXTURES).join(name)).unwrap()
}

#[test]
fn codex_config_notices_from_the_pinned_cli_are_not_retries() {
    // Live probe call 0 of codex-cli 0.172.0: two deprecation notices as `error` items, then
    // the answer. The notices are recorded, not counted as a client retry.
    let stdout = fixture("codex-0.172.0-config-notices.jsonl");
    let raw = parsed("codex_cli", &stdout, Some("USER_OVERRIDE"));
    assert_eq!(
        raw["cli_config_notices"],
        json!(["web_search_cached", "web_search_request"])
    );
    assert_eq!(raw["cli_turns"], 1);
    for absent in ["cli_client_retry", "native_tool_activity"] {
        assert!(!raw.contains_key(absent), "{absent}");
    }

    // The developer-instructions diagnostic: no notice, the canary, one clean turn.
    let raw = parsed(
        "codex_cli",
        &fixture("codex-0.172.0-developer-canary.jsonl"),
        Some("4396b9e628724e226e72a5bb44dc94ea"),
    );
    assert_eq!(raw["cli_turns"], 1);
    for absent in [
        "cli_config_notices",
        "cli_client_retry",
        "native_tool_activity",
    ] {
        assert!(!raw.contains_key(absent), "{absent}");
    }

    // Reconnects, the WebSocket-to-HTTPS fallback item and a failed turn are retries, even
    // beside recognised notices.
    let failed = fixture("codex-0.172.0-reconnect-fallback.jsonl");
    let raw = parsed("codex_cli", &failed, None);
    assert_eq!(raw["cli_client_retry"], true);
    let fallback = failed
        .lines()
        .find(|line| line.contains("Falling back from WebSockets"))
        .unwrap();
    let message =
        json!({"type":"item.completed","item":{"id":"i9","type":"agent_message","text":"x"}});
    let alone = codex_stream(
        &[serde_json::from_str(fallback).unwrap(), message.clone()],
        1,
    );
    assert_eq!(
        parsed("codex_cli", &alone, Some("x"))["cli_client_retry"],
        true
    );

    // Anything but the exact notice fails closed as a retry: an altered message, another
    // feature, a notice before completion, or an error item with no message.
    let notice = stdout.lines().nth(1).unwrap();
    let altered: Vec<Value> = vec![
        serde_json::from_str(&notice.replace("web search is enabled", "web search is on")).unwrap(),
        serde_json::from_str(&notice.replace("web_search_cached", "shell_tool")).unwrap(),
        serde_json::from_str(&notice.replace("item.completed", "item.started")).unwrap(),
        json!({"type":"item.completed","item":{"id":"i8","type":"error"}}),
    ];
    for event in altered {
        let raw = parsed(
            "codex_cli",
            &codex_stream(&[event.clone(), message.clone()], 1),
            Some("x"),
        );
        assert_eq!(raw["cli_client_retry"], true, "{event}");
        assert!(!raw.contains_key("cli_config_notices"), "{event}");
    }
}

#[test]
fn codex_boundary_voids_every_tool_item_and_unknown_event() {
    let message =
        json!({"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"x"}});
    // Codex's own MCP-resource discovery, tolerated by the v5.3 adapter when empty, is tool
    // activity at the boundary, where no tool is offered.
    let discovery = json!({"type":"item.completed","item":{"id":"i2","type":"mcp_tool_call",
        "server":"codex","tool":"list_mcp_resources","status":"completed",
        "result":{"content":[{"type":"text","text":"{\"resources\":[]}"}]}}});
    let stdout = codex_stream(&[discovery, message.clone()], 1);
    let raw = parsed("codex_cli", &stdout, Some("x"));
    assert_eq!(raw["native_tool_events"], json!(["mcp_tool_call"]));
    let legacy = CodexAdapter.parse(
        &CliConfig::new("", "", 0.0),
        &exited(&stdout, "", 0).result,
        &ModelRequest::default(),
        TempDir::new().unwrap().path(),
    );
    assert!(!legacy.raw.unwrap().contains_key("native_tool_activity"));

    for (event, label) in [
        (
            json!({"type":"item.completed","item":{"id":"i3","type":"todo_list","items":[]}}),
            "todo_list",
        ),
        (
            json!({"type":"item.started","item":{"id":"i4","type":"collab_tool_call"}}),
            "collab_tool_call",
        ),
        (
            json!({"type":"turn.plan_updated"}),
            "unlisted_event:turn.plan_updated",
        ),
        (json!({"type":"Tool Call!"}), "unlisted_event"),
    ] {
        let raw = parsed(
            "codex_cli",
            &codex_stream(&[event, message.clone()], 1),
            Some("x"),
        );
        assert_eq!(raw["native_tool_activity"], true, "{label}");
        assert!(
            raw["native_tool_events"]
                .as_array()
                .unwrap()
                .contains(&json!(label)),
            "{label}"
        );
    }
}

#[test]
fn claude_rate_limit_event_is_recorded_and_only_allowed_stands() {
    // The event Claude Code 2.1.333 emitted in the passing probe, beside a clean result.
    let event: Value =
        serde_json::from_str(fixture("claude-2.1.333-rate-limit-allowed.jsonl").trim()).unwrap();
    let response = |event: &Value| {
        reparse(
            "claude_cli",
            0,
            false,
            claude_stream(claude_result(), std::slice::from_ref(event)).as_bytes(),
            &[],
        )
        .unwrap()
    };
    let allowed = response(&event);
    assert!(allowed.error.is_none(), "{:?}", allowed.error);
    assert_eq!(allowed.text.as_deref(), Some("{\"actions\":[]}"));
    let raw = allowed.raw.unwrap();
    assert_eq!(
        raw["cli_rate_limit"],
        json!({"status":"allowed","window":"seven_day","utilization":0.5,"resets_at":"1796479200",
            "overage_status":"rejected",
            "windows":{"seven_day":{"status":"allowed","utilization":0.5,"resets_at":"1796479200"}}})
    );
    assert_eq!(raw["cli_rate_limit_events"], 1);
    assert!(!raw.contains_key("cli_quota_signal"));
    // Nothing else about the allowed call moved.
    let plain = reparse(
        "claude_cli",
        0,
        false,
        claude_stream(claude_result(), &[]).as_bytes(),
        &[],
    )
    .unwrap();
    let mut without = raw.clone();
    without.remove("cli_rate_limit");
    without.remove("cli_rate_limit_events");
    assert_eq!(without, plain.raw.unwrap());

    // `allowed_warning` (emitted by Claude CLI once a window passes 75% utilisation while still
    // permitting the call) must stand and stay recorded without a quota signal.
    let mut warning = event.clone();
    warning["rate_limit_info"]["status"] = json!("allowed_warning");
    warning["rate_limit_info"]["unifiedWindows"]["seven_day"]["status"] = json!("allowed_warning");
    warning["rate_limit_info"]["unifiedWindows"]["seven_day"]["utilization"] = json!(0.75);
    let allowed_warning = response(&warning);
    assert!(
        allowed_warning.error.is_none(),
        "{:?}",
        allowed_warning.error
    );
    assert_eq!(allowed_warning.text.as_deref(), Some("{\"actions\":[]}"));
    let warning_raw = allowed_warning.raw.unwrap();
    assert_eq!(warning_raw["cli_rate_limit"]["status"], "allowed_warning");
    assert_eq!(
        warning_raw["cli_rate_limit"]["windows"]["seven_day"]["status"],
        "allowed_warning"
    );
    assert!(!warning_raw.contains_key("cli_quota_signal"));

    let mut rejected = event.clone();
    rejected["rate_limit_info"]["status"] = json!("rejected");
    let mut rejected_window = event.clone();
    rejected_window["rate_limit_info"]["unifiedWindows"]["seven_day"]["status"] = json!("rejected");
    let mut unreported = event.clone();
    unreported["rate_limit_info"]
        .as_object_mut()
        .unwrap()
        .remove("status");
    for (event, signal) in [
        (rejected, "rejected"),
        (rejected_window, "rejected"),
        (unreported, "unreported"),
    ] {
        let voided = response(&event);
        let error = voided.error.as_deref().unwrap();
        assert!(
            error.contains(&format!("rate limit status {signal}")),
            "{error}"
        );
        assert_eq!(voided.raw.unwrap()["cli_quota_signal"], signal);
    }
}

#[test]
fn identity_refuses_symlinks_scripts_and_non_native_files() {
    let directory = TempDir::new().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let native = native_copy(&root, "vendor-native");
    let identity = ProcessIdentity::pin("claude_cli", &native).unwrap();
    assert_eq!(
        identity.executable_sha256,
        sha256(fs::read(&native).unwrap())
    );
    assert_eq!(identity.manifest_sha256, None);
    assert!(
        !identity
            .record()
            .to_string()
            .contains(root.to_str().unwrap())
    );

    let link = root.join("launcher");
    std::os::unix::fs::symlink(&native, &link).unwrap();
    let script = root.join("launcher.js");
    fs::write(&script, "#!/usr/bin/env node\n").unwrap();
    let text = root.join("notes");
    fs::write(&text, "plain text").unwrap();
    for (path, reason) in [
        (link.as_path(), "symlink"),
        (script.as_path(), "script"),
        (text.as_path(), "not a native executable"),
        (Path::new("vendor-native"), "absolute"),
    ] {
        let error = ProcessIdentity::pin("claude_cli", path)
            .unwrap_err()
            .to_string();
        assert!(error.contains(reason), "{error}");
    }
    // A symlinked launcher resolves to the native file, which is what gets pinned.
    assert_eq!(
        resolve_native_executable("claude_cli", link.to_str().unwrap()).unwrap(),
        native
    );
    assert!(resolve_native_executable("claude_cli", script.to_str().unwrap()).is_err());

    // The Codex npm launcher is a script; its package layout names the native binary.
    let (triple, platform) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => ("aarch64-apple-darwin", "darwin-arm64"),
        ("macos", _) => ("x86_64-apple-darwin", "darwin-x64"),
        (_, "aarch64") => ("aarch64-unknown-linux-musl", "linux-arm64"),
        _ => ("x86_64-unknown-linux-musl", "linux-x64"),
    };
    let package = root.join("codex");
    let platform_package = package
        .join("node_modules/@openai")
        .join(format!("codex-{platform}"));
    let vendored = platform_package.join("vendor").join(triple).join("bin");
    fs::create_dir_all(&vendored).unwrap();
    fs::create_dir_all(package.join("bin")).unwrap();
    fs::write(package.join("bin/codex.js"), "#!/usr/bin/env node\n").unwrap();
    fs::write(
        platform_package.join("package.json"),
        "{\"name\":\"fixture\"}",
    )
    .unwrap();
    let vendored = native_copy(&vendored, "codex");
    let launcher = root.join("codex-launcher");
    std::os::unix::fs::symlink(package.join("bin/codex.js"), &launcher).unwrap();
    assert_eq!(
        resolve_native_executable("codex_cli", launcher.to_str().unwrap()).unwrap(),
        vendored
    );
    let codex = ProcessIdentity::resolve("codex_cli", launcher.to_str().unwrap()).unwrap();
    assert_eq!(codex.path, vendored);
    assert_eq!(
        codex.manifest_sha256.as_deref(),
        Some(sha256("{\"name\":\"fixture\"}").as_str())
    );
}

struct Fixed(ProcessResult, bool);

#[async_trait]
impl ProcessRunner for Fixed {
    async fn run(&self, command: &Command) -> ProcessResult {
        if self.1 {
            let output = command.argv.iter().position(|arg| arg == "-o").unwrap();
            fs::write(&command.argv[output + 1], "final message").unwrap();
        }
        self.0.clone()
    }
}

/// The v5.3 adapters share their call path with the boundary adapters. These values were
/// captured from the commit before the boundary existed: setup revisions, endpoint
/// identities and whole serialized responses must not move.
#[tokio::test]
async fn v53_adapter_identity_and_responses_match_goldens_from_before_the_boundary() {
    fn config() -> CliConfig {
        let mut config = CliConfig::new("golden-model", "golden-binary", 30.0);
        config.version = Some("1.2.3".into());
        config.effort = Some("high".into());
        config.environment = Some(
            [
                ("PATH", "/usr/bin:/bin"),
                ("HOME", "/nonexistent/golden-home"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into(),
        );
        config
    }
    let claude = CliProvider::new(ClaudeAdapter, config());
    assert_eq!(claude.setup_revision(), "a9067900e57dc4d2");
    assert_eq!(claude.endpoint_identity(), "52fb2c1bf7d181ba");
    let codex = CliProvider::new(CodexAdapter, config());
    assert_eq!(codex.setup_revision(), "ff96b0141064c9fa");
    assert_eq!(codex.endpoint_identity(), "393465feb8abb1c0");

    async fn response<A: CliAdapter>(
        adapter: A,
        mut config: CliConfig,
        result: (&str, i32, bool),
        sidecar: bool,
        system: &str,
    ) -> String {
        config.runner = Arc::new(Fixed(
            ProcessResult {
                returncode: result.1,
                stdout: result.0.to_owned(),
                stderr: String::new(),
                duration_s: 0.0,
                timed_out: result.2,
                launch_error: None,
            },
            sidecar,
        ));
        let mut response = CliProvider::new(adapter, config)
            .complete(&ModelRequest::new(system, vec![Message::user("opening")]))
            .await;
        response.latency_s = 0.0;
        sha256(serde_json::to_string(&response).unwrap())
    }
    let claude_stdout = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"result":"hello","session_id":"s-1","stop_reason":"end_turn","total_cost_usd":0.5,"usage":{"input_tokens":3,"output_tokens":5},"modelUsage":{"golden-model":{}}}"#;
    let codex_stdout = "{\"type\":\"thread.started\",\"thread_id\":\"t-1\"}\n{\"type\":\"item.completed\",\"item\":{\"id\":\"x\",\"type\":\"todo_list\"}}\n{\"type\":\"item.completed\",\"item\":{\"id\":\"c\",\"type\":\"command_execution\"}}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"cached_input_tokens\":2,\"output_tokens\":4,\"reasoning_output_tokens\":1}}";
    let overflow = "s".repeat(MAX_ARG_BYTES + 1);
    for (digest, golden) in [
        (
            response(
                ClaudeAdapter,
                config(),
                (claude_stdout, 0, false),
                false,
                "sys",
            )
            .await,
            "71ad9f5239419b6c327a0e10696c299036cb77f58418047e4e63d9bddc714978",
        ),
        (
            response(
                ClaudeAdapter,
                config(),
                (claude_stdout, -9, true),
                false,
                "sys",
            )
            .await,
            "30599410a9fee7f74ec23f15f28c72d5e06afb134ddf8b5d3198e6d2cda52458",
        ),
        (
            response(
                ClaudeAdapter,
                config(),
                (claude_stdout, 0, false),
                false,
                &overflow,
            )
            .await,
            "922ed8a5f4c4d948bbbedd564b2330630aba1db8a34d6f63444ab7ba4d208fee",
        ),
        (
            response(
                CodexAdapter,
                config(),
                (codex_stdout, 0, false),
                true,
                "sys",
            )
            .await,
            "dbe61ba95731e6f35587b3d5b5b6fc48de0b109ff962ece1d60e9337bf439ed7",
        ),
        (
            response(
                CodexAdapter,
                config(),
                (codex_stdout, -9, true),
                true,
                "sys",
            )
            .await,
            "48de343e5308eac49cc4b9302d55959d5dca265568c1fd91282f73bf862f7b49",
        ),
    ] {
        assert_eq!(digest, golden);
    }
}

/// Against an installed Codex CLI, without inference: the derived catalog loads and the
/// CLI's own render of the boundary prompt lists no tool. Set `IDENTITYBENCH_CODEX_NATIVE`
/// to the native executable and `IDENTITYBENCH_CODEX_MODEL` to a catalog model.
#[test]
#[ignore = "needs an installed native Codex CLI; makes no model call"]
fn installed_codex_renders_a_tool_free_boundary_prompt() {
    let executable = PathBuf::from(std::env::var("IDENTITYBENCH_CODEX_NATIVE").unwrap());
    let model = std::env::var("IDENTITYBENCH_CODEX_MODEL").unwrap();
    let identity = ProcessIdentity::pin("codex_cli", &executable).unwrap();
    let mut config = CliConfig::new(model, "codex", 60.0);
    config.effort = Some("high".into());
    let provider: CodexBoundaryProvider =
        BoundaryProvider::new(CodexBoundaryAdapter, config, identity).unwrap();
    let surface = provider.description()["prompt_surface"].clone();
    println!("{}", serde_json::to_string_pretty(&surface).unwrap());
    assert_eq!(surface["tools"], json!([]), "{surface}");
    let roles: Vec<&str> = surface["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["developer", "developer", "user"]);
}
