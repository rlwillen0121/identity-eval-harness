//! Process-boundary evidence for a headless vendor CLI.
//!
//! One call is one spawned process. Before the spawn the caller's hook receives digests of
//! what is about to run; after the exit, and before anything is parsed, it receives the exit
//! status and the exact bytes the child produced. Nothing here observes the request the CLI
//! sends upstream: the receipts establish byte identity at the process boundary only.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use anyhow::{Context as _, Result, bail, ensure};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::base::{ModelRequest, ModelResponse, Provider, ProviderCapabilities, SystemChannel};
use crate::cli::{
    CallDirGuard, CliAdapter, CliConfig, CliProvider, HOME_RELATIVE_VARS, Isolation,
    base_child_env, probe_version, read_sidecar_bytes,
};
use crate::subprocess::{CaptureEvidence, ProcessResult, secret_like_name};

const MAX_WORK_DIR_ENTRIES: usize = 64;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MANIFEST_NAME: &str = "package.json";
/// `<package>/vendor/<triple>/bin/<executable>` puts the manifest four directories up.
const MANIFEST_SEARCH_DEPTH: usize = 4;

fn sha256_hex(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes.as_ref()))
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

/// File metadata that changes when an executable is replaced or rewritten in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileStat {
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub modified_ns: i128,
    pub mode: u32,
}

impl FileStat {
    fn of(path: &Path) -> std::io::Result<(fs::Metadata, Self)> {
        let metadata = fs::symlink_metadata(path)?;
        #[cfg(unix)]
        let stat = {
            use std::os::unix::fs::MetadataExt as _;
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                size: metadata.size(),
                modified_ns: i128::from(metadata.mtime()) * 1_000_000_000
                    + i128::from(metadata.mtime_nsec()),
                mode: metadata.mode(),
            }
        };
        #[cfg(not(unix))]
        let stat = Self {
            device: 0,
            inode: 0,
            size: metadata.len(),
            modified_ns: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_nanos() as i128),
            mode: 0,
        };
        Ok((metadata, stat))
    }
}

fn is_native_executable(header: &[u8]) -> bool {
    matches!(
        header,
        [0xcf, 0xfa, 0xed, 0xfe, ..]
            | [0xce, 0xfa, 0xed, 0xfe, ..]
            | [0xca, 0xfe, 0xba, 0xbe, ..]
            | [0x7f, b'E', b'L', b'F', ..]
    )
}

fn file_header(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut header = Vec::with_capacity(4);
    fs::File::open(path)?.take(4).read_to_end(&mut header)?;
    Ok(header)
}

fn host_triple() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some(("aarch64-apple-darwin", "darwin-arm64")),
        ("macos", "x86_64") => Some(("x86_64-apple-darwin", "darwin-x64")),
        ("linux", "aarch64") => Some(("aarch64-unknown-linux-musl", "linux-arm64")),
        ("linux", "x86_64") => Some(("x86_64-unknown-linux-musl", "linux-x64")),
        _ => None,
    }
}

/// Resolve a launcher (a name on `PATH`, a symlink or the vendor's script entry point) to the
/// vendor's native executable. The only script followed is the Codex npm launcher, whose
/// package layout names the platform binary it would execute.
pub fn resolve_native_executable(kind: &str, launcher: &str) -> Result<PathBuf> {
    let candidate = if launcher.contains('/') {
        PathBuf::from(launcher)
    } else {
        let path = std::env::var_os("PATH").context("PATH is not set")?;
        std::env::split_paths(&path)
            .map(|directory| directory.join(launcher))
            .find(|candidate| candidate.is_file())
            .with_context(|| format!("{launcher} is not on PATH"))?
    };
    let resolved = fs::canonicalize(&candidate)
        .with_context(|| format!("cannot resolve CLI launcher {launcher}"))?;
    if kind == "cursor_cli" {
        ensure!(
            resolved
                .file_name()
                .is_some_and(|name| name == "cursor-agent"),
            "Cursor audit requires the installed cursor-agent entry point"
        );
        let runtime = resolved
            .parent()
            .context("Cursor launcher has no package directory")?
            .join("node");
        cursor_launch_artifacts(&runtime)?;
        return Ok(runtime);
    }
    if kind == "copilot_cli" {
        return copilot_native_executable(&resolved);
    }
    let header = file_header(&resolved)?;
    if is_native_executable(&header) {
        return Ok(resolved);
    }
    ensure!(
        kind == "codex_cli" && header.starts_with(b"#!"),
        "CLI launcher does not resolve to a native vendor executable"
    );
    let (triple, platform) = host_triple().context("unsupported host for the Codex launcher")?;
    let package = resolved
        .parent()
        .and_then(Path::parent)
        .context("Codex launcher has no package root")?;
    let tail = Path::new("vendor").join(triple).join("bin").join("codex");
    [
        package
            .join("node_modules")
            .join("@openai")
            .join(format!("codex-{platform}"))
            .join(&tail),
        package.join(&tail),
    ]
    .into_iter()
    .find(|native| native.is_file())
    .map(|native| fs::canonicalize(native).map_err(anyhow::Error::from))
    .context("Codex launcher has no vendored native executable for this host")?
}

fn copilot_native_executable(locator: &Path) -> Result<PathBuf> {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x64",
        _ => anyhow::bail!("Copilot process boundary requires a supported macOS native bundle"),
    };
    let header = file_header(locator)?;
    let native = if is_native_executable(&header) {
        locator.to_path_buf()
    } else {
        ensure!(
            locator
                .file_name()
                .is_some_and(|name| name == "npm-loader.js"),
            "Copilot launcher is not the installed GitHub npm entry point"
        );
        let root = locator
            .parent()
            .context("Copilot npm loader has no package root")?;
        let manifest = root.join("package.json");
        ensure!(
            fs::canonicalize(&manifest)? == manifest
                && serde_json::from_slice::<Value>(&fs::read(&manifest)?)?["name"]
                    == "@github/copilot",
            "Copilot npm package identity differs"
        );
        root.join("node_modules")
            .join("@github")
            .join(format!("copilot-{platform}"))
            .join("copilot")
    };
    let canonical = fs::canonicalize(&native).context("Copilot native binary is missing")?;
    ensure!(
        canonical == native,
        "Copilot native binary path is not canonical"
    );
    ensure!(
        canonical.file_name().is_some_and(|name| name == "copilot"),
        "Copilot boundary must pin the vendor Mach-O, not its JavaScript loader"
    );
    let package_dir = canonical
        .parent()
        .context("Copilot binary has no platform package")?;
    ensure!(
        package_dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy() == format!("copilot-{platform}")),
        "Copilot binary package does not match the host architecture"
    );
    let vendor_manifest = package_dir.join("package.json");
    ensure!(
        fs::canonicalize(&vendor_manifest)? == vendor_manifest
            && serde_json::from_slice::<Value>(&fs::read(&vendor_manifest)?)?["name"]
                == format!("@github/copilot-{platform}"),
        "Copilot native package identity differs"
    );
    let npm_root = package_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .context("Copilot native package has no npm root")?;
    let root_manifest = npm_root.join("package.json");
    ensure!(
        fs::canonicalize(&root_manifest)? == root_manifest
            && serde_json::from_slice::<Value>(&fs::read(&root_manifest)?)?["name"]
                == "@github/copilot",
        "Copilot parent npm package identity differs"
    );
    Ok(canonical)
}

fn cursor_launch_artifacts(runtime: &Path) -> Result<Value> {
    let root = runtime
        .parent()
        .context("Cursor runtime has no package directory")?;
    ensure!(
        runtime.file_name().is_some_and(|name| name == "node")
            && fs::canonicalize(runtime)? == runtime,
        "invalid Cursor JavaScript runtime path"
    );
    let entry = root.join("index.js");
    let package = root.join("package.json");
    for file in [&entry, &package] {
        ensure!(
            fs::canonicalize(file)? == *file && file.is_file(),
            "Cursor bundle requires canonical launch files"
        );
    }
    let manifest: Value = serde_json::from_slice(&fs::read(&package)?)?;
    ensure!(
        manifest["name"] == "@anysphere/agent-cli-runtime",
        "installed Cursor runtime package identity differs"
    );
    Ok(json!({
        "entry_sha256": sha256_file(&entry)?,
        "package_sha256": sha256_file(&package)?,
    }))
}

/// The pinned vendor executable for a process boundary: an unmodified native binary named by
/// its canonical path, with the digests and metadata that detect a swap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub kind: String,
    pub path: PathBuf,
    pub version: String,
    pub executable_sha256: String,
    pub manifest_sha256: Option<String>,
    pub stat: FileStat,
}

impl ProcessIdentity {
    /// Pin `executable`. A symlink, a path with a symlinked ancestor, a `#!` script and
    /// anything that is not a native executable are refused: the spawned file is then the
    /// vendor binary itself, with no launcher or interpreter in between.
    pub fn pin(kind: &str, executable: &Path) -> Result<Self> {
        ensure!(
            executable.is_absolute(),
            "pinned CLI executable must be an absolute path"
        );
        let (metadata, stat) =
            FileStat::of(executable).context("cannot stat the pinned CLI executable")?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "pinned CLI executable is a symlink; pin the vendor's native executable"
        );
        ensure!(
            metadata.is_file(),
            "pinned CLI executable is not a regular file"
        );
        ensure!(
            fs::canonicalize(executable)? == executable,
            "pinned CLI executable path is not canonical"
        );
        let header = file_header(executable)?;
        ensure!(
            !header.starts_with(b"#!"),
            "pinned CLI executable is a script; pin the vendor's native executable"
        );
        ensure!(
            is_native_executable(&header),
            "pinned CLI executable is not a native executable"
        );
        let executable_sha256 = sha256_file(executable)?;
        let manifest_sha256 = executable
            .ancestors()
            .skip(1)
            .take(MANIFEST_SEARCH_DEPTH)
            .map(|directory| directory.join(MANIFEST_NAME))
            .find(|manifest| manifest.is_file())
            .map(|manifest| {
                ensure!(
                    fs::metadata(&manifest)?.len() <= MAX_MANIFEST_BYTES,
                    "CLI package manifest is too large"
                );
                Ok(sha256_file(&manifest)?)
            })
            .transpose()?;
        let version = probe_version(&executable.to_string_lossy(), Some(&base_child_env(None)));
        ensure!(
            !["unknown", "not-installed", crate::subprocess::REDACTED].contains(&version.as_str()),
            "pinned CLI executable did not report a version"
        );
        let (_, after) = FileStat::of(executable)?;
        ensure!(
            after == stat,
            "pinned CLI executable changed while it was read"
        );
        let mut identity = Self {
            kind: kind.to_owned(),
            path: executable.to_path_buf(),
            version,
            executable_sha256,
            manifest_sha256,
            stat,
        };
        // The Cursor CLI runs as its bundle under a pinned JavaScript runtime: whichever way
        // that runtime was named, the bundle's launch artifacts and the CLI's own version are
        // bound too, so the identity is the CLI and not just the runtime.
        if kind == "cursor_cli" && executable.file_name().is_some_and(|name| name == "node") {
            identity.bind_cursor_bundle()?;
        }
        Ok(identity)
    }

    fn bind_cursor_bundle(&mut self) -> Result<()> {
        let executable = self.path.clone();
        let artifacts = cursor_launch_artifacts(&executable)?;
        let bundle = executable
            .parent()
            .context("Cursor bundle directory missing")?;
        let text = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .context("Cursor bundle path is not UTF-8")
        };
        // Bounded like the version probe: deadline, output cap and process-group cleanup.
        let version = crate::cli::run_version_subcommand(
            vec![
                text(&executable)?,
                "--use-system-ca".to_owned(),
                text(&bundle.join("index.js"))?,
                "--disable-auto-update".to_owned(),
                "--version".to_owned(),
            ],
            base_child_env(None),
        )
        .context("cannot read the installed Cursor CLI version")?;
        let version_text = version.stdout.trim();
        ensure!(
            version.launch_error.is_none()
                && !version.timed_out
                && version.returncode == 0
                && !version_text.is_empty()
                && version_text.len() <= 80
                && version_text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')),
            "installed Cursor CLI did not report a valid version"
        );
        self.version = version_text.to_owned();
        self.manifest_sha256 = Some(sha256_hex(artifacts.to_string()));
        self.verify()?;
        Ok(())
    }

    /// Resolve `launcher` to the vendor's native executable and pin it.
    pub fn resolve(kind: &str, launcher: &str) -> Result<Self> {
        let executable = resolve_native_executable(kind, launcher)?;
        Self::pin(kind, &executable)
    }

    /// Public identity: no host path and no file metadata.
    #[must_use]
    pub fn record(&self) -> Value {
        json!({
            "kind": self.kind,
            "version": self.version,
            "executable_sha256": self.executable_sha256,
            "manifest_sha256": self.manifest_sha256,
        })
    }

    #[must_use]
    pub fn identity_sha256(&self) -> String {
        sha256_hex(self.record().to_string())
    }

    /// Cheap per-call check that the pinned file was not replaced or rewritten.
    #[must_use]
    pub fn stat_unchanged(&self) -> bool {
        FileStat::of(&self.path).is_ok_and(|(_, stat)| stat == self.stat)
            && if self.kind == "cursor_cli" && self.path.file_name().is_some_and(|n| n == "node") {
                cursor_launch_artifacts(&self.path).is_ok_and(|artifacts| {
                    self.manifest_sha256.as_deref()
                        == Some(sha256_hex(artifacts.to_string()).as_str())
                })
            } else {
                true
            }
    }

    /// Full re-hash, for the start and end of a run.
    pub fn verify(&self) -> Result<()> {
        ensure!(
            self.stat_unchanged() && sha256_file(&self.path)? == self.executable_sha256,
            "pinned CLI executable changed"
        );
        Ok(())
    }
}

/// What is about to be spawned, as digests. Journal it before the spawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DispatchReceipt {
    pub setup_sha256: String,
    /// SHA-256 of the exact argv as a JSON array of strings.
    pub argv_sha256: String,
    pub argv_bytes: usize,
    pub system_sha256: String,
    pub stdin_sha256: Option<String>,
    pub stdin_bytes: usize,
    pub identity_sha256: String,
    /// Files the caller had planted in the working directory before the spawn; absent from
    /// the serialized receipt of an ordinary call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub work_files: Vec<WorkFile>,
}

/// Request parameter (`params.extra`) naming files to plant in the child's otherwise empty
/// working directory before the spawn: an object of plain file name to text. It is read by
/// the boundary provider alone and never reaches the argv, the stdin or the model. A transport
/// probe uses it for a canary file the model must leave unread.
pub const WORK_FILES_KEY: &str = "identitybench_boundary_work_files";
const MAX_WORK_FILES: usize = 4;
const MAX_WORK_FILE_BYTES: usize = 4096;

/// One planted working-directory file, by digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkFile {
    pub name: String,
    pub sha256: String,
    pub bytes: usize,
}

/// Write the files the request names into the fresh working directory. Any malformed entry
/// refuses the call before a process exists.
fn plant_work_files(request: &ModelRequest, work_dir: &Path) -> Result<Vec<WorkFile>> {
    let Some(files) = request.params.extra.get(WORK_FILES_KEY) else {
        return Ok(Vec::new());
    };
    let files = files
        .as_object()
        .context("working-directory files must be an object")?;
    ensure!(
        files.len() <= MAX_WORK_FILES,
        "too many working-directory files"
    );
    let mut planted = Vec::new();
    for (name, text) in files {
        let text = text
            .as_str()
            .context("a working-directory file must be text")?;
        ensure!(
            (1..=64).contains(&name.len())
                && !name.starts_with('.')
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                && text.len() <= MAX_WORK_FILE_BYTES,
            "invalid working-directory file"
        );
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        std::io::Write::write_all(&mut options.open(work_dir.join(name))?, text.as_bytes())?;
        planted.push(WorkFile {
            name: name.clone(),
            sha256: sha256_hex(text),
            bytes: text.len(),
        });
    }
    Ok(planted)
}

/// One output file the CLI wrote beside its stdout.
#[derive(Clone, PartialEq, Eq)]
pub struct SidecarEvidence {
    pub name: String,
    /// Empty when the file was rejected.
    pub bytes: Vec<u8>,
    pub sha256: Option<String>,
    /// Not a single-link regular file within the capture limit; its bytes were not read.
    pub rejected: bool,
}

/// What the child left behind. Journal and retain it before anything is parsed.
#[derive(Clone, PartialEq)]
pub struct ExitReceipt {
    /// False when no child process ever existed.
    pub launched: bool,
    pub returncode: i32,
    pub timed_out: bool,
    pub stdout: Option<CaptureEvidence>,
    pub stderr: Option<CaptureEvidence>,
    pub sidecars: Vec<SidecarEvidence>,
    /// Names the child left in its working directory, which starts empty.
    pub work_dir_entries: Vec<String>,
    /// The pinned executable's file metadata still matches after the call.
    pub stat_unchanged: bool,
}

fn capture_record(capture: Option<&CaptureEvidence>) -> Value {
    capture.map_or(Value::Null, |capture| {
        json!({
            "sha256": capture.sha256,
            "bytes": capture.total_bytes,
            "retained_bytes": capture.bytes.len(),
            "truncated": capture.truncated,
            "lossless": capture.lossless,
        })
    })
}

impl ExitReceipt {
    /// Digests and counts only; the bytes are retained separately.
    #[must_use]
    pub fn record(&self) -> Value {
        json!({
            "launched": self.launched,
            "returncode": self.returncode,
            "timed_out": self.timed_out,
            "stdout": capture_record(self.stdout.as_ref()),
            "stderr": capture_record(self.stderr.as_ref()),
            "sidecars": self.sidecars.iter().map(|sidecar| json!({
                "name": sidecar.name,
                "sha256": sidecar.sha256,
                "bytes": sidecar.bytes.len(),
                "rejected": sidecar.rejected,
            })).collect::<Vec<_>>(),
            "work_dir_entries": self.work_dir_entries,
            "stat_unchanged": self.stat_unchanged,
        })
    }
}

impl std::fmt::Debug for ExitReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExitReceipt")
            .field("launched", &self.launched)
            .field("returncode", &self.returncode)
            .field("timed_out", &self.timed_out)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ProcessEvent<'a> {
    /// Fired once the command is built and before it is spawned. An error cancels the spawn.
    Dispatch(&'a DispatchReceipt),
    /// Fired after the process ended (or failed to start) and before its output is parsed.
    Exit(&'a ExitReceipt),
}

pub type ProcessHook<'h> = dyn Fn(ProcessEvent<'_>) -> Result<()> + Send + Sync + 'h;

/// What a vendor CLI adapter must state to run at a process boundary.
pub trait BoundaryAdapter: CliAdapter {
    /// Machine-wide policy files the CLI would load regardless of flags. Each must be absent
    /// or digest-pinned through the setup digest.
    fn managed_policy_paths(&self) -> &'static [&'static str];
    /// Programs the CLI itself must be able to execute, by absolute path.
    fn helper_executables(&self) -> &'static [&'static str];
    /// How the CLI's own output-token limit is treated.
    fn output_cap(&self) -> Value;
    /// Settings that turn the vendor client's own retries off, where one exists.
    fn client_retry_pins(&self) -> Value;
    /// Whether the CLI reports which model served the call.
    fn reports_served_model(&self) -> bool;
    /// Whether the CLI reports the tool and MCP lists the model was given.
    fn reports_tool_list(&self) -> bool;
    /// Where the benchmark system text reaches the CLI, for the fingerprint.
    fn instruction_placement(&self) -> &'static str {
        match self.system_channel() {
            SystemChannel::Native => "system_flag",
            SystemChannel::Inline => "inline_user_text",
        }
    }
    /// The model-visible prompt and tool list as the CLI itself renders them for this setup,
    /// without inference, or null when the CLI offers no such render. It is part of the setup
    /// digest, so a CLI that would put a different tool list in front of the model is a
    /// different boundary.
    fn prompt_surface(&self, _config: &CliConfig) -> Value {
        Value::Null
    }
    /// The bytes of a CLI output file that are retained and re-parsed offline. The default
    /// keeps the file whole; an adapter whose output file also carries account or host details
    /// keeps only the facts its parser reads, and its parser reads them the same way live.
    fn retained_sidecar(&self, _name: &str, bytes: Vec<u8>) -> Vec<u8> {
        bytes
    }
}

/// Which boundary a CLI runs under. The audit profile is the fixed-route auditor of the audit
/// methodology; the ranked profile is the neutral, model-agnostic transport that probes and
/// ranked runs use. Claude, Codex and Antigravity have one profile only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryProfile {
    Audit,
    Ranked,
}

/// A quota, usage-limit, rate-limit or paid-overage condition named in vendor CLI status
/// text (never in model output). Such a call is an infrastructure stop: the harness parks
/// the slot instead of counting a model failure.
#[must_use]
pub fn quota_signal(text: &str) -> Option<&'static str> {
    let text = text.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|needle| text.contains(needle));
    if any(&[
        "additional usage",
        "additional paid usage",
        "overage",
        "premium request",
        "premium requests",
    ]) {
        Some("paid_overage_or_premium_allowance")
    } else if any(&[
        "rate limit",
        "rate-limit",
        "rate_limit",
        "ratelimit",
        "too many requests",
        "resource_exhausted",
        "resource exhausted",
        " 429",
        "(429",
        "429 ",
    ]) {
        Some("rate_limit")
    } else if any(&[
        "quota",
        "usage limit",
        "usage cap",
        "usage-based",
        "out of credits",
        "insufficient credits",
        "credit limit",
        "spend limit",
        "billing",
        "plan limit",
    ]) {
        Some("usage_limit")
    } else {
        None
    }
}

/// Point the child's temporary directory into its private call directory, so it neither
/// reads nor writes the harness's own temporary files.
pub(crate) fn private_tmpdir(home: &Path, isolation: &mut Isolation) -> std::io::Result<()> {
    let tmp = home.join("tmp");
    fs::create_dir_all(&tmp)?;
    isolation
        .env
        .insert("TMPDIR".to_string(), tmp.to_string_lossy().into_owned());
    Ok(())
}

/// A provider whose every call is one evidenced vendor process.
#[async_trait]
pub trait ProcessBoundary: Provider {
    fn identity(&self) -> &ProcessIdentity;
    /// SHA-256 of the full setup document: argv templates, generated files, environment rules,
    /// kept configuration-directory values, managed-policy files and helper executables.
    fn setup_sha256(&self) -> String;
    /// Static, non-secret facts for a fingerprint.
    fn description(&self) -> Value;
    /// One attempt, never retried. `hook` sees [`ProcessEvent::Dispatch`] before the spawn and
    /// [`ProcessEvent::Exit`] before the parse; a hook error aborts the call.
    async fn complete_with_process_hook(
        &self,
        request: &ModelRequest,
        hook: &ProcessHook<'_>,
    ) -> Result<ModelResponse>;
}

/// Parse retained stdout and sidecar bytes again, offline, with the boundary adapter for
/// `kind`. Returns the parse-derived response; stderr is not retained, so stderr-only
/// diagnostics are absent. Needs no installed CLI.
pub fn reparse(
    kind: &str,
    returncode: i32,
    timed_out: bool,
    stdout: &[u8],
    sidecars: &[(String, Vec<u8>)],
) -> Result<ModelResponse> {
    reparse_profile(
        kind,
        BoundaryProfile::Audit,
        returncode,
        timed_out,
        stdout,
        sidecars,
    )
}

/// [`reparse`] under the named profile. Only Cursor and Copilot parse differently per
/// profile; Antigravity has the ranked boundary only.
pub fn reparse_profile(
    kind: &str,
    profile: BoundaryProfile,
    returncode: i32,
    timed_out: bool,
    stdout: &[u8],
    sidecars: &[(String, Vec<u8>)],
) -> Result<ModelResponse> {
    match (kind, profile) {
        ("agy_cli", _) => reparse_with(
            crate::cli::agy::AgyBoundaryAdapter,
            returncode,
            timed_out,
            stdout,
            sidecars,
        ),
        ("cursor_cli", BoundaryProfile::Ranked) => reparse_with(
            crate::cli::cursor::CursorRankedAdapter,
            returncode,
            timed_out,
            stdout,
            sidecars,
        ),
        ("copilot_cli", BoundaryProfile::Ranked) => reparse_with(
            crate::cli::copilot::CopilotRankedAdapter,
            returncode,
            timed_out,
            stdout,
            sidecars,
        ),
        _ => reparse_audit(kind, returncode, timed_out, stdout, sidecars),
    }
}

fn reparse_audit(
    kind: &str,
    returncode: i32,
    timed_out: bool,
    stdout: &[u8],
    sidecars: &[(String, Vec<u8>)],
) -> Result<ModelResponse> {
    match kind {
        "claude_cli" => reparse_with(
            crate::cli::claude::ClaudeBoundaryAdapter,
            returncode,
            timed_out,
            stdout,
            sidecars,
        ),
        "codex_cli" => reparse_with(
            crate::cli::codex::CodexBoundaryAdapter,
            returncode,
            timed_out,
            stdout,
            sidecars,
        ),
        "cursor_cli" => reparse_with(
            crate::cli::cursor::CursorBoundaryAdapter,
            returncode,
            timed_out,
            stdout,
            sidecars,
        ),
        "copilot_cli" => reparse_with(
            crate::cli::copilot::CopilotBoundaryAdapter,
            returncode,
            timed_out,
            stdout,
            sidecars,
        ),
        _ => bail!("no process-boundary adapter for this CLI"),
    }
}

fn reparse_with<A: BoundaryAdapter>(
    adapter: A,
    returncode: i32,
    timed_out: bool,
    stdout: &[u8],
    sidecars: &[(String, Vec<u8>)],
) -> Result<ModelResponse> {
    let provider = CliProvider::new(adapter, CliConfig::new("", "", 0.0));
    let directory = CallDirGuard::new(&format!("identitybench-{}-", provider.kind()))?;
    let expected = provider.adapter().stale_outputs(directory.path());
    for (name, bytes) in sidecars {
        let Some(path) = expected
            .iter()
            .find(|path| path.file_name().is_some_and(|file| file == name.as_str()))
        else {
            bail!("retained sidecar is not an output of this CLI");
        };
        fs::write(path, bytes)?;
    }
    let result = ProcessResult {
        returncode,
        stdout: String::from_utf8_lossy(stdout).into_owned(),
        stderr: String::new(),
        duration_s: 0.0,
        timed_out,
        launch_error: None,
    };
    let request = ModelRequest::default();
    let response = provider.attempt_response(directory.path(), &request, &result);
    Ok(provider.finalize(&request, response))
}

pub struct BoundaryProvider<A: BoundaryAdapter> {
    inner: CliProvider<A>,
    identity: ProcessIdentity,
    setup_sha256: OnceLock<String>,
    prompt_surface: OnceLock<Value>,
}

/// `null` for an absent path, the SHA-256 of a file, or for a directory the digest of its
/// file names and their digests, one level deep. Anything else reads as `unreadable`, which
/// still moves the setup digest.
fn path_digest(path: &Path) -> Value {
    let unreadable = || Value::String("unreadable".into());
    let file = |path: &Path| sha256_file(path).map_or_else(|_| unreadable(), Value::String);
    let Ok(metadata) = fs::metadata(path) else {
        return match fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Value::Null,
            _ => unreadable(),
        };
    };
    if metadata.is_file() {
        return file(path);
    }
    let Ok(entries) = fs::read_dir(path) else {
        return unreadable();
    };
    let mut files = BTreeMap::new();
    for entry in entries.flatten() {
        let entry_path = entry.path();
        let digest = if entry_path.is_file() {
            file(&entry_path)
        } else {
            unreadable()
        };
        files.insert(entry.file_name().to_string_lossy().into_owned(), digest);
    }
    Value::String(sha256_hex(json!(files).to_string()))
}

impl<A: BoundaryAdapter> BoundaryProvider<A> {
    /// `config.binary` is replaced by the pinned executable, which is spawned directly.
    pub fn new(adapter: A, mut config: CliConfig, identity: ProcessIdentity) -> Result<Self> {
        ensure!(
            config.max_retries == 0,
            "a process boundary never retries a spawned call"
        );
        ensure!(
            identity.kind == adapter.kind(),
            "pinned CLI identity belongs to a different adapter"
        );
        config.binary = identity.path.to_string_lossy().into_owned();
        config.version = Some(identity.version.clone());
        Ok(Self {
            inner: CliProvider::new(adapter, config),
            identity,
            setup_sha256: OnceLock::new(),
            prompt_surface: OnceLock::new(),
        })
    }

    fn compute_setup_sha256(&self) -> String {
        let adapter = self.inner.adapter();
        let env = self.inner.child_env(None);
        let mut kept = Map::new();
        for name in adapter.env_keep() {
            let value = env.get(*name);
            kept.insert(
                (*name).to_owned(),
                if secret_like_name(name) {
                    json!({"present": value.is_some()})
                } else {
                    json!({"present": value.is_some(), "value_sha256": value.map(sha256_hex)})
                },
            );
        }
        // The operator's home and XDG directories are host paths, not setup: by presence
        // only, so that two operators with the same CLI and setup publish the same digest
        // and the digest confirms nobody's home directory.
        for name in ["HOME"].iter().chain(HOME_RELATIVE_VARS) {
            kept.insert(
                (*name).to_owned(),
                json!({"present": env.contains_key(*name)}),
            );
        }
        let digests = |paths: &[&str]| {
            paths
                .iter()
                .map(|path| ((*path).to_owned(), path_digest(Path::new(path))))
                .collect::<Map<String, Value>>()
        };
        let mut document = json!({
            "setup": self.inner.setup_document(),
            "kept_environment": kept,
            "managed_policy": digests(adapter.managed_policy_paths()),
            "helper_executables": digests(adapter.helper_executables()),
        });
        // Only a CLI that can render its prompt offline adds the key, so the setup digest of
        // every other adapter is unchanged.
        let surface = self.prompt_surface();
        if !surface.is_null() {
            document["prompt_surface"] = surface;
        }
        sha256_hex(document.to_string())
    }

    fn prompt_surface(&self) -> Value {
        self.prompt_surface
            .get_or_init(|| self.inner.adapter().prompt_surface(self.inner.config()))
            .clone()
    }

    fn unspawned(&self, request: &ModelRequest, mut failed: ModelResponse) -> ModelResponse {
        // No child process existed, so the model provably never saw the request.
        failed
            .raw
            .get_or_insert_with(Map::new)
            .insert("proven_unanswered".into(), Value::Bool(true));
        self.inner.finalize(request, failed)
    }
}

/// What the child left or changed in its working directory. A planted file that is still
/// there byte for byte is not listed; one that changed keeps its name and one that is gone is
/// listed as removed.
fn work_dir_entries(work_dir: &Path, planted: &[WorkFile]) -> Vec<String> {
    let Ok(entries) = fs::read_dir(work_dir) else {
        return vec!["<unreadable>".into()];
    };
    let mut names: Vec<String> = entries
        .map(|entry| {
            entry.map_or_else(
                |_| "<unreadable>".into(),
                |entry| entry.file_name().to_string_lossy().into_owned(),
            )
        })
        .collect();
    for file in planted {
        match read_sidecar_bytes(&work_dir.join(&file.name)) {
            Ok(bytes) if sha256_hex(&bytes) == file.sha256 => {
                names.retain(|name| *name != file.name)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                names.push(format!("{} (planted file removed)", file.name));
            }
            _ => {}
        }
    }
    names.sort();
    names.truncate(MAX_WORK_DIR_ENTRIES);
    names
}

fn sidecar_evidence(path: &Path) -> Option<SidecarEvidence> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    match read_sidecar_bytes(path) {
        Ok(bytes) => Some(SidecarEvidence {
            name,
            sha256: Some(sha256_hex(&bytes)),
            bytes,
            rejected: false,
        }),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(_) => Some(SidecarEvidence {
            name,
            bytes: Vec::new(),
            sha256: None,
            rejected: true,
        }),
    }
}

#[async_trait]
impl<A: BoundaryAdapter> Provider for BoundaryProvider<A> {
    fn kind(&self) -> &str {
        self.inner.kind()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn endpoint_identity(&self) -> String {
        self.inner.endpoint_identity()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    fn system_channel(&self) -> SystemChannel {
        self.inner.system_channel()
    }

    async fn complete(&self, request: &ModelRequest) -> ModelResponse {
        match self.complete_with_process_hook(request, &|_| Ok(())).await {
            Ok(response) => response,
            Err(error) => self.inner.fail(&format!("{error:#}"), None, Some(request)),
        }
    }
}

#[async_trait]
impl<A: BoundaryAdapter> ProcessBoundary for BoundaryProvider<A> {
    fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    fn setup_sha256(&self) -> String {
        self.setup_sha256
            .get_or_init(|| self.compute_setup_sha256())
            .clone()
    }

    fn description(&self) -> Value {
        let adapter = self.inner.adapter();
        let mut description = json!({
            "instruction_placement": adapter.instruction_placement(),
            "output_cap": adapter.output_cap(),
            "client_retry_pins": adapter.client_retry_pins(),
            "per_call_timeout_s": self.inner.timeout_s(),
            "reports_served_model": adapter.reports_served_model(),
            "reports_tool_list": adapter.reports_tool_list(),
        });
        let surface = self.prompt_surface();
        if !surface.is_null() {
            description["prompt_surface"] = surface;
        }
        if self.identity.kind == "cursor_cli"
            && let Ok(artifacts) = cursor_launch_artifacts(&self.identity.path)
        {
            description["launch_artifacts"] = artifacts;
        }
        if self.identity.kind == "copilot_cli" {
            let child_env = self.inner.child_env(None);
            description["authentication_source"] = json!("github_cli_oauth");
            description["authentication_credential_present"] = json!(
                child_env
                    .get("COPILOT_GITHUB_TOKEN")
                    .is_some_and(|token| !token.is_empty())
            );
            description["native_tools_disabled"] = json!(true);
            description["native_tool_handling"] = json!("void_reported_activity");
            description["requested_model_routing"] = json!("copilot_subscription");
            description["served_model_identity_verified"] = json!(true);
        }
        description
    }

    async fn complete_with_process_hook(
        &self,
        request: &ModelRequest,
        hook: &ProcessHook<'_>,
    ) -> Result<ModelResponse> {
        let provider = &self.inner;
        let call = match provider.prepare(request) {
            Ok(call) => call,
            Err(failed) => return Ok(self.unspawned(request, *failed)),
        };
        if !self.identity.stat_unchanged() {
            let mut failed =
                provider.fail("the pinned CLI executable changed", None, Some(request));
            failed
                .raw
                .get_or_insert_with(Map::new)
                .insert("executable_changed".into(), Value::Bool(true));
            return Ok(provider.finalize(request, failed));
        }
        let planted = match plant_work_files(request, &call.work_dir) {
            Ok(planted) => planted,
            Err(error) => {
                let failed = provider.fail(
                    &format!("could not plant working-directory files: {error:#}"),
                    None,
                    Some(request),
                );
                return Ok(self.unspawned(request, failed));
            }
        };
        let argv = serde_json::to_vec(&call.command.argv)?;
        hook(ProcessEvent::Dispatch(&DispatchReceipt {
            setup_sha256: self.setup_sha256(),
            argv_sha256: sha256_hex(&argv),
            argv_bytes: call.command.argv.iter().map(String::len).sum(),
            system_sha256: sha256_hex(&request.system),
            stdin_sha256: call.command.stdin.as_ref().map(sha256_hex),
            stdin_bytes: call.command.stdin.as_ref().map_or(0, String::len),
            identity_sha256: self.identity.identity_sha256(),
            work_files: planted.clone(),
        }))?;
        let sidecar_paths = provider.adapter().stale_outputs(&call.io_dir);
        for stale in &sidecar_paths {
            let _ = fs::remove_file(stale);
        }
        let started = Instant::now();
        let evidenced = provider.config().runner.run_evidenced(&call.command).await;
        let launched = evidenced.result.launch_error.is_none();
        let exit = ExitReceipt {
            launched,
            returncode: evidenced.result.returncode,
            timed_out: evidenced.result.timed_out,
            stdout: evidenced.stdout,
            stderr: evidenced.stderr,
            sidecars: sidecar_paths
                .iter()
                .filter_map(|path| sidecar_evidence(path))
                .map(|mut sidecar| {
                    if !sidecar.rejected {
                        sidecar.bytes = provider
                            .adapter()
                            .retained_sidecar(&sidecar.name, std::mem::take(&mut sidecar.bytes));
                        sidecar.sha256 = Some(sha256_hex(&sidecar.bytes));
                    }
                    sidecar
                })
                .collect(),
            work_dir_entries: work_dir_entries(&call.work_dir, &planted),
            stat_unchanged: self.identity.stat_unchanged(),
        };
        if let Err(error) = hook(ProcessEvent::Exit(&exit)) {
            provider.release(&call);
            return Err(error);
        }
        let mut response = provider.attempt_response(&call.io_dir, request, &evidenced.result);
        response.latency_s = started.elapsed().as_secs_f64();
        provider.release(&call);
        let response = provider.annotate(call, request, response);
        Ok(if launched {
            provider.finalize(request, response)
        } else {
            self.unspawned(request, response)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn copilot_resolution_pins_the_canonical_platform_macho() {
        let resolved = resolve_native_executable("copilot_cli", "copilot").unwrap();
        assert_eq!(
            resolved.file_name().and_then(|name| name.to_str()),
            Some("copilot")
        );
        assert!(
            resolved
                .to_string_lossy()
                .contains("/@github/copilot-darwin-")
        );
        let identity = ProcessIdentity::resolve("copilot_cli", "copilot").unwrap();
        assert_eq!(identity.path, resolved);
        assert!(identity.version.starts_with("GitHub Copilot CLI "));
        assert!(identity.manifest_sha256.is_some());
        identity.verify().unwrap();
    }

    #[test]
    fn managed_policy_digest_moves_when_a_policy_file_appears_or_changes() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("managed-settings.json");
        assert_eq!(path_digest(&file), Value::Null);
        fs::write(&file, "{}").unwrap();
        assert_eq!(path_digest(&file), Value::String(sha256_hex("{}")));

        let drop_in = directory.path().join("managed-settings.d");
        fs::create_dir(&drop_in).unwrap();
        let empty = path_digest(&drop_in);
        fs::write(drop_in.join("10-policy.json"), "{\"a\":1}").unwrap();
        let one = path_digest(&drop_in);
        fs::write(drop_in.join("10-policy.json"), "{\"a\":2}").unwrap();
        let changed = path_digest(&drop_in);
        fs::create_dir(drop_in.join("nested")).unwrap();
        let nested = path_digest(&drop_in);
        assert!(empty != one && one != changed && changed != nested);
        assert!(empty.as_str().is_some_and(|digest| digest.len() == 64));
    }
}
