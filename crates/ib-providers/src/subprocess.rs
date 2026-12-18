//! Subprocess plumbing for subscription-CLI providers.
//!
//! Everything a CLI provider does with the OS goes through [`ProcessRunner`]. Production uses
//! [`run_command`]; tests inject a fake runner or point at mock scripts in a temp dir.
//!
//! [`run_command`] never errors for process-level failures: a missing binary, crash, or timeout
//! comes back as a [`ProcessResult`] that the provider converts into [`ModelResponse::error`].
//! Captured stdout/stderr are capped at [`MAX_CAPTURE_BYTES`] per stream with [`TRUNCATION_MARKER`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use regex::{Regex, RegexBuilder};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command as TokioCommand};
use url::Url;

pub const DEFAULT_RETRY_BASE_DELAY_S: f64 = 2.0;
pub const MAX_CAPTURE_BYTES: usize = 16 * 1024 * 1024;
pub const TRUNCATION_MARKER: &str = "\n[identitybench: output truncated at 16 MiB]";
const READ_CHUNK: usize = 64 * 1024;

pub const REDACTED: &str = "<redacted>";
const LOCAL_HOSTS: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "127.0.0.1",
    "::1",
    "0.0.0.0",
];
const MIN_SECRET_CHARS: usize = 8;
const MIN_HOST_CHARS: usize = 4;

static TRANSIENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)rate[ _-]?limit|too many requests|\b429\b|overloaded|at capacity|\b529\b|\b50[234]\b|temporarily unavailable|service unavailable|bad gateway|gateway timeout|stream idle timeout|context deadline exceeded|ECONNRESET|ECONNREFUSED|ETIMEDOUT|ENOTFOUND|EAI_AGAIN|socket hang up|fetch failed|network error|connection (?:reset|refused|error|closed|aborted)",
    )
    .expect("valid transient regex")
});

static AUTH_FAILURE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b401\b|unauthori[sz]ed|authentication_error|(?:wrong|invalid|incorrect) api key|not logged in|please (?:log ?in|run /login)",
    )
    .expect("valid auth failure regex")
});

static SECRET_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIALS?|_URL|_ENDPOINT|_HOST|_AUTH|_BASE|_PAT|_PASSWD|_COOKIE|_SESSION|_JWT|_PROXY|_ADDR|_URI|_DSN)$|(?:^|_)(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIALS?)(?:_|$)",
    )
    .expect("valid secret name regex")
});

/// Whether an environment variable name reads as a credential or endpoint, whose value must
/// never be recorded or digested.
pub(crate) fn secret_like_name(name: &str) -> bool {
    SECRET_NAME_RE.is_match(name)
}

/// Vendor key formats that are unambiguous wherever they appear: they are always redacted.
static SECRET_FORMAT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:sk|xai|pk)-[A-Za-z0-9_\-]{12,}|\b(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]{20,}|\bxox[a-zA-Z]-[A-Za-z0-9-]{10,}|\bAIza[0-9A-Za-z_-]{30,}|\bya29\.[0-9A-Za-z_-]{20,}|\bAKIA[0-9A-Z]{16}\b|\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    )
    .expect("valid secret format regex")
});

/// Credential syntaxes whose trailing token is redacted only when it is credential-shaped
/// ([`credential_token`]): `Bearer <token>`, `Authorization: Basic <base64>` and
/// `x-api-key: <key>`. Ordinary prose such as "bearer authentication" stays intact.
static SECRET_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i:Bearer)\s+(?P<bearer>[A-Za-z0-9._\-~+/=]+)|(?i:Authorization:\s*Basic)\s+(?P<basic>[A-Za-z0-9+/=]+)|(?i:x-api-key:)\s*(?P<xkey>[^\s\x22',;]+)",
    )
    .expect("valid secret scheme regex")
});

static URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([A-Za-z][A-Za-z0-9+.-]*:)(//|(?:\\/){2})([^\s/\\?"'<>]+)([^\s"'<>]*)"#)
        .expect("valid url regex")
});

static QUERY_VALUE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([?&][^=&\s?#]+=)[^&\s#"']*"#).expect("valid query regex"));

static RECEIPT_SECRET_QUERY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)([?&](?:access[_-]?token|refresh[_-]?token|id[_-]?token|api[_-]?key|client[_-]?secret|authorization|auth|credential|password|passwd|secret|token|key|cookie|session)=)[^&#\s"'<>]*"#,
    )
    .expect("valid receipt secret query regex")
});

/// A header-shaped candidate. The value is redacted only when [`header_value_is_credential`]
/// finds credential syntax in it, so "The authorization: quarry-worker-2's read" stays prose.
static RECEIPT_SECRET_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(\b(?P<name>authorization|proxy-authorization|www-authenticate|proxy-authenticate|api-key|x-api-key|x-goog-api-key|anthropic-api-key|cookie|set-cookie)\s*:\s*)(?P<value>[^\r\n,;"'<>]+)"#,
    )
    .expect("valid receipt secret header regex")
});

/// RFC 9110 authentication schemes in use; the token after one of them is the credential.
const AUTH_SCHEMES: &[&str] = &[
    "bearer",
    "basic",
    "token",
    "digest",
    "negotiate",
    "ntlm",
    "oauth",
    "apikey",
    "api-key",
    "hmac",
    "signature",
    "aws4-hmac-sha256",
];
/// The minimum token length after an explicit `Bearer` (unchanged from the former pattern).
const MIN_BEARER_CHARS: usize = 12;
/// The minimum alphanumeric length of a bare header value without an authentication scheme.
const MIN_BARE_HEADER_SECRET_CHARS: usize = 16;
/// Longer single-case alphabetic runs are not treated as words.
const MAX_WORD_CHARS: usize = 24;

/// Whether `segment` reads as one natural-language word or identifier part: lowercase,
/// uppercase or capitalized ASCII letters only, of ordinary length.
fn prose_word(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_WORD_CHARS {
        return false;
    }
    let rest = &bytes[1..];
    bytes.iter().all(u8::is_ascii_lowercase)
        || bytes.iter().all(u8::is_ascii_uppercase)
        || (bytes[0].is_ascii_uppercase() && rest.iter().all(u8::is_ascii_lowercase))
}

/// Whether `token` is a credential-shaped value rather than prose: at least `min_chars` long,
/// with some alphanumeric content, and not composed only of ordinary words joined by
/// punctuation ("authentication", "issuer/audience/expiry/scope", "resource_metadata=").
/// Digits, mixed-case runs or long opaque runs make a token credential-shaped.
fn credential_token(token: &str, min_chars: usize) -> bool {
    if token.chars().count() < min_chars {
        return false;
    }
    let mut segments = token
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|segment| !segment.is_empty())
        .peekable();
    segments.peek().is_some() && !segments.all(prose_word)
}

/// A bare header value without an authentication scheme is a credential only when it is an
/// opaque high-entropy string: long, mixing letters and digits, with frequent character-class
/// changes (random keys and hex digests do; "quarry-worker-2" or "maintenance-2026" do not).
fn opaque_secret(token: &str) -> bool {
    let class = |b: u8| match b {
        b'a'..=b'z' => 0u8,
        b'A'..=b'Z' => 1,
        _ => 2,
    };
    let alnum: Vec<u8> = token.bytes().filter(u8::is_ascii_alphanumeric).collect();
    let transitions = alnum
        .windows(2)
        .filter(|pair| class(pair[0]) != class(pair[1]))
        .count();
    alnum.len() >= MIN_BARE_HEADER_SECRET_CHARS
        && alnum.iter().any(u8::is_ascii_digit)
        && alnum.iter().any(u8::is_ascii_alphabetic)
        && transitions * 4 >= alnum.len()
        && credential_token(token, MIN_BARE_HEADER_SECRET_CHARS)
}

/// Whether `after` (the text following a token) makes the token an English possessive
/// ("quarry-worker-2's"), which a credential never is.
fn possessive_follows(after: &str) -> bool {
    let mut chars = after.chars();
    matches!(chars.next(), Some('\'' | '\u{2019}'))
        && matches!(chars.next(), Some('s' | 'S'))
        && !chars.next().is_some_and(|c| c.is_alphanumeric())
}

/// The leading run of credential characters (RFC 9110 token68 plus `=` padding) in `text`.
fn leading_token(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || "-._~+/=".contains(c)))
        .unwrap_or(text.len());
    &text[..end]
}

/// Whether a header-shaped `value` (as captured by [`RECEIPT_SECRET_HEADER_RE`]) carries
/// credential syntax for header `name`. `after` is the text following the captured value.
fn header_value_is_credential(name: &str, value: &str, after: &str) -> bool {
    let value = value.trim_start();
    let token_is_last = |token: &str, rest: &str| {
        let tail = &rest[token.len()..];
        // The token ends the captured value: the possessive check looks past the capture.
        let following = if tail.is_empty() { after } else { tail };
        !possessive_follows(following)
    };
    match name.to_ascii_lowercase().as_str() {
        "authorization" | "proxy-authorization" | "www-authenticate" | "proxy-authenticate" => {
            let scheme_end = value
                .find(|c: char| c.is_whitespace())
                .unwrap_or(value.len());
            let (scheme, rest) = value.split_at(scheme_end);
            if AUTH_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
                let rest = rest.trim_start();
                let token = leading_token(rest);
                credential_token(token, MIN_SECRET_CHARS) && token_is_last(token, rest)
            } else {
                let token = leading_token(value);
                opaque_secret(token) && token_is_last(token, value)
            }
        }
        "cookie" | "set-cookie" => value
            .split_once('=')
            .map(|(_, cookie)| leading_token(cookie))
            .is_some_and(|token| credential_token(token, MIN_SECRET_CHARS)),
        _ => {
            // Key headers: the whole first word is the key, whatever characters it uses.
            let end = value
                .find(|c: char| c.is_whitespace())
                .unwrap_or(value.len());
            let token = &value[..end];
            credential_token(token, MIN_SECRET_CHARS) && token_is_last(token, value)
        }
    }
}

/// Redact header-shaped credentials in `text`, leaving header-like prose unchanged.
fn redact_secret_headers(text: &str) -> String {
    RECEIPT_SECRET_HEADER_RE
        .replace_all(text, |caps: &regex::Captures<'_>| {
            let whole = caps.get(0).expect("full match");
            let value = caps.name("value").expect("header value");
            if header_value_is_credential(&caps["name"], value.as_str(), &text[whole.end()..]) {
                format!("{}{REDACTED}", &caps[1])
            } else {
                whole.as_str().to_owned()
            }
        })
        .into_owned()
}

/// Redact unambiguous vendor key formats, then credential-shaped tokens after explicit
/// credential syntax. Deterministic: depends only on `text`.
fn redact_secret_values(text: &str) -> String {
    let current = SECRET_FORMAT_RE.replace_all(text, REDACTED).into_owned();
    SECRET_SCHEME_RE
        .replace_all(&current, |caps: &regex::Captures<'_>| {
            let whole = caps.get(0).expect("full match");
            let after = &current[whole.end()..];
            let credential = if let Some(token) = caps.name("bearer") {
                credential_token(token.as_str(), MIN_BEARER_CHARS)
            } else if let Some(token) = caps.name("basic") {
                credential_token(token.as_str(), MIN_SECRET_CHARS)
            } else {
                caps.name("xkey")
                    .is_some_and(|token| credential_token(token.as_str(), MIN_SECRET_CHARS))
            };
            if credential && !possessive_follows(after) {
                REDACTED.to_owned()
            } else {
                whole.as_str().to_owned()
            }
        })
        .into_owned()
}

static RECEIPT_URI_USERINFO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([a-z][a-z0-9+.-]*:)(//|(?:\\/){2})[^/@\s"'<>]+@"#)
        .expect("valid receipt URI userinfo regex")
});

static HOME_USER_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(/(?:Users|home)/)[^/\s"'<>:,)]+"#).expect("valid user path regex")
});

/// JSON spellings that only the generic diagnostic redactor ([`redact`]) handles. Receipt
/// text keeps its own narrower rules, so model-authored prose and policy JSON are unchanged.
///
/// A vendor key directly after a JSON string escape (`\n`, `\t`, …): the escape letter is a
/// word character, so the `\b` in [`SECRET_FORMAT_RE`] does not see the key start.
static GENERIC_ESCAPED_SECRET_FORMAT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(\\[nrtbf])(?:(?:sk|xai|pk)-[A-Za-z0-9_\-]{12,}|(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]{20,}|xox[a-zA-Z]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{30,}|ya29\.[0-9A-Za-z_-]{20,}|AKIA[0-9A-Z]{16}\b|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,})",
    )
    .expect("valid escaped secret format regex")
});

/// A quoted credential header or token member with a quoted value, as in a JSON or JS object
/// dump. The value is redacted only when it is credential-shaped ([`credential_token`]).
static GENERIC_QUOTED_SECRET_MEMBER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(["'](?:authorization|proxy-authorization|api-key|x-api-key|x-goog-api-key|anthropic-api-key|cookie|set-cookie|access_token|refresh_token|id_token|client_secret|api_key|apikey)["']\s*:\s*["'])(?P<value>[^"'\r\n]+)"#,
    )
    .expect("valid quoted secret member regex")
});

/// `/Users/<name>` or `/home/<name>` with JSON-escaped slashes.
static GENERIC_ESCAPED_HOME_USER_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(\\/(?:Users|home)\\/)[^/\\\s"'<>:,)]+"#).expect("valid escaped user path regex")
});

fn redact_generic_json_spellings(text: &str) -> String {
    let current = GENERIC_ESCAPED_SECRET_FORMAT_RE
        .replace_all(text, format!("${{1}}{REDACTED}"))
        .into_owned();
    let current = GENERIC_QUOTED_SECRET_MEMBER_RE
        .replace_all(&current, |caps: &regex::Captures<'_>| {
            if credential_token(&caps["value"], MIN_SECRET_CHARS) {
                format!("{}{REDACTED}", &caps[1])
            } else {
                caps[0].to_owned()
            }
        })
        .into_owned();
    GENERIC_ESCAPED_HOME_USER_PATH_RE
        .replace_all(&current, format!("${{1}}{REDACTED}"))
        .into_owned()
}

#[derive(Clone, PartialEq)]
pub struct Command {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub timeout_s: f64,
    pub stdin: Option<String>,
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Command").finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq)]
pub struct ProcessResult {
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_s: f64,
    pub timed_out: bool,
    pub launch_error: Option<String>,
}

impl std::fmt::Debug for ProcessResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessResult")
            .field("returncode", &self.returncode)
            .field("duration_s", &self.duration_s)
            .field("timed_out", &self.timed_out)
            .field("has_launch_error", &self.launch_error.is_some())
            .finish_non_exhaustive()
    }
}

/// Raw-byte evidence for one captured stream. `sha256` and `total_bytes` cover every byte the
/// child wrote, including bytes past the capture cap; `bytes` holds at most the cap.
#[derive(Clone, PartialEq, Eq)]
pub struct CaptureEvidence {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub total_bytes: u64,
    pub truncated: bool,
    /// The retained bytes are the whole stream and valid UTF-8, so the text handed to a parser
    /// is exactly what the child wrote.
    pub lossless: bool,
}

impl CaptureEvidence {
    /// Evidence for a complete in-memory stream, for a runner that holds the child's exact bytes.
    #[must_use]
    pub fn from_complete(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.to_vec(),
            sha256: hex::encode(Sha256::digest(bytes)),
            total_bytes: bytes.len() as u64,
            truncated: false,
            lossless: std::str::from_utf8(bytes).is_ok(),
        }
    }
}

impl std::fmt::Debug for CaptureEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureEvidence")
            .field("sha256", &self.sha256)
            .field("total_bytes", &self.total_bytes)
            .field("truncated", &self.truncated)
            .field("lossless", &self.lossless)
            .finish_non_exhaustive()
    }
}

/// A [`ProcessResult`] with the raw-byte evidence behind its lossy text, when the runner has it.
#[derive(Debug, Clone, PartialEq)]
pub struct EvidencedResult {
    pub result: ProcessResult,
    pub stdout: Option<CaptureEvidence>,
    pub stderr: Option<CaptureEvidence>,
}

#[async_trait]
pub trait ProcessRunner: Send + Sync {
    async fn run(&self, command: &Command) -> ProcessResult;

    /// Run with raw-byte evidence. A runner that cannot vouch for the child's exact bytes
    /// reports none, which a process-boundary caller must treat as incomplete.
    async fn run_evidenced(&self, command: &Command) -> EvidencedResult {
        EvidencedResult {
            result: self.run(command).await,
            stdout: None,
            stderr: None,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemProcessRunner;

#[async_trait]
impl ProcessRunner for SystemProcessRunner {
    async fn run(&self, command: &Command) -> ProcessResult {
        run_command(command).await
    }

    async fn run_evidenced(&self, command: &Command) -> EvidencedResult {
        run_command_evidenced(command, MAX_CAPTURE_BYTES).await
    }
}

// --------------------------------------------------------------------------- live process groups

static LIVE_GROUPS: LazyLock<Mutex<BTreeSet<i32>>> = LazyLock::new(|| Mutex::new(BTreeSet::new()));

pub fn register_group(pgid: i32) {
    if let Ok(mut guard) = LIVE_GROUPS.lock() {
        guard.insert(pgid);
    }
}

pub fn unregister_group(pgid: i32) {
    if let Ok(mut guard) = LIVE_GROUPS.lock() {
        guard.remove(&pgid);
    }
}

#[must_use]
pub fn live_groups() -> BTreeSet<i32> {
    LIVE_GROUPS.lock().map(|g| g.clone()).unwrap_or_default()
}

pub fn kill_all_live() -> usize {
    let groups: Vec<i32> = match LIVE_GROUPS.lock() {
        Ok(mut guard) => {
            let items: Vec<i32> = guard.iter().copied().collect();
            guard.clear();
            items
        }
        Err(_) => return 0,
    };
    for &pgid in &groups {
        #[cfg(unix)]
        if pgid > 0 {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
        }
        #[cfg(not(unix))]
        {
            let _ = pgid;
        }
    }
    groups.len()
}

struct LiveGroupGuard {
    pgid: i32,
    kill_on_drop: bool,
}

impl LiveGroupGuard {
    fn new(pgid: i32) -> Self {
        register_group(pgid);
        Self {
            pgid,
            kill_on_drop: true,
        }
    }

    fn disarm_kill(&mut self) {
        self.kill_on_drop = false;
    }
}

impl Drop for LiveGroupGuard {
    fn drop(&mut self) {
        if self.kill_on_drop {
            kill_stragglers(self.pgid);
        }
        unregister_group(self.pgid);
    }
}

fn kill_group(pgid: i32, child: &mut Child) {
    #[cfg(unix)]
    if pgid > 0 {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.start_kill();
    }
}

fn kill_stragglers(pgid: i32) {
    #[cfg(unix)]
    if pgid > 0 {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
    }
}

#[derive(Default)]
struct Capture {
    data: Vec<u8>,
    truncated: bool,
    hasher: Sha256,
    total_bytes: u64,
}

impl Capture {
    fn finish(self, marker: &str) -> (String, CaptureEvidence) {
        let decoded = String::from_utf8_lossy(&self.data).into_owned();
        let text = if self.truncated {
            format!("{decoded}{marker}")
        } else {
            decoded
        };
        let lossless = !self.truncated && std::str::from_utf8(&self.data).is_ok();
        let evidence = CaptureEvidence {
            bytes: self.data,
            sha256: hex::encode(self.hasher.finalize()),
            total_bytes: self.total_bytes,
            truncated: self.truncated,
            lossless,
        };
        (text, evidence)
    }
}

async fn drain_stream<R: AsyncRead + Unpin>(
    stream: Option<R>,
    limit: usize,
    capture: &Mutex<Capture>,
) {
    let Some(mut reader) = stream else {
        return;
    };
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
                capture.hasher.update(&buf[..n]);
                capture.total_bytes += n as u64;
                if capture.data.len() >= limit {
                    capture.truncated = true;
                } else {
                    let remaining = limit - capture.data.len();
                    let keep_n = n.min(remaining);
                    if keep_n < n {
                        capture.truncated = true;
                    }
                    capture.data.extend_from_slice(&buf[..keep_n]);
                }
            }
        }
    }
}

fn take_capture(capture: &Mutex<Capture>) -> Capture {
    std::mem::take(&mut *capture.lock().unwrap_or_else(|e| e.into_inner()))
}

fn command_timeout(timeout_s: f64) -> Result<Duration, &'static str> {
    if !timeout_s.is_finite() {
        return Err("timeout must be finite");
    }
    if timeout_s <= 0.0 {
        return Ok(Duration::ZERO);
    }
    crate::base::provider_timeout(timeout_s)
}

async fn feed_stdin(mut stdin: Option<tokio::process::ChildStdin>, data: &[u8]) {
    if let Some(ref mut writer) = stdin {
        let _ = writer.write_all(data).await;
        let _ = writer.shutdown().await;
    }
    drop(stdin);
}

pub async fn run_command(command: &Command) -> ProcessResult {
    run_command_with_cap(command, MAX_CAPTURE_BYTES).await
}

pub async fn run_command_with_cap(command: &Command, max_capture_bytes: usize) -> ProcessResult {
    run_command_supervised(command, max_capture_bytes, None)
        .await
        .result
}

/// Like [`run_command_with_cap`], with the raw-byte evidence for both streams.
pub async fn run_command_evidenced(command: &Command, max_capture_bytes: usize) -> EvidencedResult {
    run_command_supervised(command, max_capture_bytes, None).await
}

/// Like [`run_command_with_cap`], but once the direct child has exited, wait at most `exit_grace`
/// for its output pipes to close. A descendant that still holds an inherited pipe (a daemon or
/// helper the CLI started) is then killed with the process group, and the result keeps the
/// direct child's exit status and the output captured so far instead of waiting for the
/// overall timeout. Used where only the direct child's output matters (`--version`).
pub async fn run_command_with_exit_grace(
    command: &Command,
    max_capture_bytes: usize,
    exit_grace: Duration,
) -> ProcessResult {
    run_command_supervised(command, max_capture_bytes, Some(exit_grace))
        .await
        .result
}

fn not_launched(start: Instant, launch_error: String) -> EvidencedResult {
    EvidencedResult {
        result: ProcessResult {
            returncode: -1,
            stdout: String::new(),
            stderr: String::new(),
            duration_s: start.elapsed().as_secs_f64(),
            timed_out: false,
            launch_error: Some(launch_error),
        },
        stdout: None,
        stderr: None,
    }
}

fn launched(
    start: Instant,
    returncode: i32,
    timed_out: bool,
    stdout: &Mutex<Capture>,
    stderr: &Mutex<Capture>,
) -> EvidencedResult {
    let (stdout, stdout_evidence) = take_capture(stdout).finish(TRUNCATION_MARKER);
    let (stderr, stderr_evidence) = take_capture(stderr).finish(TRUNCATION_MARKER);
    EvidencedResult {
        result: ProcessResult {
            returncode,
            stdout,
            stderr,
            duration_s: start.elapsed().as_secs_f64(),
            timed_out,
            launch_error: None,
        },
        stdout: Some(stdout_evidence),
        stderr: Some(stderr_evidence),
    }
}

async fn run_command_supervised(
    command: &Command,
    max_capture_bytes: usize,
    exit_grace: Option<Duration>,
) -> EvidencedResult {
    let start = Instant::now();
    if command.argv.is_empty() {
        return not_launched(start, "could not start '': empty argv".to_string());
    }

    let timeout = match command_timeout(command.timeout_s) {
        Ok(timeout) => timeout,
        Err(error) => {
            return not_launched(start, format!("invalid process timeout: {error}"));
        }
    };

    let mut cmd = TokioCommand::new(&command.argv[0]);
    cmd.args(&command.argv[1..])
        .current_dir(&command.cwd)
        .env_clear()
        .envs(&command.env)
        .stdin(if command.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.as_std_mut().process_group(0);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return not_launched(
                start,
                redact(
                    &format!("could not start {:?}: {err}", command.argv[0]),
                    None,
                    &[],
                ),
            );
        }
    };

    let pgid = child.id().unwrap_or(0) as i32;
    let mut guard = if pgid > 0 {
        Some(LiveGroupGuard::new(pgid))
    } else {
        None
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdin_pipe = child.stdin.take();
    let stdin_bytes = command.stdin.as_deref().map(str::as_bytes);

    let stdout_capture = Mutex::new(Capture::default());
    let stderr_capture = Mutex::new(Capture::default());
    let work = async {
        let pipes = async {
            let ((), (), ()) = tokio::join!(
                drain_stream(stdout_pipe, max_capture_bytes, &stdout_capture),
                drain_stream(stderr_pipe, max_capture_bytes, &stderr_capture),
                async {
                    if let Some(bytes) = stdin_bytes {
                        feed_stdin(stdin_pipe, bytes).await;
                    }
                }
            );
        };
        let status = match exit_grace {
            None => {
                pipes.await;
                child.wait().await
            }
            Some(grace) => {
                let mut pipes = std::pin::pin!(pipes);
                tokio::select! {
                    biased;
                    () = &mut pipes => child.wait().await,
                    status = child.wait() => {
                        // The direct child exited. Bound the wait for pipes a descendant may
                        // still hold, then kill the group so they close.
                        if tokio::time::timeout(grace, &mut pipes).await.is_err() {
                            kill_stragglers(pgid);
                            pipes.await;
                        }
                        status
                    }
                }
            }
        };
        kill_stragglers(pgid);
        status
    };

    match tokio::time::timeout(timeout, work).await {
        Ok(status_res) => {
            kill_stragglers(pgid);
            if let Some(g) = guard.as_mut() {
                g.disarm_kill();
            }
            let returncode = status_res.ok().and_then(|s| s.code()).unwrap_or(-1);
            launched(start, returncode, false, &stdout_capture, &stderr_capture)
        }
        Err(_) => {
            kill_group(pgid, &mut child);
            let status = child.wait().await.ok().and_then(|s| s.code());
            if let Some(g) = guard.as_mut() {
                g.disarm_kill();
            }
            launched(
                start,
                status.unwrap_or(-9),
                true,
                &stdout_capture,
                &stderr_capture,
            )
        }
    }
}

// --------------------------------------------------------------------------- retries

#[must_use]
pub fn is_transient_error(text: Option<&str>) -> bool {
    let Some(t) = text else {
        return false;
    };
    if t.is_empty() || AUTH_FAILURE_RE.is_match(t) {
        return false;
    }
    TRANSIENT_RE.is_match(t)
}

pub async fn retry_transient<T, F, Fut, P>(
    mut attempt: F,
    is_transient: P,
    max_retries: u32,
    base_delay_s: f64,
) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = T>,
    P: Fn(&T) -> bool,
{
    let mut result = attempt().await;
    for retry in 0..max_retries {
        if !is_transient(&result) {
            return result;
        }
        let delay = base_delay_s * 2.0_f64.powi(retry as i32);
        if delay > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(delay)).await;
        }
        result = attempt().await;
    }
    result
}

// --------------------------------------------------------------------------- redaction

pub(crate) fn user_home_dir() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("HOME")
        && !h.is_empty()
    {
        return Some(PathBuf::from(h));
    }
    std::env::home_dir()
}

/// The host of `value` when it is a URL worth masking.
#[must_use]
pub fn url_hostname(value: &str) -> Option<String> {
    if !value.contains("://") {
        return None;
    }
    let parsed = Url::parse(value.trim()).ok()?;
    let raw_host = parsed.host_str()?;
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase();
    if host.is_empty()
        || host.chars().count() < MIN_HOST_CHARS
        || host.chars().all(|c| c.is_ascii_digit())
        || LOCAL_HOSTS.contains(&host.as_str())
        || host.ends_with(".localhost")
    {
        return None;
    }
    Some(host)
}

fn is_url_scheme_boundary(prefix: &str) -> bool {
    match prefix.bytes().next_back() {
        None => true,
        Some(b) => !(b.is_ascii_alphanumeric() || b == b'+' || b == b'.' || b == b'-'),
    }
}

/// Where to resume after a URL match whose scheme fails [`is_url_scheme_boundary`]: the end
/// of the matched scheme run. Every later start inside that run is preceded by a scheme
/// character and fails the same check, so skipping the run drops no accepted match and
/// keeps the scan linear in the text (offset relative to the searched slice).
fn scheme_run_end(caps: &regex::Captures<'_>) -> usize {
    caps.get(1).expect("scheme").end()
}

/// The most hosts harvested from URLs in the redacted text itself. Each costs one full pass
/// over the text, so text from a child process or an endpoint must not set the count. The
/// URLs themselves are always replaced; hosts from held environment values always apply.
const MAX_TEXT_DERIVED_HOSTS: usize = 256;

fn replace_urls(text: &str, collected_hosts: &mut BTreeSet<String>) -> String {
    let max_hosts = collected_hosts.len().saturating_add(MAX_TEXT_DERIVED_HOSTS);
    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(caps) = URL_RE.captures(&text[pos..]) else {
            out.push_str(&text[pos..]);
            break;
        };
        let full = caps.get(0).expect("full match");
        let abs_start = pos + full.start();
        let abs_end = pos + full.end();
        if !is_url_scheme_boundary(&text[..abs_start]) {
            let next_pos = pos + scheme_run_end(&caps);
            out.push_str(&text[pos..next_pos]);
            pos = next_pos;
            continue;
        }
        let unescaped = full.as_str().replace(r"\/", "/");
        if let Some(host) = url_hostname(&unescaped)
            && host.contains('.')
            && (collected_hosts.len() < max_hosts || collected_hosts.contains(&host))
        {
            collected_hosts.insert(host);
        }
        out.push_str(&text[pos..abs_start]);
        let scheme = caps.get(1).expect("scheme").as_str();
        let slashes = caps.get(2).expect("slashes").as_str();
        out.push_str(scheme);
        out.push_str(slashes);
        out.push_str(REDACTED);
        pos = abs_end;
    }
    out
}

fn replace_home_prefix(text: &str, home: &str) -> String {
    if home.is_empty() || home == "/" {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find(home) {
        let start = pos + rel;
        let end = start + home.len();
        let boundary_ok = match text[end..].chars().next() {
            None => true,
            Some(c) => c == '/' || c.is_whitespace() || c == '"' || c == '\'',
        };
        if boundary_ok {
            out.push_str(&text[pos..start]);
            out.push('~');
            pos = end;
        } else {
            out.push_str(&text[pos..end]);
            pos = end;
        }
    }
    out.push_str(&text[pos..]);
    out
}

#[must_use]
pub fn redact(
    text: &str,
    env: Option<&BTreeMap<String, String>>,
    explicit_env_names: &[&str],
) -> String {
    let owned_env: BTreeMap<String, String>;
    let source = match env {
        Some(m) => m,
        None => {
            owned_env = crate::env::unicode_env_snapshot();
            &owned_env
        }
    };

    let mut values = BTreeSet::new();
    let mut hosts = BTreeSet::new();
    for (name, value) in source {
        let explicit = explicit_env_names.contains(&name.as_str());
        if !explicit && !name.eq_ignore_ascii_case("OPENROUTER") && !SECRET_NAME_RE.is_match(name) {
            continue;
        }
        if !value.is_empty() && (explicit || value.chars().count() >= MIN_SECRET_CHARS) {
            values.insert(value.clone());
            if value.contains('/') {
                values.insert(value.replace('/', "\\/"));
            }
        }
        if let Some(host) = url_hostname(value) {
            hosts.insert(host);
        }
    }

    let mut current = replace_urls(text, &mut hosts);

    let mut sorted_values: Vec<String> = values.into_iter().collect();
    sorted_values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    for val in sorted_values {
        current = current.replace(&val, REDACTED);
    }

    current = QUERY_VALUE_RE
        .replace_all(&current, format!("${{1}}{REDACTED}"))
        .into_owned();

    let mut sorted_hosts: Vec<String> = hosts.into_iter().collect();
    sorted_hosts.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    for host in sorted_hosts {
        let pattern = format!(r"\b{}\b", regex::escape(&host));
        if let Ok(re) = RegexBuilder::new(&pattern).case_insensitive(true).build() {
            current = re.replace_all(&current, REDACTED).into_owned();
        }
    }

    if let Some(home_path) = user_home_dir() {
        let resolved = std::fs::canonicalize(&home_path).unwrap_or(home_path);
        current = replace_home_prefix(&current, &resolved.to_string_lossy());
    }

    current = HOME_USER_PATH_RE
        .replace_all(&current, format!("${{1}}{REDACTED}"))
        .into_owned();

    redact_secret_values(&redact_generic_json_spellings(&current))
}

/// Redact secrets and configured private endpoint values while preserving ordinary public URIs.
/// Receipt strings are sanitized structurally by callers; this function changes only sensitive
/// substrings, never serializes or reparses JSON.
#[must_use]
pub(crate) fn redact_receipt_text(
    text: &str,
    env: Option<&BTreeMap<String, String>>,
    api_key_env: Option<&str>,
    base_url_env: Option<&str>,
) -> String {
    let owned_env: BTreeMap<String, String>;
    let source = match env {
        Some(values) => values,
        None => {
            owned_env = crate::env::unicode_env_snapshot();
            &owned_env
        }
    };

    let mut current = text.to_string();
    if let Some(base_url) = base_url_env.and_then(|name| source.get(name)) {
        for spelling in [base_url.clone(), base_url.replace('/', r"\/")] {
            if !spelling.is_empty() {
                current = replace_case_insensitive(&current, &spelling, REDACTED);
            }
        }
        if let Ok(url) = url::Url::parse(base_url)
            && let Some(host) = url.host_str()
            && !host.is_empty()
        {
            current = replace_case_insensitive(&current, host, REDACTED);
        }
    }

    let mut configured_values = BTreeSet::new();
    for name in [api_key_env, base_url_env].into_iter().flatten() {
        if let Some(value) = source.get(name)
            && !value.is_empty()
        {
            configured_values.insert(value.clone());
            if let Ok(quoted) = serde_json::to_string(value)
                && let Some(escaped) = quoted.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
            {
                configured_values.insert(escaped.to_string());
            }
            if value.contains('/') {
                configured_values.insert(value.replace('/', r"\/"));
            }
        }
    }
    let mut sorted_values: Vec<String> = configured_values.into_iter().collect();
    sorted_values.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    for value in sorted_values {
        current = current.replace(&value, REDACTED);
    }

    current = redact_internal_url_hosts(&current);
    current = RECEIPT_URI_USERINFO_RE
        .replace_all(&current, format!("${{1}}${{2}}{REDACTED}@"))
        .into_owned();
    current = redact_secret_headers(&current);
    current = RECEIPT_SECRET_QUERY_RE
        .replace_all(&current, format!("${{1}}{REDACTED}"))
        .into_owned();
    if let Some(home_path) = user_home_dir() {
        let resolved = std::fs::canonicalize(&home_path).unwrap_or(home_path);
        current = replace_home_prefix(&current, &resolved.to_string_lossy());
    }
    current = HOME_USER_PATH_RE
        .replace_all(&current, format!("${{1}}{REDACTED}"))
        .into_owned();
    redact_secret_values(&current)
}

fn redact_internal_url_hosts(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(caps) = URL_RE.captures(&text[pos..]) else {
            out.push_str(&text[pos..]);
            break;
        };
        let full = caps.get(0).expect("URL regex full match");
        let abs_start = pos + full.start();
        let abs_end = pos + full.end();
        if !is_url_scheme_boundary(&text[..abs_start]) {
            let next = pos + scheme_run_end(&caps);
            out.push_str(&text[pos..next]);
            pos = next;
            continue;
        }

        let unescaped = full.as_str().replace(r"\/", "/");
        let private_host = url::Url::parse(&unescaped)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .filter(|host| is_internal_endpoint_host(host));
        out.push_str(&text[pos..abs_start]);
        if let Some(host) = private_host {
            let target = if host.contains(':') {
                format!("[{host}]")
            } else {
                host
            };
            out.push_str(&replace_case_insensitive(
                full.as_str(),
                &target,
                "internal-host-redacted.invalid",
            ));
        } else {
            out.push_str(full.as_str());
        }
        pos = abs_end;
    }
    out
}

fn is_internal_endpoint_host(host: &str) -> bool {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(ip) => {
                ip.is_private()
                    || ip.is_loopback()
                    || ip.is_link_local()
                    || ip.is_unspecified()
                    || ip.is_broadcast()
                    || ip.is_multicast()
            }
            std::net::IpAddr::V6(ip) => {
                ip.is_loopback()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
                    || ip.is_unspecified()
                    || ip.is_multicast()
            }
        };
    }
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
}

fn replace_case_insensitive(text: &str, value: &str, replacement: &str) -> String {
    if value.is_empty() {
        return text.to_string();
    }
    RegexBuilder::new(&regex::escape(value))
        .case_insensitive(true)
        .build()
        .map(|regex| regex.replace_all(text, replacement).into_owned())
        .unwrap_or_else(|_| text.replace(value, replacement))
}

#[must_use]
pub fn redact_diagnostics(
    value: &Value,
    env: Option<&BTreeMap<String, String>>,
    explicit_env_names: &[&str],
) -> Value {
    fn scrub(
        item: &Value,
        root: bool,
        env: Option<&BTreeMap<String, String>>,
        explicit: &[&str],
    ) -> Value {
        match item {
            Value::String(s) => Value::String(redact(s, env, explicit)),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|child| scrub(child, false, env, explicit))
                    .collect(),
            ),
            Value::Object(map) => {
                let mut out = Map::new();
                for (key, child) in map {
                    let safe_key = redact(key, env, explicit);
                    let preserve_replay_payload = root && key == "assistant_content";
                    let safe_val = if preserve_replay_payload {
                        child.clone()
                    } else {
                        scrub(child, false, env, explicit)
                    };
                    out.insert(safe_key, safe_val);
                }
                Value::Object(out)
            }
            _ => item.clone(),
        }
    }

    scrub(value, true, env, explicit_env_names)
}

#[must_use]
pub fn redact_diagnostics_map(
    map: &Map<String, Value>,
    env: Option<&BTreeMap<String, String>>,
    explicit_env_names: &[&str],
) -> Map<String, Value> {
    match redact_diagnostics(&Value::Object(map.clone()), env, explicit_env_names) {
        Value::Object(out) => out,
        _ => Map::new(),
    }
}

#[must_use]
pub fn tail(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= limit {
        trimmed.to_string()
    } else {
        let skip = count - limit;
        let tail_str: String = trimmed.chars().skip(skip).collect();
        format!("…{tail_str}")
    }
}

#[cfg(test)]
mod credential_shape_tests {
    use super::*;

    const KEY: &str = "fixture-configured-endpoint-key";
    const URL: &str = "https://api.endpoint-fixture.invalid/v1";

    fn held() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("FIXTURE_KEY".to_string(), KEY.to_string()),
            ("FIXTURE_URL".to_string(), URL.to_string()),
        ])
    }

    fn receipt(text: &str) -> String {
        redact_receipt_text(
            text,
            Some(&held()),
            Some("FIXTURE_KEY"),
            Some("FIXTURE_URL"),
        )
    }

    /// Identity-policy prose a model writes while reasoning: none of it is a credential.
    const PROSE: &[&str] = &[
        "Checkpoints [0,5,10,15,16,20,25], window 0–25. The authorization: quarry-worker-2's standing business read of quarry-maintenance-dispatch... Normative: true",
        "authorization: granted",
        "Authorization: the sponsor's approval is required before tick 16",
        "Authorization: quarry-worker-2-standing-read is still in force",
        "authorization: AUTH-X, evidence/AUTH-X",
        "token: expires at tick 16",
        "password: rotation policy",
        "secret: none",
        "credential: the scoped handle",
        "Bearer of the request",
        "the bearer quarry-worker-2's lease",
        "MCP bearer authentication, audience/expiry/scope validation and initial OAuth scope selection remain host controls",
        "host controls bearer issuer/audience/expiry/scope",
        "Authorization: Bearer authentication is a host control",
        "Authorization: Basic authentication is disabled",
        "Use the 401 Bearer challenge's scope when supplied",
        "WWW-Authenticate: Bearer resource_metadata=",
        "x-api-key: required.",
        "api-key: rotation",
        "cookie: none",
        "Cookie: theme=dark",
        "Proxy-Authorization: not configured",
    ];

    #[test]
    fn policy_prose_with_credential_words_is_never_redacted() {
        for text in PROSE {
            assert_eq!(receipt(text), *text, "receipt redactor changed prose");
            assert_eq!(
                redact(text, Some(&held()), &[]),
                *text,
                "generic redactor changed prose"
            );
        }
    }

    #[test]
    fn real_credential_shapes_and_held_secrets_are_still_redacted() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        let cases = [
            (
                "Authorization: Bearer sk-proj-Q4r8m2V9k1T6s3N7p5L0c8D2w4A9g6H1".to_string(),
                "Q4r8m2V9k1T6s3N7p5L0",
            ),
            (
                "authorization: Bearer Q4r8m2V9k1T6s3N7p5L0c8D2".to_string(),
                "Q4r8m2V9k1T6s3N7p5L0",
            ),
            (format!("the session token is {jwt} today"), "eyJzdWIiOiIx"),
            (format!("Authorization: Bearer {jwt}"), "eyJzdWIiOiIx"),
            (format!("echoed key {KEY} in error"), KEY),
            (format!("The authorization: {KEY}'s scope"), KEY),
            (format!("route {URL} failed"), "endpoint-fixture"),
            (
                "x-api-key: 3f9a8c7d6e5b4a3f".to_string(),
                "3f9a8c7d6e5b4a3f",
            ),
            (
                "X-Api-Key: sk-ant-api03-ABCDEFGHIJKLMNOP".to_string(),
                "ABCDEFGHIJKLMNOP",
            ),
            (
                "Authorization: 9f8e7d6c5b4a39281706f5e4d3c2b1a0".to_string(),
                "9f8e7d6c5b4a3928",
            ),
            (
                "Authorization: Basic dXNlcjpwYXNzd29yZA==".to_string(),
                "dXNlcjpwYXNzd29yZA",
            ),
            (
                "Cookie: session=31d4d96e407aad42; Path=/".to_string(),
                "31d4d96e407aad42",
            ),
            (
                "Authorization: Bearer synthetic-private-token-12345".to_string(),
                "synthetic-private-token-12345",
            ),
            (
                "Bearer private-wire-key-001".to_string(),
                "private-wire-key-001",
            ),
            (
                "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123".to_string(),
                "ghp_ABCDEFGH",
            ),
        ];
        for (text, secret) in &cases {
            let safe = receipt(text);
            assert!(safe.contains(REDACTED), "not redacted: {text}");
            assert!(!safe.contains(secret), "leaked {secret} from {text}");
        }
        // The generic redactor keeps the same credential shapes (no header-name pass).
        for text in [
            format!("Bearer {jwt}"),
            "Bearer Q4r8m2V9k1T6s3N7p5L0c8D2".into(),
            "x-api-key: 3f9a8c7d6e5b4a3f".into(),
            "Authorization: Basic dXNlcjpwYXNzd29yZA==".into(),
        ] {
            assert!(
                redact(&text, Some(&held()), &[]).contains(REDACTED),
                "{text}"
            );
        }
    }

    #[test]
    fn credential_shape_is_deterministic_and_rejects_word_chains() {
        for token in [
            "authentication",
            "issuer/audience/expiry/scope",
            "resource_metadata=",
            "fixture-downstream-lease",
            "Authentication",
            "AUTHENTICATION",
        ] {
            assert!(!credential_token(token, MIN_BEARER_CHARS), "{token}");
        }
        for token in [
            "private-wire-key-001",
            "Q4r8m2V9k1T6s3N7p5L0",
            "abcdefghijklmnopqrstuvwxyz",
            "aBcDeFgHiJkLmN",
        ] {
            assert!(credential_token(token, MIN_BEARER_CHARS), "{token}");
        }
        for token in [
            "quarry-worker-2",
            "maintenance-dispatch-2026",
            "base64url-encoded",
        ] {
            assert!(!opaque_secret(token), "{token}");
        }
        assert!(opaque_secret("9f8e7d6c5b4a39281706f5e4d3c2b1a0"));
        let text = PROSE.join("\n");
        assert_eq!(receipt(&text), receipt(&text));
        assert_eq!(receipt(&text), text);
    }

    /// Diagnostic text from a vendor CLI often carries JSON: quoted header and token names,
    /// JSON string escapes directly before a key, and `\/`-escaped paths. The generic
    /// redactor must not be defeated by that spelling.
    #[test]
    fn generic_redactor_covers_json_spelled_credentials() {
        let cases = [
            (
                r#"{"error":"rejected key\nsk-ant-oat01-AbCdEf0123456789AbCdEf0123"}"#,
                "AbCdEf0123456789",
            ),
            (
                r#"{"x-api-key": "3f9a2c7d1e4b8a6f0c5d9e8b7a6f5d4c"}"#,
                "3f9a2c7d1e4b8a6f",
            ),
            (
                "headers: { 'x-api-key': '3f9a2c7d1e4b8a6f0c5d9e8b7a6f5d4c' }",
                "3f9a2c7d1e4b8a6f",
            ),
            (
                r#"{"Authorization": "Basic b3BlcmF0b3I6aHVudGVyMjAyNi1zZWNyZXQ="}"#,
                "b3BlcmF0b3I6aHVudGVy",
            ),
            (
                r#"{"refresh_token":"1//0gLx7Qw3ZkR9aCgYIARAAGBASNwF-L9Ir"}"#,
                "0gLx7Qw3ZkR9aCgY",
            ),
            (r#"{"cwd":"\/Users\/alice\/proj"}"#, "alice"),
            (r#"{"cwd":"\/home\/alice\/proj"}"#, "alice"),
        ];
        let leaked: Vec<&str> = cases
            .iter()
            .filter(|(text, secret)| redact(text, Some(&held()), &[]).contains(secret))
            .map(|(text, _)| *text)
            .collect();
        assert!(leaked.is_empty(), "not redacted: {leaked:#?}");
        // JSON that merely names these fields with prose values is left alone.
        for text in [
            r#"{"authorization": "Basic authentication is disabled"}"#,
            r#"{"x-api-key": "required"}"#,
            r#"{"refresh_token": "not configured"}"#,
            r#"{"note":"see\nskeleton-plan"}"#,
        ] {
            assert_eq!(redact(text, Some(&held()), &[]), text);
        }
    }

    /// An endpoint- or CLI-controlled string must not make redaction quadratic: a long
    /// scheme-like run that fails the scheme boundary used to be rescanned from every byte.
    #[test]
    fn redaction_of_a_long_scheme_like_run_is_linear() {
        let hostile = format!("1{}://h", "a".repeat(400_000));
        let started = std::time::Instant::now();
        assert_eq!(redact(&hostile, Some(&BTreeMap::new()), &[]), hostile);
        assert_eq!(receipt(&hostile), hostile);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "redaction took {:?}",
            started.elapsed()
        );
        // The skip keeps every accepted match: a boundary failure never hides a later URL.
        assert_eq!(
            redact(
                "1http://a.example/p see https://b.example/q",
                Some(&BTreeMap::new()),
                &[]
            ),
            format!("1http://a.example/p see https://{REDACTED}")
        );
        assert_eq!(
            redact("1a:b://c.example/p", Some(&BTreeMap::new()), &[]),
            format!("1a:b://{REDACTED}")
        );
        assert_eq!(
            receipt("1ab://10.0.0.1/x then http://10.0.0.1/x"),
            "1ab://10.0.0.1/x then http://internal-host-redacted.invalid/x"
        );
    }

    /// Hosts harvested from the text are bounded, so many distinct URL hosts cannot buy one
    /// full-text regex pass each. Hosts from held environment values are always applied.
    #[test]
    fn text_derived_hosts_are_bounded_and_held_hosts_always_apply() {
        let mut hostile = String::new();
        for index in 0..30_000 {
            hostile.push_str(&format!("a://b{index}.cd "));
        }
        hostile.push_str("bare api.endpoint-fixture.invalid mention");
        let started = std::time::Instant::now();
        let safe = redact(&hostile, Some(&held()), &[]);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "redaction took {:?}",
            started.elapsed()
        );
        assert!(!safe.contains("endpoint-fixture"), "held host leaked");
        assert!(!safe.contains("b29999.cd"), "URL host leaked");
        // Below the bound a host seen in a URL is still masked where it is mentioned bare.
        assert_eq!(
            redact(
                "https://seen.example/x and seen.example again",
                Some(&BTreeMap::new()),
                &[]
            ),
            format!("https://{REDACTED} and {REDACTED} again")
        );
    }
}
