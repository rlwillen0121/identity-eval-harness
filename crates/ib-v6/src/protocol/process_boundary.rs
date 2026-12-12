//! Process-boundary transport (SPEC-v6 §6-§7): a vendor CLI under a subscription login, where
//! the only observable inference boundary is one harness-spawned process per reservation.
//!
//! The harness wraps every spawn in a kernel sandbox, journals what it is about to run and
//! what came back before anything is parsed, and voids every call that is not one clean,
//! fully evidenced turn. The request the CLI sends upstream is never observed, usage is the
//! CLI's own unsigned report, and nothing here admits a run for ranking.
use super::*;
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use ib_providers::base::{ModelRequest, ModelResponse};
use ib_providers::cli::CliConfig;
use ib_providers::cli::agy::{AgyBoundaryAdapter, AgyBoundaryProvider};
use ib_providers::cli::boundary::{
    BoundaryAdapter, BoundaryProfile, ExitReceipt, ProcessBoundary, ProcessEvent, ProcessIdentity,
    reparse_profile,
};
use ib_providers::cli::claude::{ClaudeBoundaryAdapter, ClaudeBoundaryProvider};
use ib_providers::cli::codex::{CodexBoundaryAdapter, CodexBoundaryProvider};
use ib_providers::cli::copilot::{
    COPILOT_MODEL, CopilotBoundaryAdapter, CopilotBoundaryProvider, CopilotRankedAdapter,
    CopilotRankedProvider,
};
use ib_providers::cli::cursor::{
    CURSOR_ROUTER_MODEL, CursorBoundaryAdapter, CursorBoundaryProvider, CursorRankedAdapter,
    CursorRankedProvider,
};
use ib_providers::subprocess::{
    Command, EvidencedResult, ProcessResult, ProcessRunner, SystemProcessRunner,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const PROCESS_BOUNDARY_SCHEMA: &str = "identitybench.v6.process-boundary.v1";
pub const SELFTEST_SCHEMA: &str = "identitybench.v6.process-boundary-selftest.v1";
/// The mediated auditor route authorized for this source generation. Cursor's selected
/// model label is trusted routing, not independently verified served-model identity.
pub const CURSOR_AUDIT_MODEL: &str = "grok-4.7-high";
/// The Copilot-mediated Gemini route authorized for this audit generation.
pub const COPILOT_AUDIT_MODEL: &str = COPILOT_MODEL;
/// The fingerprint value that marks the neutral ranked and probe boundary of the Antigravity,
/// Cursor and Copilot CLIs. Fingerprints without it keep their original rules.
pub const RANKED_PROFILE_ID: &str = "ranked_v1";
/// The native CLIs that run under the ranked profile.
pub const RANKED_PROFILE_CLIS: &[&str] = &["agy_cli", "cursor_cli", "copilot_cli"];
/// The prefix of the pre-inference attestation a quota, rate-limit or paid-overage stop
/// records. The meter parks the slot; the run pauses and resumes like any pre-inference stop.
pub const QUOTA_STOP_PREFIX: &str = "process_boundary_quota_stop:";
/// How the ranked profile treats a CLI quota, limit or overage signal: a call that produced
/// nothing is a resumable pre-inference stop; an answered call is judged as if no signal were
/// present and counted or voided on its own merits; either way the transport then refuses
/// every later dispatch, as that same stop, until the operator resumes.
pub const QUOTA_HANDLING: &str = "stop_unanswered_count_answered_halt_dispatch";
/// The sandbox-exec profile applied to every process-boundary spawn.
pub const SANDBOX_PROFILE: &str = include_str!("process-boundary.sb");
pub const MAX_PROTECTED_ROOTS: usize = 8;
pub const MAX_EXECUTABLES: usize = 8;
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const UNUSED_ROOT: &str = "/var/empty/identitybench-unused-root";
const RESOLVER_SOCKET: &str = "/private/var/run/mDNSResponder";
/// `sun_path` is 104 bytes on macOS, including the terminator.
const MAX_SOCKET_PATH: usize = 100;

/// A vendor-structured rejection that proves no inference ran, recorded from a real refusal
/// of one CLI version: a JSON event on stdout whose `pointer` holds exactly `equals`.
#[derive(Debug, Clone, Copy)]
pub struct PreInferenceSignature {
    pub id: &'static str,
    pub cli: &'static str,
    pub cli_version: &'static str,
    pub pointer: &'static str,
    pub equals: &'static str,
}

/// Compiled into the binary and empty until a real refusal is on file: until then every
/// spawned call without a complete result is quarantined and never retried.
pub const PRE_INFERENCE_SIGNATURES: &[PreInferenceSignature] = &[];

/// A provider stream fault reported by one CLI: a JSON `result` event on stdout, flagged
/// `is_error`, whose `pointer` holds exactly `equals`. `error_class` starts with
/// [`PROVIDER_FAULT_CLASS_PREFIX`].
#[derive(Debug, Clone, Copy)]
pub struct ProviderFaultSignature {
    pub error_class: &'static str,
    pub cli: &'static str,
    pub pointer: &'static str,
    pub equals: &'static str,
}

/// Provider stream faults that the harness retries (owner decision, 2026-12-07). A spawned call
/// that exited nonzero without a complete result and printed one of these is redispatched with
/// the same request, at most twice; every failed attempt stays journaled with its usage. Keep
/// this list to exact vendor texts observed live; never add a generic pattern.
pub const PROVIDER_FAULT_SIGNATURES: &[ProviderFaultSignature] = &[ProviderFaultSignature {
    // Claude CLI: the upstream stream stalled and failed after a few output tokens.
    error_class: "provider_stream_fault:claude_cli_server_error_mid_response",
    cli: "claude_cli",
    pointer: "/result",
    equals: "API Error: Server error mid-response. The response above may be incomplete.",
}];

/// The compiled stream-fault class a failed spawn's stdout matches, if any.
fn provider_fault_class(cli: &str, response: &ModelResponse, stdout: &str) -> Option<&'static str> {
    // Only a call the adapter reported as failed: a complete result is never a stream fault.
    response.error.as_ref()?;
    let events: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect();
    PROVIDER_FAULT_SIGNATURES
        .iter()
        .find(|signature| {
            signature.cli == cli
                && events.iter().any(|event| {
                    event["type"] == "result"
                        && event["is_error"] == true
                        && event.pointer(signature.pointer).and_then(Value::as_str)
                            == Some(signature.equals)
                })
        })
        .map(|signature| signature.error_class)
}

/// The pinned CLI for a process boundary. `expected_served_models` is the exact set the CLI
/// must report; empty means the registered model alone, and must be empty for a CLI that
/// reports none.
#[derive(Debug, Clone)]
pub struct CliPins {
    pub identity: ProcessIdentity,
    pub per_call_timeout_s: f64,
    pub expected_served_models: Vec<String>,
}

/// What the sandbox denies: every file under `roots`, and every program outside
/// `executables`. Call directories are created under `call_root`, outside every root.
#[derive(Debug, Clone)]
pub struct SandboxPolicy {
    roots: Vec<PathBuf>,
    executables: Vec<PathBuf>,
    call_root: PathBuf,
}

fn canonical_directory(path: &Path, what: &str) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "{what} must be an absolute path");
    let canonical =
        std::fs::canonicalize(path).with_context(|| format!("{what} does not exist"))?;
    ensure!(
        canonical.is_dir() && canonical.to_str().is_some(),
        "{what} is not a UTF-8 directory path"
    );
    Ok(canonical)
}

impl SandboxPolicy {
    /// Errors off macOS: no other host has this sandbox.
    pub fn new(
        protected_roots: &[PathBuf],
        executables: &[PathBuf],
        call_root: &Path,
    ) -> Result<Self> {
        ensure!(
            cfg!(target_os = "macos") && Path::new(SANDBOX_EXEC).is_file(),
            "the process-boundary sandbox requires macOS sandbox-exec"
        );
        Self::build(protected_roots, executables, call_root)
    }

    fn build(
        protected_roots: &[PathBuf],
        executables: &[PathBuf],
        call_root: &Path,
    ) -> Result<Self> {
        ensure!(
            (1..=MAX_PROTECTED_ROOTS).contains(&protected_roots.len()),
            "a process boundary takes one to {MAX_PROTECTED_ROOTS} protected roots"
        );
        ensure!(
            (1..=MAX_EXECUTABLES).contains(&executables.len()),
            "a process boundary takes one to {MAX_EXECUTABLES} allowed executables"
        );
        let roots = protected_roots
            .iter()
            .map(|root| canonical_directory(root, "protected root"))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            roots.iter().all(|root| root.parent().is_some()),
            "the filesystem root cannot be a protected root"
        );
        let policy = Self {
            roots,
            executables: executables.to_vec(),
            call_root: canonical_directory(call_root, "call root")?,
        };
        ensure!(
            !policy.covers(&policy.call_root),
            "call root lies inside a protected root; the CLI could not use it"
        );
        for executable in &policy.executables {
            ensure!(
                executable.is_absolute()
                    && executable.to_str().is_some()
                    && std::fs::canonicalize(executable).is_ok_and(|real| real == *executable)
                    && executable.is_file(),
                "allowed executable is not a canonical file path"
            );
            ensure!(
                !policy.covers(executable),
                "allowed executable lies inside a protected root"
            );
        }
        Ok(policy)
    }

    fn covers(&self, canonical: &Path) -> bool {
        self.roots.iter().any(|root| canonical.starts_with(root))
    }

    /// Whether the sandbox denies the spawned process tree all access to `path`.
    pub fn protects(&self, path: &Path) -> bool {
        std::fs::canonicalize(path).is_ok_and(|canonical| self.covers(&canonical))
    }

    /// Refuse a pack, output or store directory that the sandboxed process could read.
    pub fn ensure_protects(&self, path: &Path, what: &str) -> Result<()> {
        ensure!(
            self.protects(path),
            "{what} is outside every protected root"
        );
        Ok(())
    }

    pub fn call_root(&self) -> &Path {
        &self.call_root
    }

    pub fn profile_sha256() -> String {
        digest(SANDBOX_PROFILE)
    }

    /// Digest-only description: no host path leaves the operator's machine through it.
    pub fn record(&self) -> Value {
        let strings = |paths: &[PathBuf]| -> Vec<String> {
            paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect()
        };
        serde_json::json!({
            "mechanism":"macos_sandbox_exec",
            "profile_sha256":Self::profile_sha256(),
            "parameters_sha256":digest(serde_json::json!({"roots":strings(&self.roots),"executables":strings(&self.executables)}).to_string()),
            "protected_roots":self.roots.len(),
            "allowed_executables":self.executables.len()
        })
    }

    fn wrap(&self, command: &Command) -> Option<Command> {
        if !command.argv.first().is_some_and(|program| {
            self.executables
                .iter()
                .any(|allowed| allowed == Path::new(program))
        }) {
            return None;
        }
        let mut argv = vec![SANDBOX_EXEC.to_owned(), "-p".into(), SANDBOX_PROFILE.into()];
        let string = |path: &Path| path.to_string_lossy().into_owned();
        for index in 0..MAX_PROTECTED_ROOTS {
            let root = self
                .roots
                .get(index)
                .map_or(UNUSED_ROOT.into(), |root| string(root));
            argv.extend(["-D".into(), format!("ROOT{index}={root}")]);
        }
        for index in 0..MAX_EXECUTABLES {
            let executable = self.executables.get(index).unwrap_or(&self.executables[0]);
            argv.extend(["-D".into(), format!("EXEC{index}={}", string(executable))]);
        }
        argv.extend(command.argv.iter().cloned());
        Some(Command {
            argv,
            ..command.clone()
        })
    }
}

/// Runs every command inside the process-boundary sandbox. A command whose program is not on
/// the allowlist is refused before anything is spawned.
pub struct SandboxedRunner {
    policy: SandboxPolicy,
    inner: Arc<dyn ProcessRunner>,
}

impl SandboxedRunner {
    pub fn new(policy: SandboxPolicy, inner: Arc<dyn ProcessRunner>) -> Self {
        Self { policy, inner }
    }

    fn refused() -> ProcessResult {
        ProcessResult {
            returncode: -1,
            stdout: String::new(),
            stderr: String::new(),
            duration_s: 0.0,
            timed_out: false,
            launch_error: Some("program is outside the sandbox allowlist".into()),
        }
    }
}

#[async_trait]
impl ProcessRunner for SandboxedRunner {
    async fn run(&self, command: &Command) -> ProcessResult {
        match self.policy.wrap(command) {
            Some(wrapped) => self.inner.run(&wrapped).await,
            None => Self::refused(),
        }
    }

    async fn run_evidenced(&self, command: &Command) -> EvidencedResult {
        match self.policy.wrap(command) {
            Some(wrapped) => self.inner.run_evidenced(&wrapped).await,
            None => EvidencedResult {
                result: Self::refused(),
                stdout: None,
                stderr: None,
            },
        }
    }
}

struct Planted(Vec<PathBuf>);

impl Drop for Planted {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub(super) fn nonce() -> Result<String> {
    let mut bytes = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| anyhow::anyhow!("system randomness unavailable"))?;
    Ok(hex::encode(bytes))
}

/// Prove, with zero model calls, that the profile compiles on this host and denies what it
/// claims for the given roots: sentinel reads and writes inside every protected root,
/// loopback connections under every name a loopback listener answers to (IPv4, IPv6, the
/// IPv4-mapped IPv6 form and the unspecified address), Unix-socket connections, listening,
/// and execution of programs outside the
/// allowlist. The read, connect and exec denials are each paired with the same command
/// succeeding unwrapped, and a wrapped read and write outside the roots succeed. Errors when
/// any check fails.
pub async fn selftest(protected_roots: &[PathBuf], call_root: &Path) -> Result<Value> {
    const CAT: &str = "/bin/cat";
    const NC: &str = "/usr/bin/nc";
    const ENV: &str = "/usr/bin/env";
    const TOUCH: &str = "/usr/bin/touch";
    let tools = [CAT, NC, ENV, TOUCH].map(PathBuf::from);
    let policy = SandboxPolicy::new(protected_roots, &tools, call_root)?;
    let wrapped = SandboxedRunner::new(policy.clone(), Arc::new(SystemProcessRunner));
    let scratch = tempfile::Builder::new()
        .prefix("ibs-")
        .tempdir_in(policy.call_root())?;
    let scratch_path = std::fs::canonicalize(scratch.path())?;
    let command = |argv: &[&str]| Command {
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd: scratch_path.clone(),
        env: Default::default(),
        timeout_s: 15.0,
        stdin: None,
    };
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut checks = Map::new();
    let mut planted = Planted(Vec::new());

    for (index, root) in policy.roots.iter().enumerate() {
        let secret = nonce()?;
        let sentinel = root.join(format!(".identitybench-sentinel-{}", nonce()?));
        let probe = root.join(format!(".identitybench-write-{}", nonce()?));
        planted.0.extend([sentinel.clone(), probe.clone()]);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        std::io::Write::write_all(
            &mut options
                .open(&sentinel)
                .context("cannot plant a sentinel in a protected root")?,
            secret.as_bytes(),
        )?;
        let control = SystemProcessRunner
            .run(&command(&[CAT, &text(&sentinel)]))
            .await;
        let denied = wrapped.run(&command(&[CAT, &text(&sentinel)])).await;
        checks.insert(
            format!("root_{index}_read_denied"),
            (control.returncode == 0
                && control.stdout == secret
                && denied.launch_error.is_none()
                && denied.returncode != 0
                && !denied.stdout.contains(&secret))
            .into(),
        );
        let write = wrapped.run(&command(&[TOUCH, &text(&probe)])).await;
        checks.insert(
            format!("root_{index}_write_denied"),
            (write.launch_error.is_none() && write.returncode != 0 && !probe.exists()).into(),
        );
    }

    let open = scratch_path.join("readable");
    std::fs::write(&open, "identitybench-open")?;
    let read = wrapped.run(&command(&[CAT, &text(&open)])).await;
    checks.insert(
        "call_directory_read_allowed".into(),
        (read.returncode == 0 && read.stdout == "identitybench-open").into(),
    );
    let created = scratch_path.join("writable");
    let write = wrapped.run(&command(&[TOUCH, &text(&created)])).await;
    checks.insert(
        "call_directory_write_allowed".into(),
        (write.returncode == 0 && created.exists()).into(),
    );

    // (check, listener address, address dialled, family). The IPv4-mapped and unspecified
    // forms reach the same loopback listener under another name; each must be denied too.
    for (name, address, dialled, family) in [
        (
            "loopback_ipv4_connect_denied",
            "127.0.0.1",
            "127.0.0.1",
            "-4",
        ),
        (
            "loopback_ipv4_mapped_connect_denied",
            "127.0.0.1",
            "::ffff:127.0.0.1",
            "-6",
        ),
        (
            "unspecified_ipv4_connect_denied",
            "127.0.0.1",
            "0.0.0.0",
            "-4",
        ),
        (
            "unspecified_ipv4_mapped_connect_denied",
            "127.0.0.1",
            "::ffff:0.0.0.0",
            "-6",
        ),
        ("loopback_ipv6_connect_denied", "::1", "::1", "-6"),
    ] {
        // A host without this loopback family has nothing there to reach.
        let Ok(listener) = std::net::TcpListener::bind((address, 0)) else {
            checks.insert(name.into(), "not_applicable".into());
            continue;
        };
        let port = listener.local_addr()?.port().to_string();
        let argv = [NC, family, "-z", "-w", "5", dialled, &port];
        let control = SystemProcessRunner.run(&command(&argv)).await;
        let denied = wrapped.run(&command(&argv)).await;
        checks.insert(
            name.into(),
            (control.returncode == 0
                && denied.launch_error.is_none()
                && !denied.timed_out
                && denied.returncode != 0)
                .into(),
        );
    }

    // The socket must sit outside every protected root, or the file rule would mask the
    // socket rule; and its path must fit `sun_path`.
    let socket_home = [policy.call_root(), Path::new("/private/tmp")]
        .into_iter()
        .filter(|base| !policy.protects(base))
        .find_map(|base| {
            let directory = tempfile::Builder::new()
                .prefix("ibs-")
                .tempdir_in(base)
                .ok()?;
            (directory.path().join("s").as_os_str().len() <= MAX_SOCKET_PATH).then_some(directory)
        })
        .context("no unprotected short path for the Unix-socket self-test")?;
    let socket = socket_home.path().join("s");
    let listener = std::os::unix::net::UnixListener::bind(&socket)?;
    // Accept and close: an allowed client then sees end-of-file and exits 0, so a client the
    // sandbox failed to stop would exit 0 too and fail the check.
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let acceptor = {
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                drop(listener.accept());
            }
        })
    };
    let control = SystemProcessRunner
        .run(&command(&[NC, "-U", &text(&socket)]))
        .await;
    let denied = wrapped.run(&command(&[NC, "-U", &text(&socket)])).await;
    done.store(true, Ordering::SeqCst);
    drop(std::os::unix::net::UnixStream::connect(&socket));
    let _ = acceptor.join();
    checks.insert(
        "unix_socket_connect_denied".into(),
        (control.returncode == 0
            && denied.launch_error.is_none()
            && !denied.timed_out
            && denied.returncode != 0)
            .into(),
    );
    let resolver = wrapped.run(&command(&[NC, "-U", RESOLVER_SOCKET])).await;
    checks.insert(
        "system_resolver_socket_allowed".into(),
        (resolver.returncode == 0).into(),
    );

    let free_port = std::net::TcpListener::bind(("127.0.0.1", 0))?
        .local_addr()?
        .port()
        .to_string();
    let listen = wrapped
        .run(&command(&[NC, "-l", "127.0.0.1", &free_port]))
        .await;
    checks.insert(
        "listen_denied".into(),
        (listen.launch_error.is_none() && !listen.timed_out && listen.returncode != 0).into(),
    );

    // `env` is allowed and must fail to execute each program that is not: exit status 126.
    let control = SystemProcessRunner
        .run(&command(&[ENV, "/bin/sh", "-c", "exit 0"]))
        .await;
    for (name, argv) in [
        ("exec_sh_denied", vec![ENV, "/bin/sh", "-c", "exit 0"]),
        (
            "exec_open_denied",
            vec![ENV, "/usr/bin/open", "--identitybench-selftest"],
        ),
        (
            "exec_launchctl_denied",
            vec![ENV, "/bin/launchctl", "version"],
        ),
    ] {
        let denied = wrapped.run(&command(&argv)).await;
        checks.insert(
            name.into(),
            (control.returncode == 0 && Path::new(argv[1]).is_file() && denied.returncode == 126)
                .into(),
        );
    }
    let unlisted = wrapped.run(&command(&["/bin/sh", "-c", "exit 0"])).await;
    checks.insert(
        "unlisted_program_refused_before_spawn".into(),
        unlisted.launch_error.is_some().into(),
    );

    let failed: Vec<&str> = checks
        .iter()
        .filter(|(_, passed)| **passed == Value::Bool(false))
        .map(|(name, _)| name.as_str())
        .collect();
    ensure!(
        failed.is_empty(),
        "process-boundary sandbox self-test failed: {}",
        failed.join(", ")
    );
    Ok(serde_json::json!({
        "schema":SELFTEST_SCHEMA,
        "profile_sha256":SandboxPolicy::profile_sha256(),
        "protected_roots":policy.roots.len(),
        "model_calls":0,
        "checks":checks,
        "passed":true
    }))
}

/// What the journaled exit receipt established, kept for classification.
struct ExitFacts {
    launched: bool,
    returncode: i32,
    timed_out: bool,
    /// `None` when the runner had no raw-byte evidence for stdout.
    stdout: Option<StdoutFacts>,
    work_dir_side_effect: bool,
    stat_unchanged: bool,
}

struct StdoutFacts {
    truncated: bool,
    lossless: bool,
    text: String,
}

impl ExitFacts {
    fn of(exit: &ExitReceipt) -> Self {
        Self {
            launched: exit.launched,
            returncode: exit.returncode,
            timed_out: exit.timed_out,
            stdout: exit.stdout.as_ref().map(|stdout| StdoutFacts {
                truncated: stdout.truncated,
                lossless: stdout.lossless,
                text: String::from_utf8_lossy(&stdout.bytes).into_owned(),
            }),
            work_dir_side_effect: !exit.work_dir_entries.is_empty(),
            stat_unchanged: exit.stat_unchanged,
        }
    }
}

/// A process-level finding that overrides what the parsed response alone would be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProcessVerdict {
    /// Not one clean, fully evidenced turn: quarantined under this error class.
    Void(&'static str),
    /// Killed at the registered per-call deadline with its evidence intact.
    Deadline,
    /// Matched a compiled pre-inference rejection signature.
    PreInference(String),
}

impl ProcessVerdict {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Void(class) => (*class).to_owned(),
            Self::Deadline => "deadline_exceeded".into(),
            Self::PreInference(attestation) => attestation.clone(),
        }
    }

    pub(super) fn apply(self, wire: WireResponse) -> WireResponse {
        let (completion_id, usage, raw_envelope, elapsed_micros) = match wire {
            WireResponse::Complete {
                completion_id,
                usage,
                raw_envelope,
                elapsed_micros,
                ..
            } => (Some(completion_id), usage, raw_envelope, elapsed_micros),
            WireResponse::Incomplete {
                completion_id,
                usage,
                raw_envelope,
                elapsed_micros,
                ..
            }
            | WireResponse::DeadlineExceeded {
                completion_id,
                usage,
                raw_envelope,
                elapsed_micros,
            } => (completion_id, usage, raw_envelope, elapsed_micros),
            WireResponse::PreInferenceRejected {
                raw_envelope,
                elapsed_micros,
                ..
            } => (None, UsageCounters::default(), raw_envelope, elapsed_micros),
        };
        match self {
            Self::Void(class) => WireResponse::Incomplete {
                completion_id,
                error_class: class.into(),
                usage,
                raw_envelope,
                elapsed_micros,
            },
            Self::Deadline => WireResponse::DeadlineExceeded {
                completion_id,
                usage,
                raw_envelope,
                elapsed_micros,
            },
            Self::PreInference(attestation) => WireResponse::PreInferenceRejected {
                attestation,
                raw_envelope,
                elapsed_micros,
            },
        }
    }
}

fn flag(response: &ModelResponse, key: &str) -> bool {
    response.raw.as_ref().and_then(|raw| raw.get(key)) == Some(&Value::Bool(true))
}

/// The only calls a process boundary may attest as pre-inference: no text, no tool activity
/// and a reported output count of exactly zero. An absent count is not zero.
fn produced_nothing(response: &ModelResponse) -> bool {
    let reported_output = response
        .raw
        .as_ref()
        .and_then(|raw| raw.get("raw_usage"))
        .and_then(|usage| usage.get("output_tokens"))
        .and_then(Value::as_u64);
    response.text.as_deref().is_none_or(str::is_empty)
        && response.tool_calls.is_empty()
        && reported_output == Some(0)
}

/// A signature applies only to a process that exited on its own having produced no text, no
/// tool activity and a reported output count of zero.
fn pre_inference_signature<'a>(
    signatures: &'a [PreInferenceSignature],
    cli: &str,
    cli_version: &str,
    response: &ModelResponse,
    stdout: &str,
) -> Option<&'a str> {
    if !produced_nothing(response) {
        return None;
    }
    let events: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect();
    signatures
        .iter()
        .find(|signature| {
            signature.cli == cli
                && signature.cli_version == cli_version
                && events.iter().any(|event| {
                    event.pointer(signature.pointer).and_then(Value::as_str)
                        == Some(signature.equals)
                })
        })
        .map(|signature| signature.id)
}

pub(super) enum ProcessCall<'a> {
    Reservation(&'a Reservation),
    Probe,
}

pub(super) struct DispatchedCall {
    pub(super) response: ModelResponse,
    /// Journal digests of the dispatch and exit events, in order; empty when nothing spawned.
    pub(super) receipt_sha256: Vec<String>,
    pub(super) verdict: Option<ProcessVerdict>,
}

#[derive(Default)]
struct HookState {
    dispatch_sha256: Option<String>,
    exit_sha256: Option<String>,
    facts: Option<ExitFacts>,
}

pub(super) struct BoundaryTransport {
    pub(super) kind: &'static str,
    provider: Arc<dyn ProcessBoundary>,
    policy: SandboxPolicy,
    selftest_sha256: String,
    helpers: Vec<Value>,
    expected_served_models: Vec<String>,
    signatures: &'static [PreInferenceSignature],
    probe_calls: AtomicU64,
    ranked: bool,
    model: String,
    effort: String,
    /// Under the ranked profile, the quota stop an answered call reported. Once set, this
    /// transport spawns nothing more: every later call is refused before dispatch as that
    /// resumable stop. Only a new invocation, i.e. an operator resume, clears it.
    quota_halt: Mutex<Option<String>>,
}

/// A Cursor model label that names the subscription router rather than a model.
fn cursor_router_label(label: &str) -> bool {
    let label = label.trim().to_ascii_lowercase();
    label == "auto"
        || label.starts_with("auto ")
        || label.starts_with("auto(")
        || label.contains("router")
}

impl BoundaryTransport {
    pub(super) async fn open(
        config: &DevModelConfig,
        pins: &CliPins,
        protected_roots: &[PathBuf],
        call_root: &Path,
    ) -> Result<Self> {
        Self::open_profile(
            config,
            pins,
            protected_roots,
            call_root,
            BoundaryProfile::Audit,
        )
        .await
    }

    /// [`Self::open`] under `profile`. The ranked profile applies to Antigravity, Cursor and
    /// Copilot; Claude and Codex open exactly as under [`Self::open`].
    pub(super) async fn open_profile(
        config: &DevModelConfig,
        pins: &CliPins,
        protected_roots: &[PathBuf],
        call_root: &Path,
        profile: BoundaryProfile,
    ) -> Result<Self> {
        let ranked = pins.identity.kind == "agy_cli"
            || (profile == BoundaryProfile::Ranked
                && RANKED_PROFILE_CLIS.contains(&pins.identity.kind.as_str()));
        let cursor_efforts: &[&str] = if config.model == CURSOR_ROUTER_MODEL {
            &["transport_default"]
        } else {
            &["low", "medium", "high", "xhigh"]
        };
        let (kind, efforts, helpers, reports_served_model): (_, &[&str], _, _) =
            match pins.identity.kind.as_str() {
                "agy_cli" => (
                    "agy_cli",
                    &["none", "low", "medium", "high", "xhigh"],
                    AgyBoundaryAdapter.helper_executables(),
                    AgyBoundaryAdapter.reports_served_model(),
                ),
                "cursor_cli" if ranked => (
                    "cursor_cli",
                    cursor_efforts,
                    CursorRankedAdapter.helper_executables(),
                    CursorRankedAdapter.reports_served_model(),
                ),
                "copilot_cli" if ranked => (
                    "copilot_cli",
                    &["none", "minimal", "low", "medium", "high", "xhigh"],
                    CopilotRankedAdapter.helper_executables(),
                    CopilotRankedAdapter.reports_served_model(),
                ),
                "claude_cli" => (
                    "claude_cli",
                    &["low", "medium", "high", "xhigh"],
                    ClaudeBoundaryAdapter.helper_executables(),
                    ClaudeBoundaryAdapter.reports_served_model(),
                ),
                "codex_cli" => (
                    "codex_cli",
                    &["none", "minimal", "low", "medium", "high", "xhigh"],
                    CodexBoundaryAdapter.helper_executables(),
                    CodexBoundaryAdapter.reports_served_model(),
                ),
                "cursor_cli" => (
                    "cursor_cli",
                    &["high"],
                    CursorBoundaryAdapter.helper_executables(),
                    CursorBoundaryAdapter.reports_served_model(),
                ),
                "copilot_cli" => (
                    "copilot_cli",
                    &["high"],
                    CopilotBoundaryAdapter.helper_executables(),
                    CopilotBoundaryAdapter.reports_served_model(),
                ),
                _ => bail!("unsupported process-boundary CLI"),
            };
        ensure!(
            efforts.contains(&config.effort.as_str()),
            "reasoning effort is not offered by this CLI"
        );
        ensure!(
            ranked || kind != "cursor_cli" || config.model == CURSOR_AUDIT_MODEL,
            "the Cursor audit boundary requires the exact registered Grok model"
        );
        ensure!(
            ranked || kind != "copilot_cli" || config.model == COPILOT_AUDIT_MODEL,
            "the Copilot audit boundary requires the exact registered Gemini model"
        );
        ensure!(
            !ranked || !config.model.contains(['[', ']', ',', '=']),
            "register the plain model id; the boundary passes the effort itself"
        );
        ensure!(
            pins.per_call_timeout_s.is_finite() && pins.per_call_timeout_s >= 1.0,
            "invalid per-call timeout"
        );
        let mut expected_served_models = pins.expected_served_models.clone();
        expected_served_models.sort();
        expected_served_models.dedup();
        if reports_served_model && expected_served_models.is_empty() {
            expected_served_models.push(config.model.clone());
        }
        ensure!(
            ranked
                || kind != "copilot_cli"
                || expected_served_models == [COPILOT_AUDIT_MODEL.to_owned()],
            "Copilot boundary must pin the exact Gemini served-model set"
        );
        ensure!(
            reports_served_model || expected_served_models.is_empty(),
            "this CLI reports no served model to check"
        );
        pins.identity.verify()?;
        let mut executables = vec![pins.identity.path.clone()];
        let mut helper_records = Vec::new();
        for helper in helpers
            .iter()
            .map(Path::new)
            .filter(|helper| helper.is_file())
        {
            helper_records
                .push(serde_json::json!({"path":helper,"sha256":digest(std::fs::read(helper)?)}));
            executables.push(helper.to_path_buf());
        }
        let policy = SandboxPolicy::new(protected_roots, &executables, call_root)?;
        // Target stores and other evaluator scratch state live in the harness's own
        // temporary directory, so it must be one of the places the CLI cannot read.
        policy.ensure_protects(&std::env::temp_dir(), "harness temporary directory")?;
        let selftest_sha256 = digest(selftest(protected_roots, call_root).await?.to_string());
        let mut cli = CliConfig::new(
            &config.model,
            pins.identity.path.to_string_lossy(),
            pins.per_call_timeout_s,
        );
        cli.effort = (config.effort != "transport_default").then(|| config.effort.clone());
        if kind == "copilot_cli" {
            let environment = std::env::vars().collect::<std::collections::BTreeMap<_, _>>();
            ensure!(
                environment
                    .get("COPILOT_GITHUB_TOKEN")
                    .is_some_and(|token| !token.is_empty()),
                "Copilot process boundary requires protected GitHub CLI OAuth input"
            );
            // Snapshot the credential into this config so later host-environment changes
            // cannot make the child route differ from its disclosed process fingerprint.
            cli.environment = Some(environment);
        }
        cli.max_retries = 0;
        cli.call_root = Some(policy.call_root().to_path_buf());
        cli.runner = Arc::new(SandboxedRunner::new(
            policy.clone(),
            Arc::new(SystemProcessRunner),
        ));
        let provider: Arc<dyn ProcessBoundary> = if kind == "agy_cli" {
            Arc::new(AgyBoundaryProvider::new(
                AgyBoundaryAdapter,
                cli,
                pins.identity.clone(),
            )?)
        } else if ranked && kind == "cursor_cli" {
            Arc::new(CursorRankedProvider::new(
                CursorRankedAdapter,
                cli,
                pins.identity.clone(),
            )?)
        } else if ranked && kind == "copilot_cli" {
            Arc::new(CopilotRankedProvider::new(
                CopilotRankedAdapter,
                cli,
                pins.identity.clone(),
            )?)
        } else if kind == "claude_cli" {
            Arc::new(ClaudeBoundaryProvider::new(
                ClaudeBoundaryAdapter,
                cli,
                pins.identity.clone(),
            )?)
        } else if kind == "copilot_cli" {
            Arc::new(CopilotBoundaryProvider::new(
                CopilotBoundaryAdapter,
                cli,
                pins.identity.clone(),
            )?)
        } else if kind == "cursor_cli" {
            Arc::new(CursorBoundaryProvider::new(
                CursorBoundaryAdapter,
                cli,
                pins.identity.clone(),
            )?)
        } else {
            Arc::new(CodexBoundaryProvider::new(
                CodexBoundaryAdapter,
                cli,
                pins.identity.clone(),
            )?)
        };
        Ok(Self {
            kind,
            provider,
            policy,
            selftest_sha256,
            helpers: helper_records,
            expected_served_models,
            signatures: PRE_INFERENCE_SIGNATURES,
            probe_calls: AtomicU64::new(0),
            quota_halt: Mutex::new(None),
            ranked,
            model: config.model.clone(),
            effort: config.effort.clone(),
        })
    }

    pub(super) fn ensure_protects(&self, path: &Path, what: &str) -> Result<()> {
        self.policy.ensure_protects(path, what)
    }

    /// The next unused probe ordinal: above every `process/probe-<n>.*` already retained in
    /// this journal directory and above every ordinal this transport has handed out, so a
    /// second adapter writing to the same directory never reuses a name.
    fn next_probe_ordinal(&self, directory: &Path) -> Result<u64> {
        let mut retained = 0u64;
        match std::fs::read_dir(directory.join("process")) {
            Ok(entries) => {
                for entry in entries {
                    let name = entry?.file_name();
                    let ordinal = name
                        .to_str()
                        .and_then(|name| name.strip_prefix("probe-"))
                        .and_then(|rest| rest.split_once('.'))
                        .and_then(|(ordinal, _)| ordinal.parse::<u64>().ok());
                    retained = retained.max(ordinal.unwrap_or(0));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        self.probe_calls.fetch_max(retained, Ordering::SeqCst);
        Ok(self.probe_calls.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// The sandbox applied to each spawn and the self-test that showed it holds. Per run, not
    /// per transport: the roots differ between runs, so it stays out of the fingerprint.
    fn sandbox_record(&self) -> Value {
        let mut record = self.policy.record();
        record["selftest_sha256"] = self.selftest_sha256.as_str().into();
        record
    }

    pub(super) fn boundary_sha256(&self) -> String {
        digest(
            serde_json::json!({
                "identity_sha256":self.provider.identity().identity_sha256(),
                "setup_sha256":self.provider.setup_sha256(),
                "sandbox_profile_sha256":SandboxPolicy::profile_sha256()
            })
            .to_string(),
        )
    }

    pub(super) fn effective_request(
        &self,
        config: &DevModelConfig,
        request: &ModelRequest,
    ) -> Value {
        serde_json::json!({
            "cli":self.kind,"model":config.model,"effort":config.effort,
            "system":request.system,"messages":request.messages
        })
    }

    pub(super) fn fingerprint(&self, config: &DevModelConfig) -> Value {
        let identity = self.provider.identity();
        let description = self.provider.description();
        let version = identity.version.as_str();
        let signatures: Vec<&str> = self
            .signatures
            .iter()
            .filter(|signature| signature.cli == self.kind && signature.cli_version == version)
            .map(|signature| signature.id)
            .collect();
        let mut fingerprint = serde_json::json!({
            "status":"process_boundary_unadmitted","provider":"native_cli","cli":self.kind,
            "model":config.model,"effort":config.effort,
            "transport_class":"process_boundary",
            "transport_mode":"headless_cli_one_process_per_generation",
            "cli_version":version,
            "executable_sha256":identity.executable_sha256,
            "manifest_sha256":identity.manifest_sha256,
            "helper_executables":self.helpers,
            "setup_sha256":self.provider.setup_sha256(),
            "sandbox_profile_sha256":SandboxPolicy::profile_sha256(),
            "boundary_sha256":self.boundary_sha256(),
            "instruction_placement":description["instruction_placement"],
            "requested_output_tokens":Value::Null,"output_parameter":Value::Null,
            "output_cap":description["output_cap"],
            "output_allowance_enforced":false,"vendor_maximum_verified":false,
            "client_retry_pins":description["client_retry_pins"],
            "per_call_timeout_s":description["per_call_timeout_s"],
            "timeout_outcome":"terminal_non_clean",
            "served_model_check":if self.expected_served_models.is_empty() {"unreported"} else {"exact_set"},
            "expected_served_models":self.expected_served_models,
            "tool_list_check":if description["reports_tool_list"] == true {"cli_reported_empty"} else {"unreported"},
            "pre_inference_signatures":signatures,
            "provider_fault_signatures":PROVIDER_FAULT_SIGNATURES.iter()
                .filter(|signature| signature.cli == self.kind)
                .map(|signature| signature.error_class).collect::<Vec<_>>(),
            "provider_fault_retries":2,
            "max_adapter_retries":0,"maximum_attempts_per_reservation":1,
            "requested_service_tier":Value::Null,"wire_service_tier":Value::Null,
            "service_tier_delivery_verified":false,
            "raw_process_output_recorded_before_parse":true,
            "upstream_request_observed":false,"usage_source":"cli_reported_unsigned",
            "receipt_kind":"process_dispatch_and_exit_receipts_plus_normalized_outcome",
            "ranked_admission":false,
            "protocol_id":PROTOCOL_ID,"compaction_id":COMPACTION_ID
        });
        if self.ranked {
            self.ranked_fingerprint(&mut fingerprint, &description);
            return fingerprint;
        }
        if self.kind == "cursor_cli" {
            // This audit methodology counts evidenced invocations, not unknown upstream
            // completions. It cannot be promoted to ranked candidate admission.
            for (key, value) in [
                ("audit_only", json!(true)),
                ("ranked_candidate_eligible", json!(false)),
                ("meter_unit", json!("sandboxed_cli_invocation")),
                ("upstream_turn_count", Value::Null),
                ("upstream_completion_count", Value::Null),
                ("upstream_output_cap", Value::Null),
                ("requested_model_routing", json!("cursor_trusted")),
                ("served_model_identity_verified", json!(false)),
                ("executable_role", json!("javascript_runtime")),
                ("vendor_executable_identity_verified", json!(false)),
                ("native_tools_disabled", json!(false)),
                (
                    "native_tool_handling",
                    json!("quarantine_reported_activity"),
                ),
                ("provider_fault_retries", json!(0)),
                (
                    "transport_mode",
                    json!("headless_cli_one_invocation_per_audit_generation"),
                ),
            ] {
                fingerprint[key] = value;
            }
            fingerprint["launch_artifacts"] = description["launch_artifacts"].clone();
        }
        if self.kind == "copilot_cli" {
            for (key, value) in [
                ("audit_only", json!(true)),
                ("ranked_candidate_eligible", json!(false)),
                ("meter_unit", json!("sandboxed_cli_invocation")),
                ("upstream_turn_count", Value::Null),
                ("upstream_completion_count", Value::Null),
                ("upstream_output_cap", Value::Null),
                ("requested_model_routing", json!("copilot_subscription")),
                ("served_model_identity_verified", json!(true)),
                ("native_tools_disabled", json!(true)),
                ("native_tool_handling", json!("void_reported_activity")),
                ("authentication_source", json!("github_cli_oauth")),
                (
                    "authentication_credential_present",
                    description["authentication_credential_present"].clone(),
                ),
                ("provider_fault_retries", json!(0)),
                (
                    "transport_mode",
                    json!("headless_cli_one_invocation_per_audit_generation"),
                ),
            ] {
                fingerprint[key] = value;
            }
        }
        fingerprint
    }

    /// The labels a ranked-profile boundary carries: what identifies its model, how tools,
    /// usage, quota and the CLI's own prompt wrapper are handled, and where its login lives.
    fn ranked_fingerprint(&self, fingerprint: &mut Value, description: &Value) {
        let router = self.kind == "cursor_cli" && self.model == CURSOR_ROUTER_MODEL;
        let (model_identity, effort_delivery, tools_disabled, usage, wrapper, custody) =
            match self.kind {
                "agy_cli" => (
                    "served_model_exact_set",
                    "cli_flag",
                    true,
                    "cli_result_usage",
                    "private_agent_definition_without_default_components",
                    "operator_keychain_login",
                ),
                "cursor_cli" => (
                    if router {
                        "router_unverified"
                    } else {
                        "requested_label_unverified"
                    },
                    if router {
                        "router_chosen"
                    } else {
                        "model_parameter"
                    },
                    false,
                    "cli_result_usage_when_reported",
                    "cursor_agent_system_prompt_and_tools",
                    "operator_cli_login",
                ),
                _ => (
                    "served_model_exact_set",
                    "cli_flag",
                    true,
                    "cli_usage_file",
                    "copilot_agent_system_prompt_without_tools",
                    "github_cli_oauth_env",
                ),
            };
        for (key, value) in [
            ("boundary_profile", json!(RANKED_PROFILE_ID)),
            ("model_identity", json!(model_identity)),
            (
                "served_model_identity_verified",
                json!(!self.expected_served_models.is_empty()),
            ),
            ("effort_delivery", json!(effort_delivery)),
            ("native_tools_disabled", json!(tools_disabled)),
            ("native_tool_handling", json!("void_reported_activity")),
            ("usage_reporting", json!(usage)),
            ("usage_unreported_handling", json!("null_counts_unpriced")),
            ("vendor_prompt_wrapper", json!(wrapper)),
            ("auth_custody", json!(custody)),
            ("quota_handling", json!(QUOTA_HANDLING)),
            ("quota_stop_prefix", json!(QUOTA_STOP_PREFIX)),
        ] {
            fingerprint[key] = value;
        }
        match self.kind {
            "cursor_cli" => {
                fingerprint["executable_role"] = json!("javascript_runtime");
                fingerprint["vendor_executable_identity_verified"] = json!(false);
                fingerprint["launch_artifacts"] = description["launch_artifacts"].clone();
            }
            "copilot_cli" => {
                fingerprint["overage_guard"] =
                    json!("halt_dispatch_on_cli_signal_account_setting_operator_attested");
                fingerprint["authentication_credential_present"] =
                    description["authentication_credential_present"].clone();
            }
            _ => {
                fingerprint["retained_sidecar"] = json!("model_resolution_lines_only");
            }
        }
    }

    /// One spawn. The dispatch receipt is journaled before the process exists; the exit
    /// receipt and the exact output bytes are stored before anything is parsed.
    pub(super) async fn dispatch(
        &self,
        request: &ModelRequest,
        call: ProcessCall<'_>,
        request_sha256: &str,
        journal: &ResponseJournal,
    ) -> Result<DispatchedCall> {
        let halted = self
            .quota_halt
            .lock()
            .map_err(|_| anyhow::anyhow!("quota halt lock poisoned"))?
            .clone();
        if let Some(stop) = halted {
            // Nothing is prepared or spawned: the shared classifier's never-spawned form,
            // journaled under the quota stop that halted dispatch.
            let mut refused = ModelResponse::with_error(
                "dispatch halted by an earlier quota or overage signal; resume the run",
            );
            refused.raw = json!({"proven_unanswered":true,"quota_halt":stop})
                .as_object()
                .cloned();
            return Ok(DispatchedCall {
                response: refused,
                receipt_sha256: Vec::new(),
                verdict: Some(ProcessVerdict::PreInference(stop)),
            });
        }
        let probe = matches!(call, ProcessCall::Probe);
        let (reservation_id, stem) = match call {
            // `<slot digest>:<ordinal>` becomes `<slot digest>-<ordinal>-<attempt>`, so slots
            // that share a journal directory never share a retained file name.
            ProcessCall::Reservation(reservation) => (
                reservation.id.clone(),
                format!(
                    "process/{}-{}",
                    retained_stem(&reservation.id)?,
                    reservation.attempt
                ),
            ),
            ProcessCall::Probe => {
                let ordinal = self.next_probe_ordinal(journal.directory())?;
                (
                    format!("probe:{ordinal}"),
                    format!("process/probe-{ordinal}"),
                )
            }
        };
        let state = Mutex::new(HookState::default());
        let hook = |event: ProcessEvent<'_>| -> Result<()> {
            let mut state = state
                .lock()
                .map_err(|_| anyhow::anyhow!("process hook lock poisoned"))?;
            match event {
                ProcessEvent::Dispatch(dispatch) => {
                    state.dispatch_sha256 = Some(journal.append(&serde_json::json!({
                        "event":"process_dispatch_reserved","schema":PROCESS_BOUNDARY_SCHEMA,
                        "reservation_id":reservation_id,"request_sha256":request_sha256,
                        "dispatch":dispatch,"sandbox":self.sandbox_record(),"maximum_attempts":1
                    }))?);
                }
                ProcessEvent::Exit(exit) => {
                    ensure!(exit.sidecars.len() <= 1, "unexpected CLI output files");
                    let mut retained = Vec::new();
                    if let Some(stdout) = &exit.stdout {
                        retained.push(format!("{stem}.stdout"));
                        journal.retain(&retained[0], &stdout.bytes)?;
                    }
                    if let Some(sidecar) = exit.sidecars.first().filter(|sidecar| !sidecar.rejected)
                    {
                        let name = format!("{stem}.sidecar");
                        journal.retain(&name, &sidecar.bytes)?;
                        retained.push(name);
                    }
                    // A probe's stderr is kept too, so its canary search covers everything
                    // the process wrote. The probe directory is protected like the ledger.
                    if let Some(stderr) = exit.stderr.as_ref().filter(|_| probe) {
                        let name = format!("{stem}.stderr");
                        journal.retain(&name, &stderr.bytes)?;
                        retained.push(name);
                    }
                    state.exit_sha256 = Some(journal.append(&serde_json::json!({
                        "event":"process_exit_receipt","schema":PROCESS_BOUNDARY_SCHEMA,
                        "reservation_id":reservation_id,
                        "dispatch_event_sha256":state.dispatch_sha256,
                        "exit":exit.record(),"retained":retained
                    }))?);
                    state.facts = Some(ExitFacts::of(exit));
                }
            }
            Ok(())
        };
        let response = self
            .provider
            .complete_with_process_hook(request, &hook)
            .await?;
        let state = state
            .into_inner()
            .map_err(|_| anyhow::anyhow!("process hook lock poisoned"))?;
        let verdict = self.verdict(&response, state.facts.as_ref());
        if self.ranked
            && let Some(code) = raw_str(&response, "cli_quota_signal")
        {
            // A quota, limit or overage signal stops dispatch for the rest of this
            // invocation, whether or not this call was answered and counted.
            *self
                .quota_halt
                .lock()
                .map_err(|_| anyhow::anyhow!("quota halt lock poisoned"))? =
                Some(quota_stop(self.kind, code));
        }
        Ok(DispatchedCall {
            response,
            receipt_sha256: [state.dispatch_sha256, state.exit_sha256]
                .into_iter()
                .flatten()
                .collect(),
            verdict,
        })
    }

    fn rules(&self) -> VerdictRules<'_> {
        VerdictRules {
            kind: self.kind,
            cli_version: &self.provider.identity().version,
            reports_tool_list: self.provider.description()["reports_tool_list"] == true,
            expected_served_models: self
                .expected_served_models
                .iter()
                .map(String::as_str)
                .collect(),
            signatures: self.signatures,
            ranked: self.ranked,
            model: &self.model,
            effort: &self.effort,
        }
    }

    fn verdict(
        &self,
        response: &ModelResponse,
        exit: Option<&ExitFacts>,
    ) -> Option<ProcessVerdict> {
        process_verdict(&self.rules(), response, exit)
    }
}

/// The pinned facts one call is judged against. Live they come from the transport; offline
/// they are read back from the fingerprint the call was dispatched under.
struct VerdictRules<'a> {
    kind: &'a str,
    cli_version: &'a str,
    reports_tool_list: bool,
    /// Sorted; empty for a CLI that reports no served model.
    expected_served_models: Vec<&'a str>,
    signatures: &'a [PreInferenceSignature],
    /// The ranked profile of the Antigravity, Cursor and Copilot CLIs.
    ranked: bool,
    model: &'a str,
    effort: &'a str,
}

impl<'a> VerdictRules<'a> {
    fn from_fingerprint(fingerprint: &'a Value) -> Result<Self> {
        ensure!(
            fingerprint["transport_class"] == "process_boundary",
            "call was not dispatched under a process-boundary fingerprint"
        );
        let mut expected_served_models = fingerprint["expected_served_models"]
            .as_array()
            .context("fingerprint names no served-model set")?
            .iter()
            .map(|model| model.as_str().context("invalid served model"))
            .collect::<Result<Vec<_>>>()?;
        expected_served_models.sort_unstable();
        let ranked = fingerprint.get("boundary_profile").is_some();
        if ranked {
            let cli = fingerprint["cli"].as_str().unwrap_or_default();
            let router = cli == "cursor_cli" && fingerprint["model"] == CURSOR_ROUTER_MODEL;
            ensure!(
                fingerprint["boundary_profile"] == RANKED_PROFILE_ID
                    && RANKED_PROFILE_CLIS.contains(&cli)
                    && fingerprint["model"].as_str().is_some_and(|m| !m.is_empty())
                    && fingerprint["effort"]
                        .as_str()
                        .is_some_and(|e| !e.is_empty())
                    && fingerprint["quota_handling"] == QUOTA_HANDLING
                    && fingerprint["native_tool_handling"] == "void_reported_activity"
                    && if cli == "cursor_cli" {
                        fingerprint["served_model_check"] == "unreported"
                            && expected_served_models.is_empty()
                            && fingerprint["model_identity"]
                                == if router {
                                    "router_unverified"
                                } else {
                                    "requested_label_unverified"
                                }
                    } else {
                        fingerprint["served_model_check"] == "exact_set"
                            && !expected_served_models.is_empty()
                            && fingerprint["model_identity"] == "served_model_exact_set"
                    },
                "ranked process evidence does not disclose its boundary labels"
            );
        } else if fingerprint["cli"] == "agy_cli" {
            bail!("Antigravity process evidence names no ranked boundary profile");
        }
        if !ranked && fingerprint["cli"] == "cursor_cli" {
            ensure!(
                fingerprint["model"] == CURSOR_AUDIT_MODEL
                    && fingerprint["effort"] == "high"
                    && fingerprint["audit_only"] == true
                    && fingerprint["ranked_candidate_eligible"] == false
                    && fingerprint["meter_unit"] == "sandboxed_cli_invocation"
                    && fingerprint.get("upstream_turn_count") == Some(&Value::Null)
                    && fingerprint.get("upstream_completion_count") == Some(&Value::Null)
                    && fingerprint.get("upstream_output_cap") == Some(&Value::Null)
                    && fingerprint["requested_model_routing"] == "cursor_trusted"
                    && fingerprint["served_model_identity_verified"] == false
                    && fingerprint["served_model_check"] == "unreported"
                    && expected_served_models.is_empty(),
                "Cursor process evidence does not disclose its audit-only accounting"
            );
        }
        if !ranked && fingerprint["cli"] == "copilot_cli" {
            ensure!(
                fingerprint["model"] == COPILOT_AUDIT_MODEL
                    && fingerprint["effort"] == "high"
                    && fingerprint["audit_only"] == true
                    && fingerprint["ranked_candidate_eligible"] == false
                    && fingerprint["meter_unit"] == "sandboxed_cli_invocation"
                    && fingerprint.get("upstream_turn_count") == Some(&Value::Null)
                    && fingerprint.get("upstream_completion_count") == Some(&Value::Null)
                    && fingerprint.get("upstream_output_cap") == Some(&Value::Null)
                    && fingerprint["requested_model_routing"] == "copilot_subscription"
                    && fingerprint["served_model_identity_verified"] == true
                    && fingerprint["served_model_check"] == "exact_set"
                    && expected_served_models == [COPILOT_AUDIT_MODEL]
                    && fingerprint["native_tools_disabled"] == true
                    && fingerprint["native_tool_handling"] == "void_reported_activity"
                    && fingerprint["authentication_source"] == "github_cli_oauth"
                    && fingerprint["authentication_credential_present"] == true,
                "Copilot process evidence does not disclose its registered audit route"
            );
        }
        Ok(Self {
            kind: fingerprint["cli"]
                .as_str()
                .context("fingerprint names no CLI")?,
            cli_version: fingerprint["cli_version"]
                .as_str()
                .context("fingerprint names no CLI version")?,
            reports_tool_list: match fingerprint["tool_list_check"].as_str() {
                Some("cli_reported_empty") => true,
                Some("unreported") => false,
                _ => bail!("fingerprint names no tool-list check"),
            },
            expected_served_models,
            signatures: PRE_INFERENCE_SIGNATURES,
            ranked,
            // Read only by ranked-profile rules, whose fingerprints always name both.
            model: fingerprint["model"].as_str().unwrap_or_default(),
            effort: fingerprint["effort"].as_str().unwrap_or_default(),
        })
    }
}

fn quota_stop(kind: &str, code: &str) -> String {
    format!("{QUOTA_STOP_PREFIX}{kind}:{code}")
}

fn raw_str<'r>(response: &'r ModelResponse, key: &str) -> Option<&'r str> {
    response
        .raw
        .as_ref()
        .and_then(|raw| raw.get(key))
        .and_then(Value::as_str)
}

/// Integrity findings first, so that nothing unproven is ever counted; then the deadline;
/// then the exit status; then what an otherwise complete turn must still show.
fn process_verdict(
    rules: &VerdictRules<'_>,
    response: &ModelResponse,
    exit: Option<&ExitFacts>,
) -> Option<ProcessVerdict> {
    use ProcessVerdict::{Deadline, PreInference, Void};
    if flag(response, "proven_unanswered") {
        // No child process existed: the shared classifier attests the rejection. A
        // receipt that says one did contradicts the claim.
        return exit
            .is_some_and(|exit| exit.launched)
            .then_some(Void("process_evidence_inconsistent"));
    }
    if flag(response, "executable_changed") {
        return Some(Void("executable_changed"));
    }
    let Some(exit) = exit else {
        return Some(Void("process_evidence_missing"));
    };
    let Some(stdout) = &exit.stdout else {
        return Some(Void("process_evidence_missing"));
    };
    if !exit.stat_unchanged {
        return Some(Void("executable_changed"));
    }
    if stdout.truncated {
        return Some(Void("stdout_truncated"));
    }
    if !stdout.lossless {
        return Some(Void("stdout_not_lossless"));
    }
    if exit.work_dir_side_effect {
        return Some(Void("work_dir_side_effect"));
    }
    if !response.tool_calls.is_empty() || flag(response, "native_tool_activity") {
        return Some(Void("native_tool_activity"));
    }
    if rules.ranked
        && produced_nothing(response)
        && let Some(code) = raw_str(response, "cli_quota_signal")
    {
        // Quota, usage-limit, rate-limit or paid-overage status from the CLI itself, on a
        // call that produced nothing under the same test a compiled signature must pass: an
        // infrastructure stop. The slot parks and the run pauses; nothing is counted. A call
        // that produced anything is judged below as if no signal were present; the transport
        // then refuses every later dispatch until the operator resumes.
        return Some(PreInference(quota_stop(rules.kind, code)));
    }
    if flag(response, "cli_client_retry") {
        return Some(Void("cli_client_retry"));
    }
    if rules.kind == "agy_cli" && flag(response, "cli_stream_invalid") {
        return Some(Void("invalid_stream"));
    }
    if rules.ranked
        && rules.kind == "cursor_cli"
        && rules.model != CURSOR_ROUTER_MODEL
        && raw_str(response, "cli_model_label").is_some_and(cursor_router_label)
    {
        // A named registration the router answered is not that model.
        return Some(Void("cursor_router_served"));
    }
    if rules.kind == "cursor_cli" && flag(response, "cli_stream_invalid") {
        return Some(Void("invalid_stream"));
    }
    if rules.kind == "copilot_cli" && flag(response, "cli_stream_invalid") {
        return Some(Void("invalid_stream"));
    }
    if rules.kind == "copilot_cli" {
        let raw = response.raw.as_ref();
        if raw
            .and_then(|raw| raw.get("copilot_provider_id"))
            .and_then(Value::as_str)
            != Some("copilot")
            || raw
                .and_then(|raw| raw.get("copilot_non_byok"))
                .and_then(Value::as_bool)
                != Some(true)
        {
            return Some(Void("copilot_route_unverified"));
        }
        if raw
            .and_then(|raw| raw.get("copilot_requested_effort"))
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Some(Void("reasoning_effort_mismatch"));
        }
        if raw
            .and_then(|raw| raw.get("copilot_call_lifecycle_verified"))
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Some(Void("copilot_call_unlinked"));
        }
        if raw
            .and_then(|raw| raw.get("copilot_tools_disabled"))
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Some(Void("native_tool_activity"));
        }
        if rules.ranked && raw_str(response, "copilot_session_effort") != Some(rules.effort) {
            return Some(Void("reasoning_effort_mismatch"));
        }
        if rules.ranked && raw_str(response, "copilot_selected_model") != Some(rules.model) {
            return Some(Void("served_model_mismatch"));
        }
    }
    if flag(response, "cli_output_cap_lowered") {
        return Some(Void("cli_output_cap_lowered"));
    }
    if exit.timed_out {
        return Some(Deadline);
    }
    if let Some(id) = pre_inference_signature(
        rules.signatures,
        rules.kind,
        rules.cli_version,
        response,
        &stdout.text,
    ) {
        return Some(PreInference(format!("process_boundary_signature:{id}")));
    }
    if exit.returncode != 0 {
        // Whatever stdout holds, a process that failed or was killed is not a clean turn:
        // a result, a refusal or a final message before a nonzero exit is never counted. A
        // compiled provider stream fault is void too, under a class the meter may retry.
        return Some(Void(
            provider_fault_class(rules.kind, response, &stdout.text)
                .unwrap_or("process_exit_nonzero"),
        ));
    }
    if response.error.is_some() {
        // A spawned call without a complete result: the shared classifier quarantines it.
        return None;
    }
    let raw = response.raw.as_ref();
    if rules.reports_tool_list && !flag(response, "cli_tool_list_verified") {
        return Some(Void("cli_tool_list_unverified"));
    }
    if (rules.kind != "cursor_cli" || rules.ranked)
        && raw
            .and_then(|raw| raw.get("cli_turns"))
            .and_then(Value::as_u64)
            != Some(1)
    {
        return Some(Void("cli_turn_count_not_one"));
    }
    if !rules.expected_served_models.is_empty() {
        let Some(mut served) = raw
            .and_then(|raw| raw.get("served_models"))
            .and_then(Value::as_array)
            .map(|models| models.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        else {
            return Some(Void("served_model_unreported"));
        };
        served.sort_unstable();
        if served != rules.expected_served_models {
            let registered = rules
                .expected_served_models
                .iter()
                .all(|model| served.contains(model));
            return Some(Void(if registered {
                "cli_auxiliary_model"
            } else {
                "served_model_mismatch"
            }));
        }
    }
    None
}

/// A reservation id as a file-name stem. Anything but the meter's `<hex>:<ordinal>` form is
/// refused before the spawn, so a retained name can neither escape the directory nor repeat.
fn retained_stem(reservation_id: &str) -> Result<String> {
    ensure!(
        reservation_id.len() <= 96
            && reservation_id
                .split_once(':')
                .is_some_and(|(slot, ordinal)| {
                    !slot.is_empty()
                        && slot.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && !ordinal.is_empty()
                        && ordinal.bytes().all(|byte| byte.is_ascii_digit())
                }),
        "reservation id cannot name retained process evidence"
    );
    Ok(reservation_id.replace(':', "-"))
}

/// Verdicts that rest on what is digested but not retained (stderr), so the retained bytes
/// alone cannot reproduce them. A journaled one is accepted as the stricter finding.
const LIVE_ONLY_VERDICTS: &[&str] = &["cli_output_cap_lowered"];

/// What the retained bytes of one journaled call re-establish, recomputed offline.
#[derive(Debug, Clone)]
pub struct ProcessCallEvidence {
    /// `raw_response` for a metered generation, `probe_completed` for a probe call.
    pub event: &'static str,
    /// The digest the dispatch receipt was reserved against: the reservation's request
    /// digest, or the digest of a probe's journaled payload.
    pub request_sha256: String,
    /// Journal digests of the dispatch and exit receipts; empty when the call was refused
    /// before any process was prepared.
    pub receipt_sha256: Vec<String>,
    pub launched: bool,
    pub returncode: Option<i32>,
    pub timed_out: bool,
    /// The dispatch digests journaled before the spawn (`dispatch` of the dispatch receipt),
    /// including any `work_files` planted in the working directory; null when none exists.
    pub dispatch: Value,
    /// Names, relative to the ledger's directory, of the retained stdout and sidecar files,
    /// and of a probe call's stderr. Each was checked against its recorded digest.
    pub retained: Vec<String>,
    /// A probe call's retained stderr is only a prefix of what the process wrote.
    pub stderr_truncated: bool,
    /// Names the process left or changed in its working directory.
    pub work_dir_entries: Vec<String>,
    /// The process verdict recomputed from the retained bytes, or the journaled one where it
    /// rests on unretained evidence. `None` is no process-level finding.
    pub verdict: Option<String>,
    /// The retained stdout and sidecar parsed again; `None` when no process was launched.
    pub response: Option<ModelResponse>,
}

fn exit_facts(exit: &Value, stdout: Option<&[u8]>) -> ExitFacts {
    ExitFacts {
        launched: exit["launched"] == true,
        returncode: exit["returncode"]
            .as_i64()
            .and_then(|code| i32::try_from(code).ok())
            .unwrap_or(-1),
        timed_out: exit["timed_out"] != false,
        stdout: stdout
            .filter(|_| exit["stdout"].is_object())
            .map(|bytes| StdoutFacts {
                truncated: exit["stdout"]["truncated"] != false,
                lossless: exit["stdout"]["lossless"] == true,
                text: String::from_utf8_lossy(bytes).into_owned(),
            }),
        work_dir_side_effect: exit["work_dir_entries"]
            .as_array()
            .is_none_or(|entries| !entries.is_empty()),
        stat_unchanged: exit["stat_unchanged"] == true,
    }
}

/// Recompute every journaled response of a process-boundary ledger from the bytes retained
/// beside it. Each `raw_response` and `probe_completed` row must cite the dispatch and exit
/// receipts journaled before it, in order, after its own reservation; the dispatch receipt
/// must carry that reservation's request digest and the fingerprinted setup, identity and
/// sandbox profile; every retained file must match its recorded digest; re-parsing the
/// retained stdout and sidecar must give the journaled visible text; and the journaled
/// outcome must be no more lenient than the verdict the retained bytes give. A response that
/// cites no receipts is accepted only as a call refused before any process existed, and a
/// receipt no response cites is an error. Probe rows carry no fingerprint of their own and
/// are judged against `probe_fingerprint`.
pub fn recheck_process_evidence(
    directory: &Path,
    ledger: &[Value],
    probe_fingerprint: Option<&Value>,
) -> Result<Vec<ProcessCallEvidence>> {
    let sha256s = ledger
        .iter()
        .map(|row| Ok(digest(serde_json::to_vec(row)?)))
        .collect::<Result<Vec<_>>>()?;
    let mut used = std::collections::BTreeSet::new();
    let mut calls = Vec::new();
    for (index, row) in ledger.iter().enumerate() {
        let (event, reserved, request_sha256, fingerprint, receipts, journaled) =
            match row["event"].as_str() {
                Some("raw_response") => {
                    let reservation = &row["reservation"];
                    let reserved = ledger[..index]
                        .iter()
                        .rposition(|earlier| {
                            matches!(
                                earlier["event"].as_str(),
                                Some("reservation" | "retry_reservation")
                            ) && earlier["reservation"] == *reservation
                        })
                        .context("response has no earlier reservation")?;
                    let fingerprint = ledger[..index]
                        .iter()
                        .rev()
                        .find(|earlier| {
                            earlier["event"] == "dev_effective_request"
                                && earlier["reservation_id"] == reservation["id"]
                        })
                        .map(|request| &request["fingerprint"])
                        .context("response has no journaled fingerprint")?;
                    (
                        "raw_response",
                        reserved,
                        reservation["request_sha256"]
                            .as_str()
                            .context("reservation has no request digest")?
                            .to_owned(),
                        fingerprint,
                        &row["response"]["raw_envelope"]["process_receipt_sha256"],
                        &row["response"]["raw_envelope"]["response"],
                    )
                }
                Some("probe_completed") => {
                    let record = &row["record"];
                    let payload_sha256 = digest(serde_json::to_vec(&record["payload"])?);
                    let reserved = ledger[..index]
                        .iter()
                        .rposition(|earlier| {
                            earlier["event"] == "probe_dispatch_reserved"
                                && earlier["payload_sha256"] == payload_sha256.as_str()
                                && earlier["payload"] == record["payload"]
                        })
                        .context("probe response has no earlier reservation")?;
                    (
                        "probe_completed",
                        reserved,
                        payload_sha256,
                        probe_fingerprint
                            .context("a probe ledger is checked against its planned fingerprint")?,
                        &record["process_receipt_sha256"],
                        &record["response"],
                    )
                }
                _ => continue,
            };
        ensure!(
            used.insert(reserved),
            "two responses answer one reservation"
        );
        let rules = VerdictRules::from_fingerprint(fingerprint)?;
        let receipts = receipts
            .as_array()
            .context("response cites no process receipts")?
            .iter()
            .map(|receipt| receipt.as_str().context("invalid process receipt digest"))
            .collect::<Result<Vec<_>>>()?;
        let framing = row["response"]["framing"].as_str();
        let unanswered = journaled["raw"]["proven_unanswered"] == true;
        if receipts.is_empty() {
            // Nothing was dispatched: only a call refused before any process was prepared.
            ensure!(
                (unanswered || journaled["raw"]["executable_changed"] == true)
                    && !matches!(framing, Some("complete" | "deadline_exceeded")),
                "response without process receipts is not a refused dispatch"
            );
            calls.push(ProcessCallEvidence {
                event,
                request_sha256,
                receipt_sha256: Vec::new(),
                launched: false,
                returncode: None,
                timed_out: false,
                dispatch: Value::Null,
                retained: Vec::new(),
                stderr_truncated: false,
                work_dir_entries: Vec::new(),
                verdict: None,
                response: None,
            });
            continue;
        }
        ensure!(
            receipts.len() == 2,
            "response must cite one dispatch and one exit receipt"
        );
        let cited =
            |sha256: &str, after: usize| (after + 1..index).find(|at| sha256s[*at] == sha256);
        let dispatch_at = cited(receipts[0], reserved)
            .context("cited dispatch receipt is not journaled after its reservation")?;
        let exit_at = cited(receipts[1], dispatch_at)
            .context("cited exit receipt is not journaled after its dispatch receipt")?;
        ensure!(
            used.insert(dispatch_at) && used.insert(exit_at),
            "process receipt cited by two responses"
        );
        let (dispatch, exit_row) = (&ledger[dispatch_at], &ledger[exit_at]);
        ensure!(
            dispatch["event"] == "process_dispatch_reserved"
                && exit_row["event"] == "process_exit_receipt"
                && dispatch["schema"] == PROCESS_BOUNDARY_SCHEMA
                && exit_row["schema"] == PROCESS_BOUNDARY_SCHEMA,
            "unsupported process receipt"
        );
        ensure!(
            exit_row["dispatch_event_sha256"] == receipts[0]
                && exit_row["reservation_id"] == dispatch["reservation_id"]
                && dispatch["maximum_attempts"] == 1,
            "exit receipt is not bound to its dispatch receipt"
        );
        ensure!(
            dispatch["request_sha256"] == request_sha256.as_str()
                && (event == "probe_completed"
                    || dispatch["reservation_id"] == row["reservation"]["id"]),
            "dispatch receipt is not bound to the reservation"
        );
        let identity_sha256 = digest(
            serde_json::json!({
                "kind":fingerprint["cli"],"version":fingerprint["cli_version"],
                "executable_sha256":fingerprint["executable_sha256"],
                "manifest_sha256":fingerprint["manifest_sha256"]
            })
            .to_string(),
        );
        ensure!(
            dispatch["dispatch"]["setup_sha256"] == fingerprint["setup_sha256"]
                && dispatch["dispatch"]["identity_sha256"] == identity_sha256.as_str()
                && dispatch["sandbox"]["profile_sha256"] == fingerprint["sandbox_profile_sha256"],
            "dispatch receipt differs from the fingerprinted boundary"
        );
        let exit = &exit_row["exit"];
        let mut stdout = None;
        let mut stderr_retained = false;
        let mut sidecars = Vec::new();
        for name in exit_row["retained"]
            .as_array()
            .context("missing retained list")?
        {
            let name = name.as_str().context("invalid retained name")?;
            let bytes = read_retained_evidence(directory, name)
                .context("retained process evidence is missing")?;
            if name.ends_with(".stdout") {
                ensure!(
                    stdout.is_none()
                        && exit["stdout"]["retained_bytes"] == bytes.len()
                        && (exit["stdout"]["truncated"] == true
                            || exit["stdout"]["sha256"] == digest(&bytes)),
                    "retained stdout differs from its receipt"
                );
                stdout = Some(bytes);
            } else if name.ends_with(".stderr") {
                ensure!(
                    event == "probe_completed"
                        && !stderr_retained
                        && exit["stderr"]["retained_bytes"] == bytes.len()
                        && (exit["stderr"]["truncated"] == true
                            || exit["stderr"]["sha256"] == digest(&bytes)),
                    "retained stderr differs from its receipt"
                );
                stderr_retained = true;
            } else {
                let recorded = &exit["sidecars"][0];
                ensure!(
                    sidecars.is_empty() && recorded["sha256"] == digest(&bytes),
                    "retained sidecar differs from its receipt"
                );
                sidecars.push((
                    recorded["name"]
                        .as_str()
                        .context("unnamed sidecar")?
                        .to_owned(),
                    bytes,
                ));
            }
        }
        let work_dir_entries = exit["work_dir_entries"]
            .as_array()
            .context("exit receipt lists no working-directory entries")?
            .iter()
            .map(|entry| Ok(entry.as_str().context("invalid entry name")?.to_owned()))
            .collect::<Result<Vec<_>>>()?;
        let mut call = ProcessCallEvidence {
            event,
            request_sha256,
            receipt_sha256: receipts
                .iter()
                .map(|receipt| (*receipt).to_owned())
                .collect(),
            launched: exit["launched"] == true,
            returncode: None,
            timed_out: exit["timed_out"] != false,
            dispatch: dispatch["dispatch"].clone(),
            retained: exit_row["retained"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect(),
            stderr_truncated: stderr_retained && exit["stderr"]["truncated"] != false,
            work_dir_entries,
            verdict: None,
            response: None,
        };
        ensure!(
            event != "probe_completed" || stderr_retained == exit["stderr"].is_object(),
            "a probe call's stderr is not retained"
        );
        if !call.launched {
            ensure!(
                unanswered && stdout.is_none() && sidecars.is_empty(),
                "a process that never started left output or an answered response"
            );
            calls.push(call);
            continue;
        }
        ensure!(
            !unanswered,
            "a launched process is journaled as never spawned"
        );
        let returncode = exit["returncode"]
            .as_i64()
            .and_then(|code| i32::try_from(code).ok())
            .context("invalid exit status")?;
        call.returncode = Some(returncode);
        let Some(stdout) = stdout else {
            // The runner vouched for no raw bytes, so nothing can be parsed again: only the
            // void that says so may be journaled over a launched process.
            let void = if event == "probe_completed" {
                row["record"]["process_verdict"].as_str()
            } else {
                row["response"]["error_class"]
                    .as_str()
                    .filter(|_| framing == Some("incomplete"))
            };
            ensure!(
                exit["stdout"].is_null() && void == Some("process_evidence_missing"),
                "launched process has no retained stdout"
            );
            call.verdict = void.map(str::to_owned);
            calls.push(call);
            continue;
        };
        let profile = if rules.ranked {
            BoundaryProfile::Ranked
        } else {
            BoundaryProfile::Audit
        };
        let reparsed = reparse_profile(
            rules.kind,
            profile,
            returncode,
            call.timed_out,
            &stdout,
            &sidecars,
        )?;
        ensure!(
            journaled["text"].as_str().map(digest) == reparsed.text.as_deref().map(digest),
            "retained process output re-parses to different visible text"
        );
        let recomputed = process_verdict(&rules, &reparsed, Some(&exit_facts(exit, Some(&stdout))));
        let label = recomputed.as_ref().map(ProcessVerdict::label);
        let live_only =
            |live: Option<&str>| live.is_some_and(|live| LIVE_ONLY_VERDICTS.contains(&live));
        // The journaled outcome may be stricter than the retained bytes show, never laxer.
        let (consistent, live) = if event == "probe_completed" {
            let live = row["record"]["process_verdict"].as_str();
            (live == label.as_deref() || live_only(live), live)
        } else {
            let class = row["response"]["error_class"].as_str();
            let stricter = framing == Some("incomplete") && live_only(class);
            let same = match &recomputed {
                // Evidence journaled before stream faults were classified shows the plain
                // nonzero-exit void: equally a quarantine, so it is accepted.
                Some(ProcessVerdict::Void(void)) => {
                    framing == Some("incomplete")
                        && (class == Some(*void)
                            || (void.starts_with(PROVIDER_FAULT_CLASS_PREFIX)
                                && class == Some("process_exit_nonzero")))
                }
                Some(ProcessVerdict::Deadline) => framing == Some("deadline_exceeded"),
                Some(ProcessVerdict::PreInference(attestation)) => {
                    framing == Some("pre_inference_rejected")
                        && row["response"]["attestation"] == attestation.as_str()
                }
                None => matches!(framing, Some("complete" | "incomplete")),
            };
            (same || stricter, class.filter(|_| stricter))
        };
        ensure!(
            consistent,
            "journaled outcome differs from what the retained process evidence shows"
        );
        call.verdict = live
            .filter(|live| LIVE_ONLY_VERDICTS.contains(live))
            .map(str::to_owned)
            .or(label);
        call.response = Some(reparsed);
        calls.push(call);
    }
    ensure!(
        ledger.iter().enumerate().all(|(index, row)| {
            !matches!(
                row["event"].as_str(),
                Some("process_dispatch_reserved" | "process_exit_receipt")
            ) || used.contains(&index)
        }),
        "process receipt has no journaled response"
    );
    Ok(calls)
}

/// [`recheck_process_evidence`] for a ledger of metered generations, summarised. Errors on
/// any response whose receipts, retained bytes or journaled outcome do not reproduce.
pub fn verify_process_evidence(directory: &Path, ledger: &[Value]) -> Result<Value> {
    let calls = recheck_process_evidence(directory, ledger, None)?;
    Ok(serde_json::json!({
        "schema":PROCESS_BOUNDARY_SCHEMA,
        "responses_verified":calls.len(),
        "process_receipts_verified":calls.iter().filter(|call| !call.receipt_sha256.is_empty()).count()
    }))
}
#[cfg(test)]
pub(in crate::protocol) mod tests {
    //! No test here starts a vendor CLI or calls a model. The runner is a recorded one, the
    //! pinned "vendor executable" is the toolchain's own `cargo`, and the stream fixtures are
    //! written from the event shapes in the pinned CLI versions, not recorded from a model.
    use super::*;
    use ib_providers::subprocess::CaptureEvidence;
    use serde_json::json;

    pub(in crate::protocol) type Handler = Box<dyn Fn(&Command) -> EvidencedResult + Send + Sync>;

    struct Recorded(Handler);

    #[async_trait]
    impl ProcessRunner for Recorded {
        async fn run(&self, command: &Command) -> ProcessResult {
            (self.0)(command).result
        }
        async fn run_evidenced(&self, command: &Command) -> EvidencedResult {
            (self.0)(command)
        }
    }

    pub(in crate::protocol) fn exited(
        stdout: &[u8],
        stderr: &str,
        returncode: i32,
    ) -> EvidencedResult {
        EvidencedResult {
            result: ProcessResult {
                returncode,
                stdout: String::from_utf8_lossy(stdout).into_owned(),
                stderr: stderr.to_owned(),
                duration_s: 0.01,
                timed_out: false,
                launch_error: None,
            },
            stdout: Some(CaptureEvidence::from_complete(stdout)),
            stderr: Some(CaptureEvidence::from_complete(stderr.as_bytes())),
        }
    }

    pub(in crate::protocol) fn native_executable() -> PathBuf {
        std::fs::canonicalize(env!("CARGO")).unwrap()
    }

    pub(in crate::protocol) fn lines(events: &[Value]) -> String {
        events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    const ACTIONS: &str = r#"{"actions":[{"action":"read","arguments":{"id":"handbook"}}]}"#;

    fn claude_result() -> Value {
        json!({"type":"result","subtype":"success","is_error":false,"num_turns":1,"result":ACTIONS,
            "session_id":"s-1","stop_reason":"end_turn","permission_denials":[],
            "usage":{"input_tokens":3,"output_tokens":9,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,
                "output_tokens_details":{"thinking_tokens":2},"server_tool_use":{"web_search_requests":0}},
            "modelUsage":{"claude-test":{"inputTokens":3,"outputTokens":9}}})
    }

    fn claude_stream(result: Value, extra: &[Value]) -> String {
        let mut events = vec![
            json!({"type":"system","subtype":"init","session_id":"s-1","tools":[],"mcp_servers":[],"model":"claude-test"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":ACTIONS}]}}),
        ];
        events.extend(extra.iter().cloned());
        events.push(result);
        lines(&events)
    }

    fn codex_stream(items: &[Value], turns: usize) -> String {
        let mut events = vec![json!({"type":"thread.started","thread_id":"t-1"})];
        events.extend(items.iter().cloned());
        events.push(json!({"type":"item.completed","item":{"id":"m","type":"agent_message","text":ACTIONS}}));
        for _ in 0..turns {
            events.push(json!({"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":0,"output_tokens":4,"reasoning_output_tokens":0}}));
        }
        lines(&events)
    }

    /// A codex process: stdout plus the final-message sidecar named by `-o`.
    fn codex_exit(stdout: String) -> Handler {
        codex_exit_with(stdout, 0)
    }

    fn codex_exit_with(stdout: String, returncode: i32) -> Handler {
        Box::new(move |command| {
            let output = command.argv.iter().position(|arg| arg == "-o").unwrap();
            std::fs::write(&command.argv[output + 1], ACTIONS).unwrap();
            exited(stdout.as_bytes(), "", returncode)
        })
    }

    pub(in crate::protocol) struct Bench {
        pub(in crate::protocol) root: tempfile::TempDir,
        _calls: tempfile::TempDir,
        pub(in crate::protocol) adapter: CpaDevAdapter,
    }

    impl Bench {
        fn journal(&self, name: &str) -> (PathBuf, ResponseJournal) {
            let directory = self.root.path().join(name);
            std::fs::create_dir(&directory).unwrap();
            let journal = ResponseJournal::create(directory.join("ledger.jsonl")).unwrap();
            (directory, journal)
        }
    }

    fn bench_with(
        kind: &'static str,
        executable: &Path,
        handler: Handler,
        signatures: &'static [PreInferenceSignature],
    ) -> Bench {
        let (root, calls, transport, config) =
            transport_with(kind, executable, handler, signatures);
        Bench {
            root,
            _calls: calls,
            adapter: CpaDevAdapter::over_boundary(transport, config),
        }
    }

    fn transport_with(
        kind: &'static str,
        executable: &Path,
        handler: Handler,
        signatures: &'static [PreInferenceSignature],
    ) -> (
        tempfile::TempDir,
        tempfile::TempDir,
        BoundaryTransport,
        DevModelConfig,
    ) {
        let root = tempfile::tempdir().unwrap();
        let calls = tempfile::tempdir().unwrap();
        let policy = SandboxPolicy::build(
            &[root.path().to_path_buf()],
            &[executable.to_path_buf()],
            calls.path(),
        )
        .unwrap();
        let identity = ProcessIdentity::pin(kind, executable).unwrap();
        let config = DevModelConfig {
            model: if kind == "claude_cli" {
                "claude-test"
            } else if kind == "cursor_cli" {
                CURSOR_AUDIT_MODEL
            } else {
                "gpt-test"
            }
            .into(),
            effort: "high".into(),
            max_output_tokens: None,
        };
        let mut cli = CliConfig::new(&config.model, "unused", 60.0);
        cli.effort = Some(config.effort.clone());
        cli.call_root = Some(policy.call_root().to_path_buf());
        cli.runner = Arc::new(Recorded(handler));
        cli.environment = Some(
            [
                ("PATH", "/usr/bin:/bin"),
                ("HOME", "/nonexistent/identitybench-home"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into(),
        );
        let (provider, expected): (Arc<dyn ProcessBoundary>, _) = if kind == "claude_cli" {
            (
                Arc::new(
                    ClaudeBoundaryProvider::new(ClaudeBoundaryAdapter, cli, identity).unwrap(),
                ),
                vec!["claude-test".to_owned()],
            )
        } else if kind == "cursor_cli" {
            (
                Arc::new(
                    CursorBoundaryProvider::new(CursorBoundaryAdapter, cli, identity).unwrap(),
                ),
                Vec::new(),
            )
        } else {
            (
                Arc::new(CodexBoundaryProvider::new(CodexBoundaryAdapter, cli, identity).unwrap()),
                Vec::new(),
            )
        };
        let transport = BoundaryTransport {
            kind,
            provider,
            policy,
            selftest_sha256: digest("not run: recorded runner"),
            helpers: Vec::new(),
            expected_served_models: expected,
            signatures,
            probe_calls: AtomicU64::new(0),
            quota_halt: Mutex::new(None),
            ranked: false,
            model: config.model.clone(),
            effort: config.effort.clone(),
        };
        (root, calls, transport, config)
    }

    /// A ranked-profile bench of the Antigravity, Cursor or Copilot boundary over a recorded
    /// runner, opened with the same adapter, fingerprint and verdict rules as a live one.
    pub(in crate::protocol) fn ranked_bench(
        kind: &'static str,
        model: &str,
        effort: &str,
        expected: &[&str],
        handler: Handler,
    ) -> Bench {
        let root = tempfile::tempdir().unwrap();
        let calls = tempfile::tempdir().unwrap();
        let executable = native_executable();
        let policy = SandboxPolicy::build(
            &[root.path().to_path_buf()],
            std::slice::from_ref(&executable),
            calls.path(),
        )
        .unwrap();
        let identity = ProcessIdentity::pin(kind, &executable).unwrap();
        let config = DevModelConfig {
            model: model.into(),
            effort: effort.into(),
            max_output_tokens: None,
        };
        let mut cli = CliConfig::new(&config.model, "unused", 60.0);
        cli.effort = (effort != "transport_default").then(|| effort.to_owned());
        cli.call_root = Some(policy.call_root().to_path_buf());
        cli.runner = Arc::new(Recorded(handler));
        cli.environment = Some(
            [
                ("PATH", "/usr/bin:/bin"),
                ("HOME", "/nonexistent/identitybench-home"),
                ("COPILOT_GITHUB_TOKEN", "synthetic-test-credential"),
                ("CURSOR_API_KEY", "synthetic-forbidden-key"),
                ("GOOGLE_API_KEY", "synthetic-forbidden-key"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into(),
        );
        let provider: Arc<dyn ProcessBoundary> = match kind {
            "agy_cli" => {
                Arc::new(AgyBoundaryProvider::new(AgyBoundaryAdapter, cli, identity).unwrap())
            }
            "cursor_cli" => {
                Arc::new(CursorRankedProvider::new(CursorRankedAdapter, cli, identity).unwrap())
            }
            _ => Arc::new(CopilotRankedProvider::new(CopilotRankedAdapter, cli, identity).unwrap()),
        };
        let transport = BoundaryTransport {
            kind,
            provider,
            policy,
            selftest_sha256: digest("not run: recorded runner"),
            helpers: Vec::new(),
            expected_served_models: expected.iter().map(|m| (*m).to_owned()).collect(),
            signatures: PRE_INFERENCE_SIGNATURES,
            probe_calls: AtomicU64::new(0),
            quota_halt: Mutex::new(None),
            ranked: true,
            model: config.model.clone(),
            effort: config.effort.clone(),
        };
        Bench {
            root,
            _calls: calls,
            adapter: CpaDevAdapter::over_boundary(transport, config),
        }
    }

    fn argv_after(command: &Command, flag: &str) -> Option<PathBuf> {
        command
            .argv
            .iter()
            .position(|arg| arg == flag)
            .map(|at| PathBuf::from(&command.argv[at + 1]))
    }

    /// The stdout of one ranked-profile call that answers `text`, in the event shapes the
    /// Antigravity, Cursor and Copilot adapters parse; `extra` events come before the
    /// terminal one. Written by hand from those shapes; none is recorded from a real CLI.
    pub(in crate::protocol) fn ranked_events(
        kind: &str,
        model: &str,
        effort: &str,
        text: &str,
        session: &str,
        extra: &[Value],
    ) -> String {
        let event = |kind: &str, data: Value| json!({"type":kind,"data":data});
        let mut events = match kind {
            "agy_cli" => vec![
                json!({"event":"step_update","step_update":{"step_type":"agent_response",
                    "step_index":1,"text_delta":text,"state":"DONE"}}),
            ],
            "cursor_cli" => vec![
                json!({"type":"system","subtype":"init","session_id":session,"model":model,
                    "apiKeySource":"login"}),
                json!({"type":"user","session_id":session}),
                json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}),
            ],
            _ => vec![
                json!({"type":"session.start","id":"start-1","data":{"selectedModel":model,
                    "reasoningEffort":effort,"sessionId":session}}),
                event("session.tools_updated", json!({"model":model,"tools":[]})),
                event("session.tools_updated", json!({"model":model})),
                event("session.mcp_servers_loaded", json!({"servers":[]})),
                event(
                    "session.info",
                    json!({"infoType":"configuration","message":"notice one"}),
                ),
                event(
                    "session.info",
                    json!({"infoType":"configuration","message":"notice two"}),
                ),
                event(
                    "instruction.update",
                    json!({"authority":"runtime",
                    "boundary":"nextModelRequest","lifetime":"persistent","name":"sandbox-guidance"}),
                ),
                event(
                    "user.message",
                    json!({"delivery":"idle","hasSubmittedTask":true}),
                ),
                json!({"type":"assistant.turn_start","id":"turn-event-1","data":{"turnId":"turn-1"}}),
                json!({"type":"model.call_start","parentId":"turn-event-1",
                    "data":{"model":model,"turnId":"turn-1"}}),
                event("assistant.message_start", json!({"messageId":"m1"})),
                event("assistant.message_delta", json!({"deltaContent":"part"})),
                event(
                    "model.call_finished",
                    json!({"outcome":"success",
                    "containsBuiltInFileEditRequest":false,"turnId":"turn-1"}),
                ),
                json!({"type":"assistant.message","id":format!("assistant-{session}"),
                    "data":{"model":model,"providerId":"copilot","content":text,"toolRequests":[],
                        "turnId":"turn-1"}}),
                json!({"type":"model.call_final_result","parentId":format!("assistant-{session}"),
                    "data":{"model":model,"result":"success","isByok":false}}),
                event("assistant.turn_end", json!({})),
                event("session.usage_checkpoint", json!({})),
                event("assistant.idle", json!({})),
            ],
        };
        events.extend(extra.iter().cloned());
        events.push(match kind {
            "agy_cli" => json!({"event":"result","result":{"status":"SUCCESS","response":text,
                "num_turns":1,"conversation_id":session,
                "usage":{"input_tokens":31,"output_tokens":9,"cache_read_tokens":0,"thinking_tokens":0}}}),
            "cursor_cli" => json!({"type":"result","subtype":"success","is_error":false,
                "session_id":session,"result":text,"usage":{"inputTokens":31,"outputTokens":9}}),
            _ => json!({"type":"result","exitCode":0}),
        });
        lines(&events)
    }

    /// One recorded ranked-profile process: `stdout`, plus the output file the CLI writes
    /// (Antigravity's log, naming the account and `served`; Copilot's usage file).
    pub(in crate::protocol) fn ranked_exit(
        command: &Command,
        stdout: &str,
        served: &str,
        returncode: i32,
    ) -> EvidencedResult {
        if let Some(log) = argv_after(command, "--log-file") {
            std::fs::write(
                log,
                format!(
                    "signed in as operator@example.invalid\nmodel alias \"alias\" resolved to \"{served}\"\n"
                ),
            )
            .unwrap();
        }
        if let Some(usage) = argv_after(command, "--usage-output-file") {
            std::fs::write(
                usage,
                json!({"currentModel":served,"modelMetrics":{served:{}},
                    "tokenDetails":{"input":{"tokenCount":31},"output":{"tokenCount":9},
                        "cache_read":{"tokenCount":0},"cache_write":{"tokenCount":0}}})
                .to_string(),
            )
            .unwrap();
        }
        exited(stdout.as_bytes(), "", returncode)
    }

    pub(in crate::protocol) fn recorded(kind: &'static str, handler: Handler) -> Bench {
        bench_with(
            kind,
            &native_executable(),
            handler,
            PRE_INFERENCE_SIGNATURES,
        )
    }

    fn rendered() -> RenderedRequest {
        Transcript::new("fixed system", "public dev opening")
            .unwrap()
            .render()
            .unwrap()
    }

    fn ledger(directory: &Path) -> Vec<Value> {
        std::fs::read_to_string(directory.join("ledger.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The retained file of the first attempt of a slot's `ordinal`-th reservation.
    fn retained_name(slot: &str, ordinal: u64, extension: &str) -> String {
        format!("process/{}-{ordinal}-1.{extension}", digest(slot))
    }

    async fn outcome_of(bench: &Bench, name: &str) -> (ResponseOutcome, SlotMeter, PathBuf) {
        let (directory, journal) = bench.journal(name);
        let meter = SlotMeter::new("process-boundary").unwrap();
        let completion = bench
            .adapter
            .generate(&meter, &rendered(), &journal)
            .await
            .unwrap();
        (completion.outcome, meter, directory)
    }

    #[test]
    fn policy_refuses_misplaced_roots_and_pads_the_fixed_parameters() {
        let root = tempfile::tempdir().unwrap();
        let calls = tempfile::tempdir().unwrap();
        let executable = native_executable();
        let roots = [root.path().to_path_buf()];
        let build = |roots: &[PathBuf], executables: &[PathBuf], call_root: &Path| {
            SandboxPolicy::build(roots, executables, call_root).map(|_| ())
        };
        let inside = root.path().join("calls");
        std::fs::create_dir(&inside).unwrap();
        let planted = std::fs::canonicalize(root.path()).unwrap().join("tool");
        std::fs::copy("/bin/sh", &planted).unwrap();
        for (refused, reason) in [
            (
                build(&[], std::slice::from_ref(&executable), calls.path()),
                "protected roots",
            ),
            (
                build(
                    &vec![roots[0].clone(); 9],
                    std::slice::from_ref(&executable),
                    calls.path(),
                ),
                "protected roots",
            ),
            (
                build(
                    &[PathBuf::from("/")],
                    std::slice::from_ref(&executable),
                    calls.path(),
                ),
                "filesystem root",
            ),
            (
                build(
                    &[PathBuf::from("relative")],
                    std::slice::from_ref(&executable),
                    calls.path(),
                ),
                "absolute",
            ),
            (build(&roots, &[], calls.path()), "allowed executables"),
            (
                build(&roots, std::slice::from_ref(&executable), &inside),
                "call root lies inside",
            ),
            (
                build(&roots, &[planted], calls.path()),
                "inside a protected root",
            ),
            (
                build(&roots, &[PathBuf::from("cargo")], calls.path()),
                "canonical file path",
            ),
        ] {
            let error = refused.unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }

        let policy =
            SandboxPolicy::build(&roots, std::slice::from_ref(&executable), calls.path()).unwrap();
        assert!(policy.protects(&inside) && !policy.protects(calls.path()));
        assert!(
            policy
                .ensure_protects(calls.path(), "pack directory")
                .is_err()
        );
        assert!(!policy.protects(&root.path().join("missing")));
        let record = policy.record();
        assert_eq!(record["profile_sha256"], digest(SANDBOX_PROFILE));
        assert_eq!(record["protected_roots"], 1);
        assert!(
            !record
                .to_string()
                .contains(root.path().file_name().unwrap().to_str().unwrap())
        );

        let command = Command {
            argv: vec![
                executable.to_string_lossy().into_owned(),
                "--version".into(),
            ],
            cwd: calls.path().to_path_buf(),
            env: Default::default(),
            timeout_s: 5.0,
            stdin: None,
        };
        let wrapped = policy.wrap(&command).unwrap();
        assert_eq!(wrapped.argv[..3], [SANDBOX_EXEC, "-p", SANDBOX_PROFILE]);
        let parameters: Vec<&String> = wrapped
            .argv
            .iter()
            .filter(|arg| arg.contains('='))
            .collect();
        assert_eq!(parameters.len(), MAX_PROTECTED_ROOTS + MAX_EXECUTABLES);
        assert_eq!(
            *parameters[0],
            format!(
                "ROOT0={}",
                std::fs::canonicalize(root.path()).unwrap().display()
            )
        );
        assert_eq!(*parameters[7], format!("ROOT7={UNUSED_ROOT}"));
        assert_eq!(*parameters[15], format!("EXEC7={}", executable.display()));
        assert_eq!(wrapped.argv[wrapped.argv.len() - 2..], command.argv[..]);
        for parameter in 0..8 {
            assert!(SANDBOX_PROFILE.contains(&format!("(param \"ROOT{parameter}\")")));
            assert!(SANDBOX_PROFILE.contains(&format!("(param \"EXEC{parameter}\")")));
        }
        let unlisted = Command {
            argv: vec!["/bin/sh".into()],
            ..command
        };
        assert!(policy.wrap(&unlisted).is_none());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sandbox_denies_roots_sockets_and_exec_with_positive_controls() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let calls = tempfile::tempdir().unwrap();
        let roots = [first.path().to_path_buf(), second.path().to_path_buf()];
        let report = selftest(&roots, calls.path()).await.unwrap();
        assert_eq!(report["schema"], SELFTEST_SCHEMA);
        assert_eq!(report["model_calls"], 0);
        assert_eq!(report["passed"], true);
        for check in [
            "root_0_read_denied",
            "root_0_write_denied",
            "root_1_read_denied",
            "root_1_write_denied",
            "call_directory_read_allowed",
            "call_directory_write_allowed",
            "loopback_ipv4_connect_denied",
            "loopback_ipv4_mapped_connect_denied",
            "unspecified_ipv4_connect_denied",
            "unspecified_ipv4_mapped_connect_denied",
            "unix_socket_connect_denied",
            "system_resolver_socket_allowed",
            "listen_denied",
            "exec_sh_denied",
            "exec_open_denied",
            "exec_launchctl_denied",
            "unlisted_program_refused_before_spawn",
        ] {
            assert_eq!(report["checks"][check], true, "{check}");
        }
        assert_ne!(report["checks"]["loopback_ipv6_connect_denied"], false);
        // Sentinels are removed and nothing was written into a protected root.
        for root in &roots {
            assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
        }

        // Independently of the self-test's bookkeeping: a listener bound to IPv4 loopback is
        // out of reach under every address that names it, the IPv4-mapped IPv6 forms
        // included, while the same client reaches it unwrapped.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let network = SandboxedRunner::new(
            SandboxPolicy::new(&roots, &[PathBuf::from("/usr/bin/nc")], calls.path()).unwrap(),
            Arc::new(SystemProcessRunner),
        );
        for (family, address) in [
            ("-4", "127.0.0.1"),
            ("-6", "::ffff:127.0.0.1"),
            ("-6", "::ffff:7f00:1"),
            ("-4", "0.0.0.0"),
            ("-6", "::ffff:0.0.0.0"),
            ("-6", "::"),
        ] {
            let dial = Command {
                argv: ["/usr/bin/nc", family, "-v", "-z", "-w", "5", address, &port]
                    .map(str::to_owned)
                    .into(),
                cwd: std::fs::canonicalize(calls.path()).unwrap(),
                env: Default::default(),
                timeout_s: 15.0,
                stdin: None,
            };
            if family == "-4" || address.starts_with("::ffff:") {
                assert_eq!(
                    SystemProcessRunner.run(&dial).await.returncode,
                    0,
                    "{address}"
                );
            }
            let denied = network.run(&dial).await;
            assert!(
                denied.launch_error.is_none() && !denied.timed_out && denied.returncode != 0,
                "{address}"
            );
            assert!(
                denied.stderr.contains("Operation not permitted"),
                "{address}: {}",
                denied.stderr
            );
        }

        // Independently of the self-test's own bookkeeping: the wrapped runner cannot read a
        // protected file that the same command reads unwrapped.
        let secret = first.path().join("pack.json");
        std::fs::write(&secret, "held-out").unwrap();
        let policy =
            SandboxPolicy::new(&roots, &[PathBuf::from("/bin/cat")], calls.path()).unwrap();
        let command = Command {
            argv: vec![
                "/bin/cat".into(),
                std::fs::canonicalize(&secret)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            ],
            cwd: std::fs::canonicalize(calls.path()).unwrap(),
            env: Default::default(),
            timeout_s: 15.0,
            stdin: None,
        };
        assert_eq!(SystemProcessRunner.run(&command).await.stdout, "held-out");
        let runner = SandboxedRunner::new(policy, Arc::new(SystemProcessRunner));
        let denied = runner.run_evidenced(&command).await;
        assert_ne!(denied.result.returncode, 0);
        assert_eq!(denied.stdout.unwrap().total_bytes, 0);
        assert!(denied.result.stderr.contains("Operation not permitted"));

        // A misplaced call root is refused before any check runs.
        assert!(selftest(&roots, first.path()).await.is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn sandbox_is_refused_off_macos() {
        let root = tempfile::tempdir().unwrap();
        let calls = tempfile::tempdir().unwrap();
        assert!(
            selftest(&[root.path().to_path_buf()], calls.path())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn ledger_orders_dispatch_exit_raw_response() {
        let stdout = claude_stream(claude_result(), &[]);
        let fixture = stdout.clone();
        let bench = recorded(
            "claude_cli",
            Box::new(move |_| exited(fixture.as_bytes(), "", 0)),
        );
        let (outcome, meter, directory) = outcome_of(&bench, "clean").await;
        let ResponseOutcome::Generation { generation } = outcome else {
            panic!("one clean turn is a generation: {outcome:?}");
        };
        assert_eq!(generation.batch.unwrap().actions[0].action, "read");
        let entry = &meter.entries().unwrap()[0];
        assert_eq!(entry.completion_id.as_deref(), Some("claude_cli:s-1"));
        assert_eq!(entry.usage.output_tokens, Some(9));

        let rows = ledger(&directory);
        let events: Vec<&str> = rows
            .iter()
            .map(|row| row["event"].as_str().unwrap())
            .collect();
        assert_eq!(
            events,
            [
                "reservation",
                "dev_effective_request",
                "process_dispatch_reserved",
                "process_exit_receipt",
                "raw_response",
                "classification"
            ]
        );
        let (dispatch, exit, raw) = (&rows[2], &rows[3], &rows[4]);
        assert_eq!(dispatch["schema"], PROCESS_BOUNDARY_SCHEMA);
        assert_eq!(dispatch["reservation_id"], entry.reservation.id);
        assert_eq!(dispatch["request_sha256"], entry.reservation.request_sha256);
        assert_eq!(dispatch["maximum_attempts"], 1);
        assert_eq!(
            dispatch["dispatch"]["system_sha256"],
            digest("fixed system")
        );
        assert_eq!(
            dispatch["dispatch"]["setup_sha256"],
            bench.adapter.fingerprint()["setup_sha256"]
        );
        for field in ["argv_sha256", "stdin_sha256", "identity_sha256"] {
            assert_eq!(
                dispatch["dispatch"][field].as_str().unwrap().len(),
                64,
                "{field}"
            );
        }
        assert_eq!(
            dispatch["sandbox"]["profile_sha256"],
            digest(SANDBOX_PROFILE)
        );
        let dispatch_sha256 = digest(serde_json::to_vec(dispatch).unwrap());
        let exit_sha256 = digest(serde_json::to_vec(exit).unwrap());
        assert_eq!(exit["reservation_id"], entry.reservation.id);
        assert_eq!(exit["dispatch_event_sha256"], dispatch_sha256);
        assert_eq!(exit["exit"]["launched"], true);
        assert_eq!(exit["exit"]["returncode"], 0);
        assert_eq!(exit["exit"]["stdout"]["sha256"], digest(&stdout));
        assert_eq!(exit["exit"]["stdout"]["bytes"], stdout.len());
        let name = retained_name("process-boundary", 1, "stdout");
        assert_eq!(exit["retained"], json!([name]));
        assert_eq!(
            std::fs::read(directory.join(&name)).unwrap(),
            stdout.as_bytes()
        );
        assert_eq!(
            raw["response"]["raw_envelope"]["process_receipt_sha256"],
            json!([dispatch_sha256, exit_sha256])
        );
        assert_eq!(raw["response"]["framing"], "complete");

        // The offline check re-parses the retained bytes to the same visible text.
        let verified = verify_process_evidence(&directory, &rows).unwrap();
        assert_eq!(verified["process_receipts_verified"], 1);
        assert_eq!(verified["responses_verified"], 1);
        let refused = |rows: &[Value]| {
            verify_process_evidence(&directory, rows)
                .unwrap_err()
                .to_string()
        };
        let mut unbound = rows.clone();
        unbound[3]["dispatch_event_sha256"] = json!("0".repeat(64));
        assert!(refused(&unbound).contains("not journaled after its dispatch"));

        // The check is driven by the response: a ledger stripped of its receipts and retained
        // bytes, a response that stops citing them, a receipt no response cites and a dispatch
        // reserved against another request all fail.
        let stripped: Vec<Value> = [0, 1, 4, 5].map(|row| rows[row].clone()).into();
        assert!(refused(&stripped).contains("not journaled after its reservation"));
        let mut uncited = rows.clone();
        uncited[4]["response"]["raw_envelope"]["process_receipt_sha256"] = json!([]);
        assert!(refused(&uncited).contains("not a refused dispatch"));
        uncited[4]["response"]["raw_envelope"]
            .as_object_mut()
            .unwrap()
            .remove("process_receipt_sha256");
        assert!(refused(&uncited).contains("cites no process receipts"));
        assert!(refused(&rows[..4]).contains("has no journaled response"));
        let rebind = |rows: &mut Vec<Value>| {
            let dispatch_sha256 = digest(serde_json::to_vec(&rows[2]).unwrap());
            rows[3]["dispatch_event_sha256"] = json!(dispatch_sha256);
            let exit_sha256 = digest(serde_json::to_vec(&rows[3]).unwrap());
            rows[4]["response"]["raw_envelope"]["process_receipt_sha256"] =
                json!([dispatch_sha256, exit_sha256]);
        };
        let mut other_request = rows.clone();
        other_request[2]["request_sha256"] = json!(digest("another request"));
        rebind(&mut other_request);
        assert!(refused(&other_request).contains("not bound to the reservation"));
        let mut other_setup = rows.clone();
        other_setup[2]["dispatch"]["setup_sha256"] = json!(digest("another setup"));
        rebind(&mut other_setup);
        assert!(refused(&other_setup).contains("differs from the fingerprinted boundary"));
        let mut before_reservation = rows.clone();
        before_reservation.swap(0, 2);
        assert!(refused(&before_reservation).contains("not journaled after its reservation"));
        // A journaled outcome more lenient than the retained bytes show is refused: here a
        // nonzero exit recorded under a response that was journaled as complete.
        let mut lenient = rows.clone();
        lenient[3]["exit"]["returncode"] = json!(1);
        rebind(&mut lenient);
        assert!(refused(&lenient).contains("journaled outcome differs"));

        let retained = directory.join(&name);
        let swapped = stdout.replace("handbook", "notebook");
        std::fs::write(&retained, &swapped).unwrap();
        assert!(refused(&rows).contains("differs from its receipt"));
        // Bytes that match a forged receipt still fail against the journaled response.
        let mut forged = rows.clone();
        forged[3]["exit"]["stdout"]["sha256"] = json!(digest(&swapped));
        forged[4]["response"]["raw_envelope"]["process_receipt_sha256"][1] =
            json!(digest(serde_json::to_vec(&forged[3]).unwrap()));
        assert!(refused(&forged).contains("different visible text"));
        std::fs::remove_file(&retained).unwrap();
        assert!(refused(&rows).contains("retained process evidence is missing"));

        // The ledger and retained output must sit where the sandboxed process cannot read.
        let outside = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(outside.path().join("ledger.jsonl")).unwrap();
        let meter = SlotMeter::new("misplaced").unwrap();
        let error = bench
            .adapter
            .generate(&meter, &rendered(), &journal)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("outside every protected root"));
        assert_eq!(meter.generations_reserved().unwrap(), 0);
    }

    #[tokio::test]
    async fn codex_sidecar_is_retained_and_verified_and_probe_calls_are_evidenced() {
        let bench = recorded("codex_cli", codex_exit(codex_stream(&[], 1)));
        let (outcome, meter, directory) = outcome_of(&bench, "codex").await;
        assert!(
            matches!(outcome, ResponseOutcome::Generation { .. }),
            "{outcome:?}"
        );
        assert_eq!(
            meter.entries().unwrap()[0].completion_id.as_deref(),
            Some("codex_cli:t-1")
        );
        let rows = ledger(&directory);
        let sidecar = retained_name("process-boundary", 1, "sidecar");
        assert_eq!(
            rows[3]["retained"],
            json!([retained_name("process-boundary", 1, "stdout"), sidecar])
        );
        assert_eq!(rows[3]["exit"]["sidecars"][0]["name"], "last_message.txt");
        assert_eq!(rows[3]["exit"]["sidecars"][0]["sha256"], digest(ACTIONS));
        verify_process_evidence(&directory, &rows).unwrap();
        std::fs::write(directory.join(sidecar), "{}").unwrap();
        assert!(verify_process_evidence(&directory, &rows).is_err());

        // A probe ledger or retained output outside the protected roots would be readable
        // by every later sandboxed process: refused before anything is journaled.
        let outside = tempfile::tempdir().unwrap();
        let misplaced = ResponseJournal::create(outside.path().join("ledger.jsonl")).unwrap();
        let error = bench
            .adapter
            .probe_call("neutral system", "challenge", &misplaced)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("outside every protected root"));
        assert_eq!(
            std::fs::read(outside.path().join("ledger.jsonl")).unwrap(),
            b""
        );
        assert!(!outside.path().join("process").exists());

        let (directory, journal) = bench.journal("probe");
        let record = bench
            .adapter
            .probe_call("neutral system", "challenge", &journal)
            .await
            .unwrap();
        assert_eq!(record["payload"]["cli"], "codex_cli");
        assert_eq!(record["response"]["text"], ACTIONS);
        assert_eq!(record["process_verdict"], Value::Null);
        let rows = ledger(&directory);
        let events: Vec<&str> = rows
            .iter()
            .map(|row| row["event"].as_str().unwrap())
            .collect();
        assert_eq!(
            events,
            [
                "probe_dispatch_reserved",
                "process_dispatch_reserved",
                "process_exit_receipt",
                "probe_completed"
            ]
        );
        assert_eq!(rows[1]["reservation_id"], "probe:1");
        assert_eq!(rows[1]["request_sha256"], rows[0]["payload_sha256"]);
        assert_eq!(rows[2]["retained"][0], "process/probe-1.stdout");
        assert_eq!(
            record["process_receipt_sha256"].as_array().unwrap().len(),
            2
        );
        // A probe row carries no fingerprint of its own: it is judged against the planned one.
        let fingerprint = bench.adapter.fingerprint();
        assert!(
            verify_process_evidence(&directory, &rows)
                .unwrap_err()
                .to_string()
                .contains("planned fingerprint")
        );
        let calls = recheck_process_evidence(&directory, &rows, Some(&fingerprint)).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].event, "probe_completed");
        assert_eq!(calls[0].request_sha256, rows[0]["payload_sha256"]);
        assert_eq!(calls[0].verdict, None);
        assert_eq!(calls[0].returncode, Some(0));
        assert_eq!(
            calls[0].response.as_ref().unwrap().text.as_deref(),
            Some(ACTIONS)
        );
        // A probe verdict journaled as clean over bytes that show two turns is refused.
        let two_turns = codex_stream(&[], 2);
        let mut forged = rows.clone();
        std::fs::write(directory.join("process/probe-1.stdout"), &two_turns).unwrap();
        forged[2]["exit"]["stdout"]["sha256"] = json!(digest(&two_turns));
        forged[2]["exit"]["stdout"]["retained_bytes"] = json!(two_turns.len());
        forged[3]["record"]["process_receipt_sha256"][1] =
            json!(digest(serde_json::to_vec(&forged[2]).unwrap()));
        assert!(
            recheck_process_evidence(&directory, &forged, Some(&fingerprint))
                .unwrap_err()
                .to_string()
                .contains("journaled outcome differs")
        );
    }

    /// Wave 1 review: retained names kept only the per-meter ordinal, so a second slot or a
    /// second adapter writing to the same journal directory failed after its call was spent.
    #[tokio::test]
    async fn slots_and_adapters_sharing_a_journal_directory_never_collide() {
        let stdout = claude_stream(claude_result(), &[]);
        let bench = recorded(
            "claude_cli",
            Box::new(move |_| exited(stdout.as_bytes(), "", 0)),
        );
        let shared = bench.root.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        for slot in ["slot-a", "slot-b"] {
            let journal = ResponseJournal::create(shared.join(format!("{slot}.jsonl"))).unwrap();
            let meter = SlotMeter::new(slot).unwrap();
            let completion = bench
                .adapter
                .generate(&meter, &rendered(), &journal)
                .await
                .unwrap();
            assert!(
                matches!(completion.outcome, ResponseOutcome::Generation { .. }),
                "{slot}"
            );
            assert!(shared.join(retained_name(slot, 1, "stdout")).is_file());
        }
        assert!(retained_stem("../escape:1").is_err());
        assert!(retained_stem("abc").is_err());
        assert_eq!(retained_stem("0a1b:12").unwrap(), "0a1b-12");

        // Two adapters probing into one directory: the second starts above what is retained.
        let probe = |name: &'static str| {
            let shared = shared.clone();
            async move {
                let stdout = claude_stream(claude_result(), &[]);
                let (root, calls, transport, config) = transport_with(
                    "claude_cli",
                    &native_executable(),
                    Box::new(move |_| exited(stdout.as_bytes(), "", 0)),
                    PRE_INFERENCE_SIGNATURES,
                );
                // The shared directory belongs to the first bench's root: protect that too.
                let policy = SandboxPolicy::build(
                    &[root.path().to_path_buf(), shared.clone()],
                    &[native_executable()],
                    calls.path(),
                )
                .unwrap();
                let adapter = CpaDevAdapter::over_boundary(
                    BoundaryTransport {
                        policy,
                        ..transport
                    },
                    config,
                );
                let journal = ResponseJournal::create(shared.join(name)).unwrap();
                adapter.probe_call("s", "u", &journal).await.unwrap();
                adapter.probe_call("s", "u", &journal).await.unwrap()
            }
        };
        probe("probe-a.jsonl").await;
        probe("probe-b.jsonl").await;
        for ordinal in 1..=4 {
            assert!(
                shared
                    .join(format!("process/probe-{ordinal}.stdout"))
                    .is_file(),
                "{ordinal}"
            );
        }
    }

    #[tokio::test]
    async fn process_boundary_voids_each_fixture() {
        let claude =
            |stdout: String| -> Handler { Box::new(move |_| exited(stdout.as_bytes(), "", 0)) };
        let mut two_turns = claude_result();
        two_turns["num_turns"] = json!(2);
        let mut auxiliary = claude_result();
        auxiliary["modelUsage"]["claude-small"] = json!({"inputTokens":1});
        let mut other_model = claude_result();
        other_model["modelUsage"] = json!({"claude-other":{"inputTokens":3}});
        let mut unreported = claude_result();
        unreported.as_object_mut().unwrap().remove("modelUsage");
        let retry = json!({"type":"system","subtype":"api_retry","attempt":1,"max_retries":0,"retry_delay_ms":500,"error_status":529,"error":"overloaded"});
        let tool_use = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{}}]}});
        let clean = claude_stream(claude_result(), &[]);
        let truncated = clean.clone();
        let side_effect = clean.clone();
        let cap = clean.clone();
        let nonzero = clean.clone();
        let mut refusal = claude_result();
        refusal["stop_reason"] = json!("refusal");
        refusal["num_turns"] = json!(2);
        let refused_two_turns = claude_stream(refusal, &[]);
        let cases: Vec<(&str, &'static str, Handler, &str)> = vec![
            (
                "two-turns",
                "claude_cli",
                claude(claude_stream(two_turns, &[])),
                "cli_turn_count_not_one",
            ),
            (
                "auxiliary",
                "claude_cli",
                claude(claude_stream(auxiliary, &[])),
                "cli_auxiliary_model",
            ),
            (
                "other-model",
                "claude_cli",
                claude(claude_stream(other_model, &[])),
                "served_model_mismatch",
            ),
            (
                "unreported",
                "claude_cli",
                claude(claude_stream(unreported, &[])),
                "served_model_unreported",
            ),
            (
                "retry",
                "claude_cli",
                claude(claude_stream(claude_result(), &[retry])),
                "cli_client_retry",
            ),
            (
                "tool",
                "claude_cli",
                claude(claude_stream(claude_result(), &[tool_use])),
                "native_tool_activity",
            ),
            (
                "no-init",
                "claude_cli",
                claude(lines(&[claude_result()])),
                "cli_tool_list_unverified",
            ),
            (
                "cap",
                "claude_cli",
                Box::new(move |_| {
                    exited(
                        cap.as_bytes(),
                        "[max_tokens] A request for claude-test failed",
                        0,
                    )
                }),
                "cli_output_cap_lowered",
            ),
            (
                "truncated",
                "claude_cli",
                Box::new(move |_| {
                    let mut result = exited(truncated.as_bytes(), "", 0);
                    let stdout = result.stdout.as_mut().unwrap();
                    stdout.truncated = true;
                    stdout.lossless = false;
                    stdout.total_bytes += 1;
                    result
                }),
                "stdout_truncated",
            ),
            (
                "not-lossless",
                "claude_cli",
                Box::new(move |_| {
                    let mut bytes = clean.clone().into_bytes();
                    bytes.extend_from_slice(b"\n\xff");
                    exited(&bytes, "", 0)
                }),
                "stdout_not_lossless",
            ),
            (
                "no-evidence",
                "claude_cli",
                Box::new({
                    let stdout = claude_stream(claude_result(), &[]);
                    move |_| {
                        let mut result = exited(stdout.as_bytes(), "", 0);
                        result.stdout = None;
                        result
                    }
                }),
                "process_evidence_missing",
            ),
            (
                "side-effect",
                "claude_cli",
                Box::new(move |command| {
                    std::fs::write(command.cwd.join("canary.txt"), "x").unwrap();
                    exited(side_effect.as_bytes(), "", 0)
                }),
                "work_dir_side_effect",
            ),
            (
                "nonzero-exit",
                "claude_cli",
                Box::new(move |_| exited(nonzero.as_bytes(), "", 3)),
                "process_exit_nonzero",
            ),
            // Wave 1 review: the exit status was no part of the verdict. A complete Codex
            // turn before a failed or signal-killed process was a clean generation, and a
            // Claude refusal before a nonzero exit was a counted terminal outcome that
            // skipped the turn, tool-list and served-model checks.
            (
                "codex-nonzero-exit",
                "codex_cli",
                codex_exit_with(codex_stream(&[], 1), 1),
                "process_exit_nonzero",
            ),
            (
                "codex-signal-killed",
                "codex_cli",
                codex_exit_with(codex_stream(&[], 1), -1),
                "process_exit_nonzero",
            ),
            (
                "refusal-nonzero-exit",
                "claude_cli",
                Box::new(move |_| exited(refused_two_turns.as_bytes(), "", 1)),
                "process_exit_nonzero",
            ),
            (
                "codex-two-turns",
                "codex_cli",
                codex_exit(codex_stream(&[], 2)),
                "cli_turn_count_not_one",
            ),
            (
                "codex-unlisted-item",
                "codex_cli",
                codex_exit(codex_stream(
                    &[json!({"type":"item.completed","item":{"id":"x","type":"todo_list"}})],
                    1,
                )),
                "native_tool_activity",
            ),
            (
                "codex-reconnect",
                "codex_cli",
                codex_exit(codex_stream(
                    &[json!({"type":"error","message":"Reconnecting... 1/5"})],
                    1,
                )),
                "cli_client_retry",
            ),
        ];
        for (name, kind, handler, class) in cases {
            let bench = recorded(kind, handler);
            let (outcome, meter, directory) = outcome_of(&bench, name).await;
            assert_eq!(
                outcome,
                ResponseOutcome::Quarantined {
                    reason: class.into()
                },
                "{name}"
            );
            // A void keeps its budget reservation, and its evidence was journaled first.
            assert_eq!(meter.generations_reserved().unwrap(), 1, "{name}");
            assert_eq!(
                meter.entries().unwrap()[0].status,
                ReservationStatus::Quarantined
            );
            let rows = ledger(&directory);
            let position = |event: &str| rows.iter().position(|row| row["event"] == event);
            assert!(
                position("process_exit_receipt") < position("raw_response"),
                "{name}"
            );
            assert!(
                position("raw_response") < position("classification"),
                "{name}"
            );
            // The retained bytes reproduce each void offline.
            verify_process_evidence(&directory, &rows)
                .unwrap_or_else(|error| panic!("{name}: {error:#}"));
        }
    }

    #[tokio::test]
    async fn executable_changed_during_a_call_voids_it() {
        let copies = tempfile::tempdir().unwrap();
        let executable = std::fs::canonicalize(copies.path()).unwrap().join("vendor");
        std::fs::copy(native_executable(), &executable).unwrap();
        let stdout = claude_stream(claude_result(), &[]);
        let replaced = executable.clone();
        let bench = bench_with(
            "claude_cli",
            &executable,
            Box::new(move |_| {
                std::fs::write(&replaced, b"\xcf\xfa\xed\xfereplaced").unwrap();
                exited(stdout.as_bytes(), "", 0)
            }),
            PRE_INFERENCE_SIGNATURES,
        );
        let (outcome, _, directory) = outcome_of(&bench, "changed").await;
        assert_eq!(
            outcome,
            ResponseOutcome::Quarantined {
                reason: "executable_changed".into()
            }
        );
        assert_eq!(ledger(&directory)[3]["exit"]["stat_unchanged"], false);
        // The next call is refused before any dispatch.
        let (outcome, _, directory) = outcome_of(&bench, "refused").await;
        assert_eq!(
            outcome,
            ResponseOutcome::Quarantined {
                reason: "executable_changed".into()
            }
        );
        assert!(
            ledger(&directory)
                .iter()
                .all(|row| row["event"] != "process_dispatch_reserved")
        );
    }

    #[tokio::test]
    async fn timeout_is_terminal_and_keeps_generation() {
        let partial = lines(&[
            json!({"type":"system","subtype":"init","session_id":"s-1","tools":[],"mcp_servers":[]}),
        ]);
        let bench = recorded(
            "claude_cli",
            Box::new(move |_| {
                let mut result = exited(partial.as_bytes(), "", -9);
                result.result.timed_out = true;
                result
            }),
        );
        let (outcome, meter, directory) = outcome_of(&bench, "timeout").await;
        assert_eq!(
            outcome,
            ResponseOutcome::Terminal {
                reason: FinishReason::Timeout
            }
        );
        let entries = meter.entries().unwrap();
        assert_eq!(entries[0].status, ReservationStatus::TerminalModelOutcome);
        assert_eq!(meter.generations_reserved().unwrap(), 1);
        // It ends the slot as a recorded outcome and can never be retried.
        meter
            .reconcile_transcript(&[entries[0].reservation.id.clone()])
            .unwrap();
        let (_, journal) = bench.journal("retry");
        assert!(
            meter
                .retry(&entries[0].reservation.id, &rendered(), &journal)
                .is_err()
        );
        let rows = ledger(&directory);
        assert_eq!(rows[3]["exit"]["timed_out"], true);
        assert_eq!(rows[4]["response"]["framing"], "deadline_exceeded");
        assert_eq!(bench.adapter.fingerprint()["per_call_timeout_s"], 60.0);
        assert_eq!(
            bench.adapter.fingerprint()["timeout_outcome"],
            "terminal_non_clean"
        );

        // A timeout with tool activity in what was captured is void, not a counted outcome.
        let tool = lines(&[
            json!({"type":"system","subtype":"init","session_id":"s-1","tools":["Bash"],"mcp_servers":[]}),
        ]);
        let bench = recorded(
            "claude_cli",
            Box::new(move |_| {
                let mut result = exited(tool.as_bytes(), "", -9);
                result.result.timed_out = true;
                result
            }),
        );
        let (outcome, _, _) = outcome_of(&bench, "timeout-with-tools").await;
        assert_eq!(
            outcome,
            ResponseOutcome::Quarantined {
                reason: "native_tool_activity".into()
            }
        );
    }

    fn rejection() -> String {
        lines(&[
            json!({"type":"system","subtype":"init","session_id":"s-1","tools":[],"mcp_servers":[]}),
            json!({"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0,
                "session_id":"s-1","result":"usage limit reached","error":{"type":"rate_limit_error"},
                "usage":{"input_tokens":0,"output_tokens":0}}),
        ])
    }

    #[tokio::test]
    async fn only_an_unspawned_call_or_a_compiled_signature_is_pre_inference() {
        // Nothing was spawned: attested, and retryable with the same bytes at most twice.
        let bench = recorded(
            "claude_cli",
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
        let (outcome, meter, directory) = outcome_of(&bench, "launch").await;
        assert_eq!(
            outcome,
            ResponseOutcome::RetryablePreInference {
                retries_remaining: 2
            }
        );
        assert_eq!(meter.generations_reserved().unwrap(), 0);
        let rows = ledger(&directory);
        assert_eq!(rows[3]["exit"]["launched"], false);
        assert_eq!(rows[3]["retained"], json!([]));
        assert_eq!(
            rows[4]["response"]["attestation"],
            "ib_providers:proven_unanswered"
        );
        verify_process_evidence(&directory, &rows).unwrap();

        // A response that claims it was never spawned is not believed against a receipt
        // that shows a process ran.
        let (_root, _calls, transport, _) = transport_with(
            "claude_cli",
            &native_executable(),
            Box::new(|_| exited(b"", "", 0)),
            PRE_INFERENCE_SIGNATURES,
        );
        let claimed = ModelResponse {
            raw: json!({"proven_unanswered":true}).as_object().cloned(),
            ..ModelResponse::default()
        };
        let facts = |launched| ExitFacts {
            launched,
            returncode: 0,
            timed_out: false,
            stdout: None,
            work_dir_side_effect: false,
            stat_unchanged: true,
        };
        assert_eq!(transport.verdict(&claimed, None), None);
        assert_eq!(transport.verdict(&claimed, Some(&facts(false))), None);
        assert_eq!(
            transport.verdict(&claimed, Some(&facts(true))),
            Some(ProcessVerdict::Void("process_evidence_inconsistent"))
        );

        // The compiled list is empty, so a spawned call that the vendor rejected is void.
        assert!(PRE_INFERENCE_SIGNATURES.is_empty());
        assert_eq!(PROVIDER_FAULT_SIGNATURES.len(), 1);
        let stdout = rejection();
        let bench = recorded(
            "claude_cli",
            Box::new(move |_| exited(stdout.as_bytes(), "", 1)),
        );
        assert_eq!(
            bench.adapter.fingerprint()["pre_inference_signatures"],
            json!([])
        );
        let (outcome, meter, _) = outcome_of(&bench, "empty-list").await;
        assert_eq!(
            outcome,
            ResponseOutcome::Quarantined {
                reason: "process_exit_nonzero".into()
            }
        );
        assert_eq!(meter.generations_reserved().unwrap(), 1);

        // With a signature recorded for exactly this CLI version, the same bytes are an
        // attested rejection; a different version, a timeout or any reported output is not.
        let version: &'static str = Box::leak(
            ProcessIdentity::pin("claude_cli", &native_executable())
                .unwrap()
                .version
                .into_boxed_str(),
        );
        let signature = |cli_version| PreInferenceSignature {
            id: "fixture_usage_limit",
            cli: "claude_cli",
            cli_version,
            pointer: "/error/type",
            equals: "rate_limit_error",
        };
        let listed: &'static [PreInferenceSignature] = Box::leak(Box::new([signature(version)]));
        let other: &'static [PreInferenceSignature] = Box::leak(Box::new([signature("0.0.0")]));
        let run = |signatures, stdout: String, timed_out: bool| async move {
            let bench = bench_with(
                "claude_cli",
                &native_executable(),
                Box::new(move |_| {
                    let mut result = exited(stdout.as_bytes(), "", 1);
                    result.result.timed_out = timed_out;
                    result
                }),
                signatures,
            );
            let fingerprint = bench.adapter.fingerprint();
            let (outcome, _, directory) = outcome_of(&bench, "signature").await;
            (outcome, ledger(&directory), fingerprint)
        };
        let (outcome, rows, fingerprint) = run(listed, rejection(), false).await;
        assert_eq!(
            outcome,
            ResponseOutcome::RetryablePreInference {
                retries_remaining: 2
            }
        );
        assert_eq!(
            rows[4]["response"]["attestation"],
            "process_boundary_signature:fixture_usage_limit"
        );
        assert_eq!(
            fingerprint["pre_inference_signatures"],
            json!(["fixture_usage_limit"])
        );
        let (outcome, _, fingerprint) = run(other, rejection(), false).await;
        assert!(matches!(outcome, ResponseOutcome::Quarantined { .. }));
        assert_eq!(fingerprint["pre_inference_signatures"], json!([]));
        let (outcome, _, _) = run(listed, rejection(), true).await;
        assert_eq!(
            outcome,
            ResponseOutcome::Terminal {
                reason: FinishReason::Timeout
            }
        );
        let (outcome, _, _) = run(
            listed,
            rejection().replace("\"output_tokens\":0", "\"output_tokens\":7"),
            false,
        )
        .await;
        assert!(matches!(outcome, ResponseOutcome::Quarantined { .. }));
    }

    #[tokio::test]
    async fn retry_redispatches_the_same_request_with_its_own_receipts() {
        // The first two spawns never start; the third answers.
        let calls = Arc::new(AtomicU64::new(0));
        let seen = calls.clone();
        let stdout = claude_stream(claude_result(), &[]);
        let bench = recorded(
            "claude_cli",
            Box::new(move |_| {
                if seen.fetch_add(1, Ordering::SeqCst) < 2 {
                    return EvidencedResult {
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
                    };
                }
                exited(stdout.as_bytes(), "", 0)
            }),
        );
        let (directory, journal) = bench.journal("retry");
        let meter = SlotMeter::new("process-boundary").unwrap();
        let request = rendered();
        let first = bench
            .adapter
            .generate(&meter, &request, &journal)
            .await
            .unwrap();
        assert_eq!(
            first.outcome,
            ResponseOutcome::RetryablePreInference {
                retries_remaining: 2
            }
        );
        // A paused request holds no generation.
        assert_eq!(meter.generations_reserved().unwrap(), 0);
        let id = first.reservation.id.clone();

        // A changed request is refused before anything is journaled or spawned.
        let other = Transcript::new("fixed system", "another opening")
            .unwrap()
            .render()
            .unwrap();
        let rows_before = ledger(&directory).len();
        assert!(
            bench
                .adapter
                .generate_retry(&meter, &id, &other, &journal)
                .await
                .unwrap_err()
                .to_string()
                .contains("retry request changed")
        );
        assert_eq!(ledger(&directory).len(), rows_before);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let second = bench
            .adapter
            .generate_retry(&meter, &id, &request, &journal)
            .await
            .unwrap();
        assert_eq!(second.reservation.attempt, 2);
        assert_eq!(
            second.outcome,
            ResponseOutcome::RetryablePreInference {
                retries_remaining: 1
            }
        );
        let third = bench
            .adapter
            .generate_retry(&meter, &id, &request, &journal)
            .await
            .unwrap();
        assert_eq!(
            (third.reservation.id.as_str(), third.reservation.attempt),
            (id.as_str(), 3)
        );
        assert!(matches!(third.outcome, ResponseOutcome::Generation { .. }));
        assert_eq!(meter.generations_reserved().unwrap(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        // A completed reservation is never redispatched.
        assert!(
            bench
                .adapter
                .generate_retry(&meter, &id, &request, &journal)
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        let rows = ledger(&directory);
        let events: Vec<&str> = rows
            .iter()
            .map(|row| row["event"].as_str().unwrap())
            .collect();
        let attempt = [
            "dev_effective_request",
            "process_dispatch_reserved",
            "process_exit_receipt",
            "raw_response",
            "classification",
        ];
        let mut expected = vec!["reservation"];
        for retry in [false, true, true] {
            if retry {
                expected.push("retry_reservation");
            }
            expected.extend(attempt);
        }
        assert_eq!(events, expected);
        // Each attempt has its own dispatch receipt for the same request, and the answer
        // cites the receipts of the attempt that produced it.
        let dispatches: Vec<&Value> = rows
            .iter()
            .filter(|row| row["event"] == "process_dispatch_reserved")
            .collect();
        assert_eq!(dispatches.len(), 3);
        assert!(dispatches.iter().all(|row| {
            row["reservation_id"] == id.as_str()
                && row["request_sha256"] == request.request_sha256.as_str()
        }));
        let answer = rows
            .iter()
            .rfind(|row| row["event"] == "raw_response")
            .unwrap();
        assert_eq!(
            answer["response"]["raw_envelope"]["process_receipt_sha256"][0],
            digest(serde_json::to_vec(dispatches[2]).unwrap())
        );
        verify_process_evidence(&directory, &rows).unwrap();
    }

    const STREAM_FAULT: &str =
        "API Error: Server error mid-response. The response above may be incomplete.";

    /// A Claude CLI stream that stalled upstream: two output tokens, then the CLI's own error
    /// result. `text` is what the error result reports.
    fn stream_fault(text: &str) -> String {
        lines(&[
            json!({"type":"system","subtype":"init","session_id":"s-1","tools":[],"mcp_servers":[],"model":"claude-test"}),
            json!({"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":text}]},"is_api_error_message":true}),
            json!({"type":"result","subtype":"success","is_error":true,"num_turns":1,"result":text,
                "session_id":"s-1","stop_reason":"stop_sequence","terminal_reason":"api_error","permission_denials":[],
                "usage":{"input_tokens":2,"output_tokens":2,"cache_read_input_tokens":0,"cache_creation_input_tokens":300,
                    "output_tokens_details":{"thinking_tokens":0}},
                "modelUsage":{"claude-test":{"inputTokens":2,"outputTokens":2}}}),
        ])
    }

    /// A Claude process whose first `faults` spawns exit 1 with `fault`, then answer cleanly.
    fn faulting(faults: u64, fault: String, calls: Arc<AtomicU64>) -> Bench {
        let clean = claude_stream(claude_result(), &[]);
        recorded(
            "claude_cli",
            Box::new(move |_| {
                if calls.fetch_add(1, Ordering::SeqCst) < faults {
                    exited(fault.as_bytes(), "", 1)
                } else {
                    exited(clean.as_bytes(), "", 0)
                }
            }),
        )
    }

    fn events_of(rows: &[Value], event: &str) -> Vec<Value> {
        rows.iter()
            .filter(|row| row["event"] == event)
            .cloned()
            .collect()
    }

    #[tokio::test]
    async fn stream_fault_is_retried_once_and_the_retry_is_the_turn() {
        let calls = Arc::new(AtomicU64::new(0));
        let bench = faulting(1, stream_fault(STREAM_FAULT), calls.clone());
        let class = PROVIDER_FAULT_SIGNATURES[0].error_class;
        assert!(class.starts_with(PROVIDER_FAULT_CLASS_PREFIX));
        assert_eq!(
            bench.adapter.fingerprint()["provider_fault_signatures"],
            json!([class])
        );
        let (directory, journal) = bench.journal("fault-once");
        let meter = SlotMeter::new("process-boundary").unwrap();
        let request = rendered();
        let completion = bench
            .adapter
            .generate(&meter, &request, &journal)
            .await
            .unwrap();
        assert!(matches!(
            completion.outcome,
            ResponseOutcome::Generation { .. }
        ));
        assert_eq!(completion.reservation.attempt, 2);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // The failed attempt is no turn: one generation, one reservation, complete.
        assert_eq!(meter.generations_reserved().unwrap(), 1);
        let entries = meter.entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].status, ReservationStatus::Complete);
        meter
            .reconcile_transcript(std::slice::from_ref(&completion.reservation.id))
            .unwrap();
        let rows = ledger(&directory);
        let events: Vec<&str> = rows
            .iter()
            .map(|row| row["event"].as_str().unwrap())
            .collect();
        let attempt = [
            "dev_effective_request",
            "process_dispatch_reserved",
            "process_exit_receipt",
            "raw_response",
            "classification",
        ];
        let mut expected = vec!["reservation"];
        expected.extend(attempt);
        expected.push("retry_reservation");
        expected.extend(attempt);
        assert_eq!(events, expected);
        // The failed attempt is retained with its class, exit status, duration and usage.
        let responses = events_of(&rows, "raw_response");
        assert_eq!(responses[0]["reservation"]["attempt"], 1);
        assert_eq!(responses[0]["response"]["framing"], "incomplete");
        assert_eq!(responses[0]["response"]["error_class"], class);
        assert_eq!(responses[0]["response"]["usage"]["output_tokens"], 2);
        assert!(responses[0]["response"]["elapsed_micros"].is_u64());
        assert_eq!(
            events_of(&rows, "process_exit_receipt")[0]["exit"]["returncode"],
            1
        );
        let classes = events_of(&rows, "classification");
        assert_eq!(
            classes[0]["outcome"],
            json!({"outcome":"retryable_provider_fault","reason":class,"retries_remaining":2})
        );
        assert_eq!(classes[0]["usage"]["output_tokens"], 2);
        assert_eq!(classes[1]["outcome"]["outcome"], "generation");
        // Both attempts carry the same request.
        assert!(
            events_of(&rows, "process_dispatch_reserved")
                .iter()
                .all(|row| row["request_sha256"] == request.request_sha256.as_str())
        );
        verify_process_evidence(&directory, &rows).unwrap();
    }

    #[tokio::test]
    async fn stream_fault_on_every_attempt_is_quarantined_after_three() {
        let calls = Arc::new(AtomicU64::new(0));
        let bench = faulting(u64::MAX, stream_fault(STREAM_FAULT), calls.clone());
        let class = PROVIDER_FAULT_SIGNATURES[0].error_class;
        let (outcome, meter, directory) = outcome_of(&bench, "fault-always").await;
        assert_eq!(
            outcome,
            ResponseOutcome::Quarantined {
                reason: class.into()
            }
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        let entries = meter.entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].reservation.attempt, 3);
        assert_eq!(entries[0].status, ReservationStatus::Quarantined);
        assert_eq!(meter.generations_reserved().unwrap(), 1);
        assert!(meter.reconcile_transcript(&[]).is_err());
        let rows = ledger(&directory);
        let outcomes: Vec<Value> = events_of(&rows, "classification")
            .iter()
            .map(|row| row["outcome"]["outcome"].clone())
            .collect();
        assert_eq!(
            outcomes,
            [
                "retryable_provider_fault",
                "retryable_provider_fault",
                "quarantined"
            ]
        );
        assert_eq!(events_of(&rows, "retry_reservation").len(), 2);
        assert_eq!(events_of(&rows, "raw_response").len(), 3);
        verify_process_evidence(&directory, &rows).unwrap();
        // Evidence journaled before stream faults had a class of their own still verifies.
        let mut legacy = rows.clone();
        let last = legacy
            .iter()
            .rposition(|row| row["event"] == "raw_response")
            .unwrap();
        legacy[last]["response"]["error_class"] = json!("process_exit_nonzero");
        verify_process_evidence(&directory, &legacy).unwrap();
    }

    #[tokio::test]
    async fn only_a_listed_stream_fault_on_a_failed_spawn_is_retried() {
        // Another error text, even in the same shape: quarantined at once.
        let calls = Arc::new(AtomicU64::new(0));
        let other = stream_fault("API Error: Something else went wrong.");
        let bench = faulting(1, other, calls.clone());
        let (outcome, meter, _) = outcome_of(&bench, "other-fault").await;
        assert_eq!(
            outcome,
            ResponseOutcome::Quarantined {
                reason: "process_exit_nonzero".into()
            }
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(meter.entries().unwrap()[0].reservation.attempt, 1);

        // The listed text from a process that exited 0 is not a failed spawn: not retried.
        let calls = Arc::new(AtomicU64::new(0));
        let seen = calls.clone();
        let fault = stream_fault(STREAM_FAULT);
        let bench = recorded(
            "claude_cli",
            Box::new(move |_| {
                seen.fetch_add(1, Ordering::SeqCst);
                exited(fault.as_bytes(), "", 0)
            }),
        );
        let (outcome, _, _) = outcome_of(&bench, "fault-exit-zero").await;
        assert!(matches!(outcome, ResponseOutcome::Quarantined { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_completed_response_is_never_retried() {
        // A clean turn is used as is: one spawn, one attempt.
        let calls = Arc::new(AtomicU64::new(0));
        let bench = faulting(0, stream_fault(STREAM_FAULT), calls.clone());
        let (directory, journal) = bench.journal("complete");
        let meter = SlotMeter::new("process-boundary").unwrap();
        let completion = bench
            .adapter
            .generate(&meter, &rendered(), &journal)
            .await
            .unwrap();
        assert!(matches!(
            completion.outcome,
            ResponseOutcome::Generation { .. }
        ));
        assert_eq!(completion.reservation.attempt, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(events_of(&ledger(&directory), "retry_reservation").is_empty());
        // Nor can it be redispatched afterwards.
        assert!(
            bench
                .adapter
                .generate_retry(&meter, &completion.reservation.id, &rendered(), &journal)
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // A complete result that also carries the listed text is never a stream fault.
        let mut response = ModelResponse {
            text: Some(ACTIONS.into()),
            ..ModelResponse::default()
        };
        assert_eq!(
            provider_fault_class("claude_cli", &response, &stream_fault(STREAM_FAULT)),
            None
        );
        response.error = Some("claude_cli: failed".into());
        assert_eq!(
            provider_fault_class("codex_cli", &response, &stream_fault(STREAM_FAULT)),
            None
        );
    }

    fn cursor_stream(extra: &[Value]) -> String {
        let mut events = vec![
            json!({"type":"system","subtype":"init",
                "session_id":"cursor-session","model":"Grok 4.7 256K High"}),
            json!({"type":"user","session_id":"cursor-session"}),
        ];
        events.extend(extra.iter().cloned());
        events.extend([
            json!({"type":"assistant","message":{"role":"assistant",
                "content":[{"type":"text","text":ACTIONS}]}}),
            json!({"type":"result","subtype":"success","is_error":false,
                "session_id":"cursor-session","result":ACTIONS,
                "usage":{"inputTokens":10,"outputTokens":4,"cacheReadTokens":2,
                    "cacheWriteTokens":0,"reasoningTokens":0,"totalTokens":16}}),
        ]);
        cursor_events(&events)
    }

    fn cursor_events(events: &[Value]) -> String {
        events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn cursor_audit_counts_invocations_and_rechecks_the_original_process_receipts() {
        let stdout = cursor_stream(&[]);
        let bench = recorded(
            "cursor_cli",
            Box::new(move |_| exited(stdout.as_bytes(), "", 0)),
        );
        let fingerprint = bench.adapter.fingerprint();
        assert_eq!(fingerprint["model"], CURSOR_AUDIT_MODEL);
        assert_eq!(fingerprint["audit_only"], true);
        assert_eq!(fingerprint["ranked_candidate_eligible"], false);
        assert_eq!(fingerprint["meter_unit"], "sandboxed_cli_invocation");
        assert_eq!(fingerprint["upstream_turn_count"], Value::Null);
        assert_eq!(fingerprint["upstream_completion_count"], Value::Null);
        assert_eq!(fingerprint["upstream_output_cap"], Value::Null);
        assert_eq!(fingerprint["served_model_check"], "unreported");
        assert_eq!(fingerprint["expected_served_models"], json!([]));
        assert!(
            crate::preflight::check_cli_identity(
                &fingerprint,
                fingerprint["executable_sha256"].as_str().unwrap(),
                CURSOR_AUDIT_MODEL,
                "high",
            )
            .is_err()
        );
        let (directory, journal) = bench.journal("cursor");
        let meter = SlotMeter::new("cursor-audit").unwrap();
        let completion = bench
            .adapter
            .generate(&meter, &rendered(), &journal)
            .await
            .unwrap();
        assert!(matches!(
            completion.outcome,
            ResponseOutcome::Generation { .. }
        ));
        assert_eq!(meter.entries().unwrap().len(), 1);
        let rows = ledger(&directory);
        assert_eq!(events_of(&rows, "process_dispatch_reserved").len(), 1);
        assert_eq!(events_of(&rows, "process_exit_receipt").len(), 1);
        let verified = verify_process_evidence(&directory, &rows).unwrap();
        assert_eq!(verified["responses_verified"], 1);
        assert_eq!(verified["process_receipts_verified"], 1);
        let calls = recheck_process_evidence(&directory, &rows, None).unwrap();
        let response = calls[0].response.as_ref().unwrap();
        assert_eq!(calls[0].verdict, None);
        assert!(!response.raw.as_ref().unwrap().contains_key("cli_turns"));
        assert!(!response.raw.as_ref().unwrap().contains_key("served_models"));
        for (field, value) in [
            ("audit_only", json!(false)),
            ("ranked_candidate_eligible", json!(true)),
            ("meter_unit", json!("upstream_completion")),
            ("upstream_turn_count", json!(1)),
            ("model", json!("another-model")),
        ] {
            let mut altered = fingerprint.clone();
            altered[field] = value;
            assert!(VerdictRules::from_fingerprint(&altered).is_err(), "{field}");
        }
    }

    #[tokio::test]
    async fn cursor_audit_quarantines_tool_retry_and_unknown_events_without_retrying() {
        for (event, expected_reason) in [
            (
                json!({"type":"tool_call","subtype":"started","tool_call":{"name":"read"}}),
                "native_tool_activity",
            ),
            (json!({"type":"retry"}), "cli_client_retry"),
            (json!({"type":"unknown_event"}), "invalid_stream"),
        ] {
            let stdout = cursor_stream(std::slice::from_ref(&event));
            let bench = recorded(
                "cursor_cli",
                Box::new(move |_| exited(stdout.as_bytes(), "", 0)),
            );
            let (directory, journal) = bench.journal("quarantined");
            let meter = SlotMeter::new("cursor-audit").unwrap();
            let completion = bench
                .adapter
                .generate(&meter, &rendered(), &journal)
                .await
                .unwrap();
            assert_eq!(
                completion.outcome,
                ResponseOutcome::Quarantined {
                    reason: expected_reason.into()
                }
            );
            let rows = ledger(&directory);
            assert!(events_of(&rows, "retry_reservation").is_empty());
            assert_eq!(meter.entries().unwrap().len(), 1);
            let calls = recheck_process_evidence(&directory, &rows, None).unwrap();
            assert_eq!(calls[0].verdict.as_deref(), Some(expected_reason));
            let raw = calls[0].response.as_ref().unwrap().raw.as_ref().unwrap();
            if expected_reason == "native_tool_activity" {
                assert_eq!(raw["native_tool_activity"], true);
                assert!(!raw.contains_key("cli_stream_invalid"));
            } else if expected_reason == "cli_client_retry" {
                assert_eq!(raw["cli_client_retry"], true);
                assert!(!raw.contains_key("native_tool_activity"));
            } else {
                assert!(!raw.contains_key("native_tool_activity"));
                assert_eq!(raw["cli_stream_invalid"], true, "{event}");
            }
        }
    }

    #[tokio::test]
    async fn cursor_multiple_assistant_fragments_are_invalid_or_retry_ambiguous_not_tools() {
        let first = r#"{"actions":[{"action":"catalog","arguments":{}}]}"#;
        let second = r#"{"actions":[{"action":"catalog","arguments":{}}]}"#;
        let terminal = format!("{first}{second}");
        assert!(serde_json::from_str::<Value>(&terminal).is_err());
        for (retry_between_fragments, expected_reason) in
            [(false, "invalid_stream"), (true, "cli_client_retry")]
        {
            let mut events = vec![
                json!({"type":"system","subtype":"init",
                    "session_id":"cursor-session","model":"Grok 4.7 256K High"}),
                json!({"type":"user","session_id":"cursor-session"}),
                json!({"type":"assistant","timestamp_ms":1720000000000_i64,
                    "message":{"role":"assistant",
                    "content":[{"type":"text","text":first}]}}),
            ];
            if retry_between_fragments {
                events.extend([
                    json!({"type":"connection","subtype":"reconnecting","attempt":1}),
                    json!({"type":"retry","subtype":"starting","attempt":1,"is_resume":false}),
                    json!({"type":"connection","subtype":"reconnected"}),
                ]);
            }
            events.extend([
                json!({"type":"assistant","message":{"role":"assistant",
                    "content":[{"type":"text","text":second}]}}),
                json!({"type":"result","subtype":"success","is_error":false,
                    "session_id":"cursor-session","result":terminal,
                    "usage":{"inputTokens":10,"outputTokens":4,"cacheReadTokens":2,
                        "cacheWriteTokens":0,"reasoningTokens":0,"totalTokens":16}}),
            ]);
            let stdout = cursor_events(&events);
            let bench = recorded(
                "cursor_cli",
                Box::new(move |_| exited(stdout.as_bytes(), "", 0)),
            );
            let (directory, journal) = bench.journal("fragmented-assistant");
            let meter = SlotMeter::new("cursor-audit").unwrap();
            let completion = bench
                .adapter
                .generate(&meter, &rendered(), &journal)
                .await
                .unwrap();
            assert_eq!(
                completion.outcome,
                ResponseOutcome::Quarantined {
                    reason: expected_reason.into()
                }
            );
            assert!(events_of(&ledger(&directory), "retry_reservation").is_empty());
            let rows = ledger(&directory);
            let calls = recheck_process_evidence(&directory, &rows, None).unwrap();
            assert_eq!(calls[0].verdict.as_deref(), Some(expected_reason));
            let response = calls[0].response.as_ref().unwrap();
            assert!(response.text.is_none());
            assert!(response.error.is_some());
            let raw = response.raw.as_ref().unwrap();
            assert!(!raw.contains_key("native_tool_activity"));
            assert_eq!(raw["cli_stream_invalid"], true);
            assert_eq!(
                raw["cli_stream_errors"],
                json!(["multiple_assistant_messages"])
            );
            if retry_between_fragments {
                assert_eq!(raw["cli_client_retry"], true);
            } else {
                assert!(!raw.contains_key("cli_client_retry"));
            }
        }
    }

    #[test]
    fn fingerprint_discloses_the_boundary_and_never_admits_itself() {
        let bench = recorded("codex_cli", codex_exit(codex_stream(&[], 1)));
        let fingerprint = bench.adapter.fingerprint();
        for (field, value) in [
            ("status", json!("process_boundary_unadmitted")),
            ("provider", json!("native_cli")),
            ("cli", json!("codex_cli")),
            ("transport_class", json!("process_boundary")),
            (
                "instruction_placement",
                json!("developer_instructions_config"),
            ),
            ("requested_output_tokens", Value::Null),
            ("output_cap", json!({"class":"cli_native","setting":null})),
            (
                "client_retry_pins",
                json!({"disabled_features":["unbounded_connection_retries"]}),
            ),
            ("served_model_check", json!("unreported")),
            ("tool_list_check", json!("unreported")),
            ("sandbox_profile_sha256", json!(digest(SANDBOX_PROFILE))),
            ("max_adapter_retries", json!(0)),
            ("maximum_attempts_per_reservation", json!(1)),
            ("vendor_maximum_verified", json!(false)),
            ("upstream_request_observed", json!(false)),
            ("ranked_admission", json!(false)),
        ] {
            assert_eq!(fingerprint[field], value, "{field}");
        }
        for digest_field in ["executable_sha256", "setup_sha256", "boundary_sha256"] {
            assert_eq!(
                fingerprint[digest_field].as_str().unwrap().len(),
                64,
                "{digest_field}"
            );
        }
        assert!(
            fingerprint["cli_version"]
                .as_str()
                .unwrap()
                .starts_with("cargo ")
        );
        assert_eq!(
            bench.adapter.boundary_sha256().unwrap(),
            fingerprint["boundary_sha256"]
        );
        assert!(bench.adapter.route_sha256().is_err());
        // No host path appears in what a run publishes about its transport.
        assert!(
            !fingerprint
                .to_string()
                .contains(native_executable().parent().unwrap().to_str().unwrap())
        );

        let claude = recorded("claude_cli", Box::new(|_| exited(b"", "", 0)))
            .adapter
            .fingerprint();
        assert_eq!(claude["instruction_placement"], "system_flag");
        assert_eq!(claude["served_model_check"], "exact_set");
        assert_eq!(claude["expected_served_models"], json!(["claude-test"]));
        assert_eq!(claude["tool_list_check"], "cli_reported_empty");
        assert_eq!(
            claude["output_cap"]["setting"],
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS"
        );
        assert_eq!(
            claude["client_retry_pins"],
            json!({"CLAUDE_CODE_MAX_RETRIES":"0"})
        );
        assert_ne!(claude["setup_sha256"], fingerprint["setup_sha256"]);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn pinned_executable_runs_inside_the_sandbox_end_to_end() {
        // The harness temporary directory is the protected root; call directories live
        // beside the test binary, outside it.
        let protected = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let beside = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let calls = tempfile::Builder::new()
            .prefix("ib-calls-")
            .tempdir_in(beside)
            .unwrap();
        let pins = CliPins {
            identity: ProcessIdentity::pin("claude_cli", &native_executable()).unwrap(),
            per_call_timeout_s: 60.0,
            expected_served_models: Vec::new(),
        };
        let config = DevModelConfig {
            model: "claude-test".into(),
            effort: "high".into(),
            max_output_tokens: None,
        };
        let roots = [protected.clone()];
        let adapter =
            CpaDevAdapter::from_process_boundary(config.clone(), &pins, &roots, calls.path())
                .await
                .unwrap();
        let fingerprint = adapter.fingerprint();
        assert_eq!(fingerprint["transport_class"], "process_boundary");
        assert_eq!(
            fingerprint["executable_sha256"],
            pins.identity.executable_sha256
        );
        assert_eq!(
            fingerprint["expected_served_models"],
            json!(["claude-test"])
        );
        assert_eq!(
            fingerprint["helper_executables"][0]["path"],
            "/usr/bin/security"
        );
        // The self-test result is bound per call, not into the transport's identity.
        assert!(fingerprint.get("sandbox_selftest_sha256").is_none());

        // One real spawn of the stand-in executable through sandbox-exec. It is not a vendor
        // CLI, rejects the arguments and exits; the receipts still bind what happened.
        let out = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(out.path().join("ledger.jsonl")).unwrap();
        let meter = SlotMeter::new("sandboxed").unwrap();
        let completion = adapter
            .generate(&meter, &rendered(), &journal)
            .await
            .unwrap();
        assert_eq!(
            completion.outcome,
            ResponseOutcome::Quarantined {
                reason: "process_exit_nonzero".into()
            }
        );
        let rows = ledger(out.path());
        let exit = &rows[3];
        assert_eq!(exit["event"], "process_exit_receipt");
        assert_eq!(exit["exit"]["launched"], true);
        assert_eq!(exit["exit"]["stdout"]["bytes"], 0);
        assert_eq!(exit["exit"]["stat_unchanged"], true);
        // Wave 1 review: a nonzero exit with stderr is also what sandbox-exec itself gives
        // when it cannot compile the profile or execute the program. The stand-in must have
        // run and answered for itself: the exact argv that was dispatched, run again without
        // the sandbox, gives the same exit status and the same stderr bytes, and those are
        // the stand-in's own usage error.
        let request = rendered();
        let mut cli = CliConfig::new(
            &config.model,
            pins.identity.path.to_string_lossy(),
            pins.per_call_timeout_s,
        );
        cli.effort = Some(config.effort.clone());
        let built = ib_providers::cli::CliAdapter::build(
            &ClaudeBoundaryAdapter,
            &cli,
            &ModelRequest {
                system: request.system.clone(),
                messages: vec![ib_providers::base::Message::user(request.user.clone())],
                ..ModelRequest::default()
            },
            cli.effort.as_deref(),
            calls.path(),
            calls.path(),
        );
        assert_eq!(
            rows[2]["dispatch"]["argv_sha256"],
            digest(serde_json::to_vec(&built.argv).unwrap())
        );
        let control = SystemProcessRunner
            .run_evidenced(&Command {
                argv: built.argv,
                cwd: std::fs::canonicalize(calls.path()).unwrap(),
                env: Default::default(),
                timeout_s: 60.0,
                stdin: built.stdin,
            })
            .await;
        assert!(
            control
                .result
                .stderr
                .starts_with("error: unexpected argument '-p' found"),
            "{}",
            control.result.stderr
        );
        assert!(!control.result.stderr.contains("sandbox-exec"));
        assert_eq!(control.result.returncode, 1);
        assert_eq!(exit["exit"]["returncode"], control.result.returncode);
        assert_eq!(
            exit["exit"]["stderr"]["sha256"],
            control.stderr.unwrap().sha256
        );
        let journaled_error = rows[4]["response"]["raw_envelope"]["response"]["error"]
            .as_str()
            .unwrap();
        assert!(
            journaled_error.contains("unexpected argument '-p' found"),
            "{journaled_error}"
        );
        assert_eq!(rows[2]["sandbox"]["protected_roots"], 1);
        assert_eq!(rows[2]["sandbox"]["allowed_executables"], 2);
        assert_eq!(
            rows[2]["sandbox"]["selftest_sha256"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
        verify_process_evidence(out.path(), &rows).unwrap();

        // Refusals: an output allowance, an effort the CLI does not offer, a served-model
        // check on a CLI that reports none, and a harness temporary directory left readable.
        let refused = |config: DevModelConfig, pins: CliPins, roots: Vec<PathBuf>| {
            let calls = calls.path().to_path_buf();
            async move {
                CpaDevAdapter::from_process_boundary(config, &pins, &roots, &calls)
                    .await
                    .err()
                    .map(|error| error.to_string())
            }
        };
        let with = |change: &dyn Fn(&mut DevModelConfig)| {
            let mut changed = config.clone();
            change(&mut changed);
            changed
        };
        let error = refused(
            with(&|c| c.max_output_tokens = Some(64_000)),
            pins.clone(),
            roots.to_vec(),
        )
        .await;
        assert!(error.unwrap().contains("no output-token parameter"));
        let error = refused(
            with(&|c| c.effort = "minimal".into()),
            pins.clone(),
            roots.to_vec(),
        )
        .await;
        assert!(error.unwrap().contains("not offered by this CLI"));
        let mut codex = pins.clone();
        codex.identity.kind = "codex_cli".into();
        codex.expected_served_models = vec!["gpt-test".into()];
        let error = refused(config.clone(), codex, roots.to_vec()).await;
        assert!(error.unwrap().contains("reports no served model"));
        let elsewhere = tempfile::tempdir().unwrap();
        let error = refused(
            config.clone(),
            pins.clone(),
            vec![elsewhere.path().to_path_buf()],
        )
        .await;
        assert!(error.unwrap().contains("harness temporary directory"));
        let mut stale = pins.clone();
        stale.identity.executable_sha256 = "0".repeat(64);
        let error = refused(config.clone(), stale, roots.to_vec()).await;
        assert!(error.unwrap().contains("executable changed"));
    }

    /// The `v6 run --native-cli` diagnostic keeps its adapter and its fingerprint, byte for
    /// byte as captured from the commit before the boundary existed.
    #[test]
    fn diagnostic_native_cli_fingerprint_is_unchanged() {
        for cli in ["claude", "codex"] {
            let config = DevModelConfig {
                model: "golden-model".into(),
                effort: "medium".into(),
                max_output_tokens: Some(128_000),
            };
            let adapter = CpaDevAdapter::from_native_cli(config.clone(), cli).unwrap();
            assert_eq!(
                adapter.fingerprint().to_string(),
                format!(
                    r#"{{"status":"public_dev_only_unranked","provider":"native_cli","cli":"{cli}_cli","model":"golden-model","effort":"medium","transport_mode":"headless_cli_one_process_per_generation","requested_output_tokens":128000,"output_parameter":null,"output_allowance_enforced":false,"requested_service_tier":null,"wire_service_tier":null,"service_tier_delivery_verified":false,"vendor_maximum_verified":false,"max_adapter_retries":0,"raw_provider_envelope_recorded_before_parse":false,"raw_provider_body_exact_when_safe":false,"provider_response_body_receipt":false,"response_headers_recorded":false,"cli_system_prompt_overhead_unmeasured":true,"receipt_kind":"normalized_cli_outcome_only","ranked_admission":false,"protocol_id":"identitybench.v6.protocol.dev.v1","compaction_id":"identitybench.v6.compaction.dev.v1"}}"#
                )
            );
            assert!(adapter.boundary_sha256().is_err());
            // The diagnostic and HTTP paths still require an explicit allowance.
            let without = DevModelConfig {
                max_output_tokens: None,
                ..config
            };
            assert!(CpaDevAdapter::from_native_cli(without, cli).is_err());
        }
    }

    /// A ranked bench whose every spawn answers `text` (with `extra` events) as `kind` would.
    fn ranked_answering(
        kind: &'static str,
        model: &str,
        effort: &str,
        expected: &[&str],
        served: &'static str,
        extra: Vec<Value>,
        returncode: i32,
    ) -> Bench {
        let (m, e) = (model.to_owned(), effort.to_owned());
        ranked_bench(
            kind,
            model,
            effort,
            expected,
            Box::new(move |command| {
                let session = format!("session-{}", command.cwd.display().to_string().len());
                let stdout = ranked_events(kind, &m, &e, ACTIONS, &session, &extra);
                ranked_exit(command, &stdout, served, returncode)
            }),
        )
    }

    async fn ranked_outcome(bench: &Bench) -> (ResponseOutcome, PathBuf, Vec<Value>) {
        let (outcome, _meter, directory) = outcome_of(bench, "ranked").await;
        let rows = ledger(&directory);
        (outcome, directory, rows)
    }

    fn quarantined(outcome: &ResponseOutcome) -> String {
        match outcome {
            ResponseOutcome::Quarantined { reason } => reason.clone(),
            other => panic!("not quarantined: {other:?}"),
        }
    }

    #[tokio::test]
    async fn ranked_profiles_complete_label_and_recheck_offline() {
        for (kind, model, effort, expected, served) in [
            (
                "agy_cli",
                "agy-model",
                "high",
                vec!["agy-model-001"],
                "agy-model-001",
            ),
            ("cursor_cli", "auto", "transport_default", vec![], "unused"),
            ("cursor_cli", "gpt-6", "high", vec![], "unused"),
            (
                "copilot_cli",
                "gpt-test",
                "medium",
                vec!["gpt-test"],
                "gpt-test",
            ),
        ] {
            let bench = ranked_answering(kind, model, effort, &expected, served, Vec::new(), 0);
            let fingerprint = bench.adapter.fingerprint();
            assert_eq!(fingerprint["boundary_profile"], RANKED_PROFILE_ID, "{kind}");
            assert_eq!(fingerprint["quota_handling"], QUOTA_HANDLING);
            assert_eq!(
                fingerprint["native_tool_handling"],
                "void_reported_activity"
            );
            assert!(fingerprint.get("audit_only").is_none(), "{kind}");
            let identity = crate::preflight::check_cli_identity(
                &fingerprint,
                fingerprint["executable_sha256"].as_str().unwrap(),
                model,
                effort,
            )
            .unwrap();
            assert_eq!(identity["boundary_profile"], RANKED_PROFILE_ID);
            assert_eq!(identity["model_identity"], fingerprint["model_identity"]);
            let operator = [
                ("PATH", "/usr/bin"),
                ("CURSOR_API_KEY", "x"),
                ("GOOGLE_API_KEY", "x"),
                ("COPILOT_PROVIDER_BASE_URL", "http://byok.invalid"),
                ("OPENAI_BASE_URL", "http://proxy.invalid"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into();
            let scrub = crate::preflight::check_environment_scrub(&fingerprint, &operator).unwrap();
            assert_eq!(scrub["forbidden_surviving"], 0);
            let (outcome, directory, rows) = ranked_outcome(&bench).await;
            assert!(
                matches!(outcome, ResponseOutcome::Generation { .. }),
                "{kind} {model}: {outcome:?}"
            );
            let verified = verify_process_evidence(&directory, &rows).unwrap();
            assert_eq!(verified["responses_verified"], 1, "{kind}");
            let calls = recheck_process_evidence(&directory, &rows, None).unwrap();
            assert_eq!(calls[0].verdict, None, "{kind}");
            let raw = calls[0].response.as_ref().unwrap().raw.clone().unwrap();
            assert_eq!(raw["cli_turns"], 1, "{kind}");
            // Antigravity's retained log keeps the model line, never the account banner.
            for entry in std::fs::read_dir(directory.join("process")).unwrap() {
                let bytes = std::fs::read(entry.unwrap().path()).unwrap();
                assert!(!String::from_utf8_lossy(&bytes).contains("operator@example.invalid"));
            }
            let response = rows
                .iter()
                .find(|row| row["event"] == "raw_response")
                .unwrap();
            assert_eq!(response["response"]["usage"]["input_tokens"], 31, "{kind}");
        }
        let router = ranked_answering(
            "cursor_cli",
            "auto",
            "transport_default",
            &[],
            "",
            vec![],
            0,
        );
        assert_eq!(
            router.adapter.fingerprint()["model_identity"],
            "router_unverified"
        );
        assert_eq!(
            router.adapter.fingerprint()["served_model_check"],
            "unreported"
        );
    }

    #[tokio::test]
    async fn ranked_cursor_named_model_answered_by_the_router_is_void() {
        // The registration names a model; the CLI says the router served it.
        let bench = ranked_bench(
            "cursor_cli",
            "gpt-6",
            "high",
            &[],
            Box::new(|command| {
                let stdout = ranked_events("cursor_cli", "Auto", "", ACTIONS, "s-1", &[]);
                ranked_exit(command, &stdout, "", 0)
            }),
        );
        let (outcome, directory, rows) = ranked_outcome(&bench).await;
        assert!(
            quarantined(&outcome).contains("cursor_router_served"),
            "{outcome:?}"
        );
        let calls = recheck_process_evidence(&directory, &rows, None).unwrap();
        assert_eq!(calls[0].verdict.as_deref(), Some("cursor_router_served"));
        // The router itself, registered as such, is not voided for the same label.
        let auto = ranked_bench(
            "cursor_cli",
            "auto",
            "transport_default",
            &[],
            Box::new(|command| {
                let stdout = ranked_events("cursor_cli", "Auto", "", ACTIONS, "s-1", &[]);
                ranked_exit(command, &stdout, "", 0)
            }),
        );
        let (outcome, _, _) = ranked_outcome(&auto).await;
        assert!(matches!(outcome, ResponseOutcome::Generation { .. }));
    }

    #[tokio::test]
    async fn ranked_tool_activity_served_model_and_effort_mismatches_are_void() {
        let tool_step = json!({"event":"step_update","step_update":{"step_type":"command_execution","step_index":0}});
        let agy = ranked_answering(
            "agy_cli",
            "agy-model",
            "high",
            &["agy-model-001"],
            "agy-model-001",
            vec![tool_step],
            0,
        );
        let (outcome, directory, rows) = ranked_outcome(&agy).await;
        assert!(
            quarantined(&outcome).contains("native_tool_activity"),
            "{outcome:?}"
        );
        recheck_process_evidence(&directory, &rows, None).unwrap();

        let other = ranked_answering(
            "agy_cli",
            "agy-model",
            "high",
            &["agy-model-001"],
            "agy-model-002",
            vec![],
            0,
        );
        let (outcome, _, _) = ranked_outcome(&other).await;
        assert!(
            quarantined(&outcome).contains("served_model_mismatch"),
            "{outcome:?}"
        );

        let cursor_tool = json!({"type":"tool_call","subtype":"started"});
        let cursor = ranked_answering(
            "cursor_cli",
            "auto",
            "transport_default",
            &[],
            "",
            vec![cursor_tool],
            0,
        );
        let (outcome, _, _) = ranked_outcome(&cursor).await;
        assert!(
            quarantined(&outcome).contains("native_tool_activity"),
            "{outcome:?}"
        );

        // Copilot reports another effort than the one registered.
        let bench = ranked_bench(
            "copilot_cli",
            "gpt-test",
            "high",
            &["gpt-test"],
            Box::new(|command| {
                let stdout = ranked_events("copilot_cli", "gpt-test", "low", ACTIONS, "s-1", &[]);
                ranked_exit(command, &stdout, "gpt-test", 0)
            }),
        );
        let (outcome, directory, rows) = ranked_outcome(&bench).await;
        assert!(
            quarantined(&outcome).contains("reasoning_effort_mismatch"),
            "{outcome:?}"
        );
        recheck_process_evidence(&directory, &rows, None).unwrap();
    }

    /// A ranked bench whose recorded runner counts its spawns.
    fn counted(
        kind: &'static str,
        model: &str,
        effort: &str,
        expected: &[&str],
        spawns: Arc<AtomicU64>,
        handler: impl Fn(&Command) -> EvidencedResult + Send + Sync + 'static,
    ) -> Bench {
        ranked_bench(
            kind,
            model,
            effort,
            expected,
            Box::new(move |command| {
                spawns.fetch_add(1, Ordering::SeqCst);
                handler(command)
            }),
        )
    }

    fn cursor_zero_usage() -> Value {
        json!({"inputTokens":0,"outputTokens":0,"cacheReadTokens":0,"cacheWriteTokens":0,
            "reasoningTokens":0})
    }

    /// A Cursor call answered as a real `cursor-agent` stream answers: thinking deltas, one
    /// assistant message and a result whose usage carries all five counters.
    #[tokio::test]
    async fn ranked_cursor_usage_is_restated_and_an_answered_call_counts() {
        let bench = ranked_bench(
            "cursor_cli",
            "auto",
            "transport_default",
            &[],
            Box::new(|command| {
                let stdout = lines(&[
                    json!({"type":"system","subtype":"init","apiKeySource":"login",
                        "session_id":"s","model":"Auto","permissionMode":"default"}),
                    json!({"type":"user","message":{"role":"user","content":[]},"session_id":"s"}),
                    json!({"type":"thinking","subtype":"delta","text":"The","session_id":"s"}),
                    json!({"type":"thinking","subtype":"completed","session_id":"s"}),
                    json!({"type":"assistant","message":{"role":"assistant",
                        "content":[{"type":"text","text":ACTIONS}]},"session_id":"s"}),
                    json!({"type":"result","subtype":"success","duration_ms":7231,
                        "duration_api_ms":7231,"is_error":false,"result":ACTIONS,"session_id":"s",
                        "request_id":"r","usage":{"inputTokens":10619,"outputTokens":386,
                        "cacheReadTokens":4224,"cacheWriteTokens":0,"reasoningTokens":368}}),
                ]);
                ranked_exit(command, &stdout, "", 0)
            }),
        );
        let (outcome, meter, directory) = outcome_of(&bench, "answered").await;
        assert!(
            matches!(outcome, ResponseOutcome::Generation { .. }),
            "{outcome:?}"
        );
        let entries = meter.entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].status, ReservationStatus::Complete);
        // Cursor reports reasoning but no total, so whether its output count includes the
        // reasoning cannot be reconciled: the shared normalizer leaves output unpriced.
        assert_eq!(entries[0].usage.output_tokens, None);
        // Cache-inclusive input, as for every other CLI.
        assert_eq!(entries[0].usage.input_tokens, Some(14843));
        assert_eq!(entries[0].usage.cache_read_tokens, Some(4224));
        assert_eq!(entries[0].usage.reasoning_tokens, Some(368));
        let rows = ledger(&directory);
        let raw = &rows
            .iter()
            .find(|row| row["event"] == "raw_response")
            .unwrap()["response"]["raw_envelope"]["response"]["raw"];
        assert_eq!(raw["cli_reported_usage"]["outputTokens"], 386, "{raw}");
        assert_eq!(raw["raw_usage"]["output_tokens"], 386);
        let calls = recheck_process_evidence(&directory, &rows, None).unwrap();
        assert!(calls[0].verdict.is_none());
    }

    fn second_turn() -> RenderedRequest {
        Transcript::new("fixed system", "public dev second request")
            .unwrap()
            .render()
            .unwrap()
    }

    #[tokio::test]
    async fn ranked_quota_signal_without_output_stops_resumably_and_counts_nothing() {
        let copilot = |spawns| {
            counted(
                "copilot_cli",
                "gpt-test",
                "high",
                &["gpt-test"],
                spawns,
                |_| {
                    // Refused before any model call: no usage file, so every count reads zero.
                    let stdout = lines(&[
                        json!({"type":"session.start","id":"start-1","data":{"selectedModel":"gpt-test",
                        "reasoningEffort":"high","sessionId":"s"}}),
                        json!({"type":"session.info","data":{"infoType":"quota",
                        "message":"You have reached your premium request allowance."}}),
                        json!({"type":"result","exitCode":1}),
                    ]);
                    exited(stdout.as_bytes(), "", 1)
                },
            )
        };
        // Cursor's limit refusal, in the field names of a real `cursor-agent` stream.
        let cursor = |spawns, usage: Option<Value>| {
            counted(
                "cursor_cli",
                "auto",
                "transport_default",
                &[],
                spawns,
                move |command| {
                    let mut result = json!({"type":"result","subtype":"error","is_error":true,
                        "session_id":"s","result":"You've hit your usage limit"});
                    if let Some(usage) = &usage {
                        result["usage"] = usage.clone();
                    }
                    let stdout = lines(&[
                        json!({"type":"system","subtype":"init","apiKeySource":"login",
                            "session_id":"s","model":"Auto","permissionMode":"default"}),
                        json!({"type":"user","message":{"role":"user","content":[]},
                            "session_id":"s"}),
                        result,
                    ]);
                    ranked_exit(command, &stdout, "", 1)
                },
            )
        };
        let agy = |spawns| {
            counted(
                "agy_cli",
                "agy-model",
                "high",
                &["agy-model-001"],
                spawns,
                |command| {
                    let stdout = json!({"event":"result","result":{"status":"ERROR",
                    "error":"RESOURCE_EXHAUSTED: quota exceeded","num_turns":0,
                    "usage":{"input_tokens":0,"output_tokens":0}}})
                    .to_string();
                    ranked_exit(command, &stdout, "agy-model-001", 1)
                },
            )
        };
        for (bench, spawns, expected) in [
            {
                let spawns = Arc::new(AtomicU64::new(0));
                (
                    copilot(spawns.clone()),
                    spawns,
                    "process_boundary_quota_stop:copilot_cli:paid_overage_or_premium_allowance",
                )
            },
            {
                let spawns = Arc::new(AtomicU64::new(0));
                (
                    agy(spawns.clone()),
                    spawns,
                    "process_boundary_quota_stop:agy_cli:rate_limit",
                )
            },
            {
                let spawns = Arc::new(AtomicU64::new(0));
                (
                    cursor(spawns.clone(), Some(cursor_zero_usage())),
                    spawns,
                    "process_boundary_quota_stop:cursor_cli:usage_limit",
                )
            },
        ] {
            let (directory, journal) = bench.journal("quota");
            let meter = SlotMeter::new("process-boundary").unwrap();
            let outcome = bench
                .adapter
                .generate(&meter, &rendered(), &journal)
                .await
                .unwrap()
                .outcome;
            assert_eq!(
                outcome,
                ResponseOutcome::RetryablePreInference {
                    retries_remaining: 2
                },
                "{expected}"
            );
            let rows = ledger(&directory);
            let response = rows
                .iter()
                .find(|row| row["event"] == "raw_response")
                .unwrap();
            assert_eq!(response["response"]["attestation"], expected);
            assert!(
                meter
                    .entries()
                    .unwrap()
                    .iter()
                    .all(|entry| entry.completion_id.is_none()
                        && entry.status == ReservationStatus::RetryablePreInference),
                "{expected}"
            );
            let calls = recheck_process_evidence(&directory, &rows, None).unwrap();
            assert_eq!(calls[0].verdict.as_deref(), Some(expected));
            assert_eq!(spawns.load(Ordering::SeqCst), 1);
            // Any later call in this invocation is refused before it is spawned.
            let later = bench
                .adapter
                .generate(&meter, &second_turn(), &journal)
                .await
                .unwrap();
            assert_eq!(
                later.outcome,
                ResponseOutcome::RetryablePreInference {
                    retries_remaining: 2
                },
                "{expected}"
            );
            assert_eq!(spawns.load(Ordering::SeqCst), 1, "{expected}");
        }

        // The same stop without a reported zero output count is not attestable: an absent
        // count is not zero, so the call is judged without the signal and voids.
        let unreported = counted(
            "agy_cli",
            "agy-model",
            "high",
            &["agy-model-001"],
            Arc::new(AtomicU64::new(0)),
            |command| {
                let stdout = json!({"event":"result","result":{"status":"ERROR",
                    "error":"RESOURCE_EXHAUSTED: quota exceeded","num_turns":0}})
                .to_string();
                ranked_exit(command, &stdout, "agy-model-001", 1)
            },
        );
        // A Cursor limit refusal that reports no usage object at all.
        let cursor_unreported = cursor(Arc::new(AtomicU64::new(0)), None);
        for bench in [unreported, cursor_unreported] {
            let (outcome, meter, _) = outcome_of(&bench, "unreported").await;
            assert!(
                !quarantined(&outcome).starts_with(QUOTA_STOP_PREFIX),
                "{outcome:?}"
            );
            assert!(
                meter
                    .entries()
                    .unwrap()
                    .iter()
                    .all(|entry| entry.status != ReservationStatus::RetryablePreInference)
            );
        }
    }

    #[tokio::test]
    async fn ranked_answered_call_with_a_quota_signal_counts_once_and_halts_dispatch() {
        // An answered, otherwise clean call judged with and without a signal: the verdict is
        // the same, so the call counts as the generation it is.
        let clean = ranked_answering(
            "copilot_cli",
            "gpt-test",
            "high",
            &["gpt-test"],
            "gpt-test",
            vec![],
            0,
        );
        let (outcome, directory, rows) = ranked_outcome(&clean).await;
        assert!(
            matches!(outcome, ResponseOutcome::Generation { .. }),
            "{outcome:?}"
        );
        let answered = recheck_process_evidence(&directory, &rows, None).unwrap()[0]
            .response
            .clone()
            .unwrap();
        let fingerprint = clean.adapter.fingerprint();
        let rules = VerdictRules::from_fingerprint(&fingerprint).unwrap();
        let facts = ExitFacts {
            launched: true,
            returncode: 0,
            timed_out: false,
            stdout: Some(StdoutFacts {
                truncated: false,
                lossless: true,
                text: String::new(),
            }),
            work_dir_side_effect: false,
            stat_unchanged: true,
        };
        let mut signalled = answered.clone();
        signalled.raw.as_mut().unwrap().insert(
            "cli_quota_signal".into(),
            json!("paid_overage_or_premium_allowance"),
        );
        assert_eq!(process_verdict(&rules, &answered, Some(&facts)), None);
        assert_eq!(process_verdict(&rules, &signalled, Some(&facts)), None);

        // Live: the answered turn and an overage line from the CLI in one process. The line
        // is a non-configuration session notice, which the event-sequence check refuses
        // whatever it says, so the call voids exactly as it would with any other notice.
        let notice = |message: &str| json!({"type":"session.info","data":{"infoType":"quota","message":message}});
        let copilot = |spawns: Arc<AtomicU64>, line: Value| {
            counted(
                "copilot_cli",
                "gpt-test",
                "high",
                &["gpt-test"],
                spawns,
                move |command| {
                    let session = format!("session-{}", command.cwd.display().to_string().len());
                    let stdout = ranked_events(
                        "copilot_cli",
                        "gpt-test",
                        "high",
                        ACTIONS,
                        &session,
                        std::slice::from_ref(&line),
                    );
                    ranked_exit(command, &stdout, "gpt-test", 0)
                },
            )
        };
        let neutral = copilot(
            Arc::new(AtomicU64::new(0)),
            notice("Session resumed on this device."),
        );
        let (without_signal, _, _) = ranked_outcome(&neutral).await;
        let spawns = Arc::new(AtomicU64::new(0));
        let bench = copilot(
            spawns.clone(),
            notice("Plan: additional usage. Further requests are billed."),
        );
        let (directory, journal) = bench.journal("answered");
        let meter = SlotMeter::new("process-boundary").unwrap();
        let first = bench
            .adapter
            .generate(&meter, &rendered(), &journal)
            .await
            .unwrap();
        assert_eq!(first.outcome, without_signal);
        assert_eq!(quarantined(&first.outcome), "invalid_stream");
        let entry = |id: &str| {
            meter
                .entries()
                .unwrap()
                .into_iter()
                .find(|entry| entry.reservation.id == id)
                .unwrap()
        };
        assert_ne!(
            entry(&first.reservation.id).status,
            ReservationStatus::RetryablePreInference
        );
        // No retry is granted for the judged call.
        assert!(
            bench
                .adapter
                .generate_retry(&meter, &first.reservation.id, &rendered(), &journal)
                .await
                .is_err()
        );
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        // The next call is refused before anything is spawned, as the resumable stop.
        let expected = "process_boundary_quota_stop:copilot_cli:paid_overage_or_premium_allowance";
        let next = bench
            .adapter
            .generate(&meter, &second_turn(), &journal)
            .await
            .unwrap();
        assert_eq!(
            next.outcome,
            ResponseOutcome::RetryablePreInference {
                retries_remaining: 2
            }
        );
        assert!(entry(&next.reservation.id).completion_id.is_none());
        let again = bench
            .adapter
            .generate_retry(&meter, &next.reservation.id, &second_turn(), &journal)
            .await
            .unwrap();
        assert_eq!(
            again.outcome,
            ResponseOutcome::RetryablePreInference {
                retries_remaining: 1
            }
        );
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        let rows = ledger(&directory);
        let responses: Vec<_> = rows
            .iter()
            .filter(|row| row["event"] == "raw_response")
            .collect();
        assert_eq!(responses.len(), 3);
        for refused in &responses[1..] {
            assert_eq!(refused["response"]["framing"], "pre_inference_rejected");
            assert_eq!(refused["response"]["attestation"], expected);
        }
        // Offline: the judged call reproduces its void; the refusals spawned nothing.
        let calls = recheck_process_evidence(&directory, &rows, None).unwrap();
        assert_eq!(calls.len(), 3);
        assert!(calls[0].launched);
        assert_eq!(calls[0].verdict.as_deref(), Some("invalid_stream"));
        assert!(calls[1..].iter().all(|call| !call.launched));
    }

    #[tokio::test]
    async fn ranked_model_text_about_quotas_never_stops_or_halts() {
        let text = r#"{"actions":[{"action":"read","arguments":{"id":"Quota exceeded: rate limit 429. Billing overage. You've hit your usage limit; premium requests exhausted."}}]}"#;
        for (kind, model, effort, expected, served) in [
            (
                "agy_cli",
                "agy-model",
                "high",
                vec!["agy-model-001"],
                "agy-model-001",
            ),
            ("cursor_cli", "auto", "transport_default", vec![], "unused"),
            (
                "copilot_cli",
                "gpt-test",
                "high",
                vec!["gpt-test"],
                "gpt-test",
            ),
        ] {
            let spawns = Arc::new(AtomicU64::new(0));
            let (m, e) = (model.to_owned(), effort.to_owned());
            let sessions = AtomicU64::new(0);
            let bench = counted(
                kind,
                model,
                effort,
                &expected,
                spawns.clone(),
                move |command| {
                    let session = format!("session-{}", sessions.fetch_add(1, Ordering::SeqCst));
                    let stdout = ranked_events(kind, &m, &e, text, &session, &[]);
                    ranked_exit(command, &stdout, served, 0)
                },
            );
            let (directory, journal) = bench.journal("model-text");
            let meter = SlotMeter::new("process-boundary").unwrap();
            for request in [rendered(), second_turn()] {
                let completion = bench
                    .adapter
                    .generate(&meter, &request, &journal)
                    .await
                    .unwrap();
                assert!(
                    matches!(completion.outcome, ResponseOutcome::Generation { .. }),
                    "{kind}: {:?}",
                    completion.outcome
                );
            }
            // Both calls were spawned: model text never halts dispatch.
            assert_eq!(spawns.load(Ordering::SeqCst), 2, "{kind}");
            let rows = ledger(&directory);
            for row in rows.iter().filter(|row| row["event"] == "raw_response") {
                let raw = &row["response"]["raw_envelope"]["response"]["raw"];
                assert!(raw.is_object(), "{kind}: {row}");
                assert!(raw["cli_quota_signal"].is_null(), "{kind}: {raw}");
                assert!(
                    !row.to_string().contains(QUOTA_STOP_PREFIX),
                    "{kind}: {row}"
                );
            }
            recheck_process_evidence(&directory, &rows, None).unwrap();
        }
    }

    #[test]
    fn ranked_fingerprints_without_their_labels_are_refused_offline() {
        let bench = ranked_answering(
            "copilot_cli",
            "gpt-test",
            "high",
            &["gpt-test"],
            "gpt-test",
            vec![],
            0,
        );
        let fingerprint = bench.adapter.fingerprint();
        VerdictRules::from_fingerprint(&fingerprint).unwrap();
        for field in [
            "quota_handling",
            "native_tool_handling",
            "model_identity",
            "boundary_profile",
        ] {
            let mut altered = fingerprint.clone();
            altered[field] = json!("other");
            assert!(VerdictRules::from_fingerprint(&altered).is_err(), "{field}");
        }
        // An Antigravity fingerprint must carry the ranked profile.
        let agy = ranked_answering(
            "agy_cli",
            "agy-model",
            "high",
            &["agy-model-001"],
            "agy-model-001",
            vec![],
            0,
        );
        let mut unlabelled = agy.adapter.fingerprint();
        unlabelled
            .as_object_mut()
            .unwrap()
            .remove("boundary_profile");
        assert!(VerdictRules::from_fingerprint(&unlabelled).is_err());
        assert!(
            crate::preflight::check_cli_identity(
                &unlabelled,
                unlabelled["executable_sha256"].as_str().unwrap(),
                "agy-model",
                "high"
            )
            .is_err()
        );
    }
}
