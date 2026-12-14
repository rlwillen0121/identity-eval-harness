//! Operator-only blind audit support. Only `derive` can reach a model, and only through
//! the process-boundary transport; nothing here grades a candidate.
mod business_work_order;
pub(super) mod citation;
mod conditional_compare;
mod diagnostic;
mod endpoint;
mod endpoint_rehearsal;
mod synthetic_endpoint;
use super::audit_pack::{Pack, fresh_private, private_write, structural};
use super::*;
use ib_providers::cli::boundary::ProcessIdentity;
use ib_v6::audit::{self, Registry, RegistryEvent};
use ib_v6::protocol::{
    FinishReason, ResponseJournal, ResponseOutcome, SlotMeter, UsageCounters, WireResponse,
    process_boundary::{self, CliPins, SandboxPolicy},
    process_probe::{self, ProbeCandidate},
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, Read};

const SPEC: &str = include_str!("../../../../SPEC-v6.md");
const SESSION_SCHEMA: &str = "identitybench.v6.audit-derive-session.v1";
const ENVELOPE_FILE: &str = "expectations-envelope.json";
/// What a scripted session is: a rehearsal of the session mechanics, never determinacy
/// evidence and never a second auditor.
const SCRIPTED_LABEL: &str = "scripted_rehearsal_not_determinacy_evidence";
/// What a boundary session is, once compare re-verifies its receipts and probe pin.
const BOUNDARY_LABEL: &str = "process_boundary_operator_recorded_receipts";

#[derive(Debug)]
struct EndpointVerifiedSession {
    admission_sha256: String,
    served_model: String,
    calls_verified: usize,
    operator_public_key_hex: String,
    transport: String,
    evidence_class: String,
}

#[derive(Debug, Args)]
pub struct AuditArgs {
    #[command(subcommand)]
    command: AuditCommand,
}
#[derive(Debug, Subcommand)]
enum AuditCommand {
    /// Emit rendered requests and workbench receipts; accept JSON action batches on stdin.
    Workbench {
        #[arg(long)]
        company: String,
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        reference: PathBuf,
    },
    /// Prepare an exact, operator-reviewable endpoint audit authorization without dispatch.
    EndpointPrepareAuthorization(endpoint::PrepareArgs),
    /// Prepare the narrowly admitted Synthetic-mediated DeepSeek authorization without dispatch.
    SyntheticEndpointPrepareAuthorization(synthetic_endpoint::PrepareArgs),
    /// Sign a prepared audit-only endpoint authorization with an owner-protected key.
    EndpointSignAuthorization {
        #[arg(long)]
        payload: PathBuf,
        #[arg(long)]
        operator_key_file: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Sign a Synthetic-mediated DeepSeek audit authorization with an owner-protected key.
    SyntheticEndpointSignAuthorization {
        #[arg(long)]
        payload: PathBuf,
        #[arg(long)]
        operator_key_file: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Register and run a different-vendor auditor on a verified native or official API route.
    /// Refuses designer vendors and packs outside the audit custody record.
    Derive(DeriveArgs),
    /// Re-render retained request/response wires offline without re-executing actions.
    Replay {
        #[arg(long)]
        input: PathBuf,
    },
    /// Offline synthetic-only endpoint audit rehearsal; never admits an auditor.
    EndpointRehearsal {
        #[arg(long)]
        plan: PathBuf,
        #[arg(long)]
        plan_sha256: String,
        #[arg(long)]
        ledger: PathBuf,
    },
    /// Syntax-check an expectations envelope and write a new owner-only immutable-by-convention lock.
    Lock {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// Record the lock for the registered derive session in --session-dir. The input must
        /// be the exact envelope that session journaled.
        #[arg(long, requires = "session_dir")]
        registry: Option<PathBuf>,
        /// Output directory of the `audit derive` session being locked.
        #[arg(long, requires = "registry")]
        session_dir: Option<PathBuf>,
        /// Independent raw Ed25519 public key pin for an endpoint auditor.
        #[arg(long, requires = "registry")]
        endpoint_operator_public_key_file: Option<PathBuf>,
        #[arg(long, default_value = "v1", value_parser = ["v1", "conditional-v2", "conditional-v3"])]
        expectations_protocol: String,
    },
    /// Compare every registered, locked session of one corpus with independent replay of
    /// its reference. Exits 1 unless all of them match.
    Compare(CompareArgs),
}

#[derive(Debug, Args)]
pub struct DeriveArgs {
    /// Select the audit expectations format before the session starts.
    #[arg(long, default_value = "v1", value_parser = ["v1", "conditional-v2", "conditional-v3"])]
    expectations_protocol: String,
    /// A public Dev company, or with --pack a company of that audit corpus.
    #[arg(long)]
    company: String,
    /// Operator pack to take the company from. It must be an audit corpus in --custody.
    #[arg(long, requires_all = ["pack_sha256", "custody", "custody_sha256"])]
    pack: Option<PathBuf>,
    #[arg(long, requires = "pack")]
    pack_sha256: Option<String>,
    /// Pre-beacon custody record and its independently retained digest.
    #[arg(long, requires = "pack")]
    custody: Option<PathBuf>,
    #[arg(long, requires = "pack")]
    custody_sha256: Option<String>,
    /// Auditor CLI; conditional-v3 admits Cursor Grok 4.7 High and Copilot Gemini 4 Neon High.
    #[arg(long, value_parser = ["claude", "codex", "cursor", "copilot"], conflicts_with = "endpoint_api_key_env")]
    native_cli: Option<String>,
    /// Reissue one identical Cursor request after an independently verified transport failure.
    #[arg(long, requires = "native_cli")]
    cursor_reissue_transport_once: bool,
    /// Environment variable holding the official xAI API key; no key is stored in artifacts.
    #[arg(long, conflicts_with_all = ["native_cli", "responses"])]
    endpoint_api_key_env: Option<String>,
    #[arg(long, requires = "endpoint_api_key_env")]
    endpoint_authorization: Option<PathBuf>,
    #[arg(long, requires = "endpoint_api_key_env")]
    endpoint_authorization_sha256: Option<String>,
    #[arg(long, requires = "endpoint_api_key_env")]
    endpoint_operator_public_key_file: Option<PathBuf>,
    #[arg(long, requires = "endpoint_api_key_env")]
    endpoint_max_output_tokens: Option<u64>,
    #[arg(long, requires = "endpoint_api_key_env")]
    endpoint_served_model: Option<String>,
    /// Select the fixed Synthetic-mediated DeepSeek high-effort audit tuple.
    #[arg(long, group = "synthetic_audit", conflicts_with_all = ["native_cli", "endpoint_api_key_env", "responses"])]
    synthetic_deepseek: bool,
    /// Select Synthetic GLM 5.3 Flash at high effort for a public Dev audit.
    #[arg(long, group = "synthetic_audit", conflicts_with_all = ["native_cli", "endpoint_api_key_env", "responses"])]
    synthetic_glm_flash: bool,
    /// Select Synthetic GLM 5.3 at high effort for a public Dev audit.
    #[arg(long, group = "synthetic_audit", conflicts_with_all = ["native_cli", "endpoint_api_key_env", "responses"])]
    synthetic_glm: bool,
    /// Select Synthetic Kimi K3.1 Pro at high effort for a public Dev audit.
    #[arg(long, group = "synthetic_audit", conflicts_with_all = ["native_cli", "endpoint_api_key_env", "responses"])]
    synthetic_kimi: bool,
    #[arg(long, requires = "synthetic_audit")]
    synthetic_endpoint_authorization: Option<PathBuf>,
    #[arg(long, requires = "synthetic_audit")]
    synthetic_endpoint_authorization_sha256: Option<String>,
    #[arg(long, requires = "synthetic_audit")]
    synthetic_endpoint_operator_public_key_file: Option<PathBuf>,
    #[arg(long, requires = "synthetic_audit")]
    synthetic_endpoint_max_output_tokens: Option<u64>,
    #[arg(long)]
    model: String,
    #[arg(long)]
    effort: String,
    /// Hash-chained session registry; created on first use with the fixed designer set.
    #[arg(long)]
    registry: PathBuf,
    /// Fresh owner-only session directory outside the checkout.
    #[arg(long)]
    out: PathBuf,
    /// Directory the sandboxed auditor process must not read; repeat for each.
    #[arg(long)]
    protect: Vec<PathBuf>,
    /// Unprotected directory that holds the per-call working directories.
    #[arg(long)]
    call_root: Option<PathBuf>,
    #[arg(long, default_value_t = 1800.0)]
    per_call_timeout_s: f64,
    /// Exact served-model name the CLI must report; default is --model alone.
    #[arg(long)]
    expected_served_model: Vec<String>,
    /// Absolute path of the pinned native vendor executable; default is the
    /// --native-cli launcher resolved from PATH.
    #[arg(long)]
    native_cli_binary: Option<PathBuf>,
    /// Run directory of a passing `v6 probe execute` of this exact boundary (same harness
    /// binary, specification, CLI digest, model, effort, deadline and served-model set).
    #[arg(long)]
    probe_dir: Option<PathBuf>,
    /// Feed recorded generations, one per line, instead of calling the auditor. The
    /// session is registered as `scripted`: a rehearsal that is never determinacy evidence
    /// and never a second auditor.
    #[arg(long, conflicts_with_all = ["protect", "call_root", "expected_served_model", "native_cli_binary", "probe_dir"])]
    responses: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct CompareArgs {
    #[arg(long)]
    registry: PathBuf,
    /// Independently retained head digest of the registry.
    #[arg(long)]
    registry_head: String,
    /// Directory holding the lock files of this corpus and nothing else.
    #[arg(long)]
    locks: PathBuf,
    /// Directory holding the `audit derive` output directories. Every locked session of the
    /// corpus must be among them, and its lock must reproduce from its own journal.
    #[arg(long)]
    sessions: PathBuf,
    /// Compare the sessions of this audit corpus instead of public Dev.
    #[arg(long, requires_all = ["pack_sha256", "custody", "custody_sha256"])]
    pack: Option<PathBuf>,
    #[arg(long, requires = "pack")]
    pack_sha256: Option<String>,
    #[arg(long, requires = "pack")]
    custody: Option<PathBuf>,
    #[arg(long, requires = "pack")]
    custody_sha256: Option<String>,
    /// Independently pinned raw Ed25519 public key for endpoint audit authorizations.
    #[arg(long)]
    endpoint_operator_public_key_file: Option<PathBuf>,
    /// Adjudications of open findings, and the file's independently retained digest.
    #[arg(long, requires = "adjudication_sha256")]
    adjudication: Option<PathBuf>,
    #[arg(long, requires = "adjudication")]
    adjudication_sha256: Option<String>,
    /// Fresh owner-only output directory outside the checkout.
    #[arg(long)]
    out: PathBuf,
}

/// `v6 verify-custody` flags that cross-check a schema v2 record's audit pins against the
/// files they name. All three or none.
#[derive(Debug, Default, Args)]
pub struct CustodyAuditFiles {
    /// The clean-room session registry whose head the record binds.
    #[arg(long, requires_all = ["lite_productions", "deep_productions"])]
    audit_registry: Option<PathBuf>,
    /// The Lite audit corpus's reachable-production manifest the record binds.
    #[arg(long, requires = "audit_registry")]
    lite_productions: Option<PathBuf>,
    /// The Deep audit corpus's reachable-production manifest the record binds.
    #[arg(long, requires = "audit_registry")]
    deep_productions: Option<PathBuf>,
}

/// Cross-check a custody record's audit pins: the registry must verify as a chain whose head
/// is the bound head, and each production manifest must be the bound bytes, for its tier
/// and its audit corpus. `tiers` is the Lite then the Deep audit corpus, each as its pack
/// digest and manifest digest. Without files, report that nothing was cross-checked.
pub(super) fn custody_audit_pins(
    files: &CustodyAuditFiles,
    registry_head: Option<&str>,
    tiers: [(&str, Option<&str>); 2],
) -> Result<Value> {
    let (Some(registry), Some(lite), Some(deep)) = (
        &files.audit_registry,
        &files.lite_productions,
        &files.deep_productions,
    ) else {
        ensure!(
            files.audit_registry.is_none()
                && files.lite_productions.is_none()
                && files.deep_productions.is_none(),
            "the registry and both production manifests are cross-checked together"
        );
        return Ok(json!({"cross_checked":false}));
    };
    let head = registry_head.context("a schema v1 custody record binds no audit pins")?;
    let chain = Registry::parse(&fs::read(registry).context("session registry unavailable")?)?;
    ensure!(
        chain.head() == head,
        "session registry head differs from the custody record"
    );
    let sessions = chain.sessions();
    let mut corpora = Vec::new();
    for (((pack_sha256, pin), path), tier) in tiers
        .into_iter()
        .zip([lite, deep])
        .zip(["v6_lite", "v6_deep"])
    {
        let pin = pin.context("custody record binds no production manifest")?;
        let manifest: Value = serde_json::from_slice(&pinned_bytes(
            path,
            pin,
            &format!("{tier} production manifest"),
        )?)?;
        let productions = manifest["productions"]
            .as_array()
            .context("production manifest lists no productions")?;
        ensure!(
            manifest["schema"] == super::coverage::PRODUCTIONS_SCHEMA
                && manifest["tier"] == tier
                && manifest["audit_pack_sha256"] == pack_sha256
                && manifest.as_object().is_some_and(|fields| fields.len() == 4),
            "{tier} production manifest is not this tier's audit corpus manifest"
        );
        ensure!(
            !productions.is_empty()
                && productions.iter().all(Value::is_string)
                && productions
                    .windows(2)
                    .all(|pair| pair[0].as_str() < pair[1].as_str()),
            "{tier} audited productions must be a sorted list of distinct identifiers"
        );
        let registered = sessions.iter().filter(|s| s.corpus == pack_sha256);
        corpora.push(json!({"tier":tier,"productions":productions.len(),
            "sessions":registered.clone().count(),"sessions_locked":registered.filter(|s| s.lock_sha256.is_some()).count()}));
    }
    Ok(
        json!({"cross_checked":true,"registry_head":head,"registry_entries":chain.len(),
        "designer_vendors":chain.designer_vendors(),"corpora":corpora}),
    )
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn read_registry(path: &Path) -> Result<Registry> {
    match fs::read(path) {
        Ok(bytes) => Registry::parse(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
        Err(error) => Err(error).context("registry unavailable"),
    }
}

/// Append one event and return its digest. A registration in a new registry is preceded by
/// the opening entry with the fixed designer set. A sibling `.lock` file keeps two sessions
/// from extending the same head; a stale one is left for the operator to inspect.
fn registry_append(path: &Path, event: RegistryEvent) -> Result<String> {
    let mut busy = path.as_os_str().to_owned();
    busy.push(".lock");
    let busy = PathBuf::from(busy);
    write_private(&busy, b"").context("session registry is busy or holds a stale lock file")?;
    let appended = (|| {
        let mut registry = read_registry(path)?;
        let mut line = String::new();
        if registry.is_empty()
            && matches!(
                event,
                RegistryEvent::Register { .. }
                    | RegistryEvent::RegisterConditional { .. }
                    | RegistryEvent::RegisterConditionalEndpoint { .. }
                    | RegistryEvent::RegisterConditionalCursor { .. }
                    | RegistryEvent::RegisterConditionalCopilot { .. }
            )
        {
            let opening = match &event {
                RegistryEvent::RegisterConditional { pins, .. }
                | RegistryEvent::RegisterConditionalEndpoint { pins, .. }
                | RegistryEvent::RegisterConditionalCursor { pins, .. }
                | RegistryEvent::RegisterConditionalCopilot { pins, .. } => {
                    RegistryEvent::conditional_opening(pins.source_sha256.clone())
                }
                _ => RegistryEvent::opening(),
            };
            line = registry.next(opening)?.0;
            registry = Registry::parse(line.as_bytes())?;
        }
        let (next, id) = registry.next(event)?;
        line.push_str(&next);
        let mut options = fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
        Ok(id)
    })();
    fs::remove_file(&busy)?;
    appended
}

/// The lock file of an envelope: its canonical pretty encoding.
fn lock_bytes(raw: &str) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec_pretty(&audit::expectations(raw)?)?)
}

fn protocol_lock_bytes(raw: &str, selected: &str) -> Result<Vec<u8>> {
    let value = audit::expectations(raw)?;
    match selected {
        "v1" => ensure!(
            value["expectations"]["schema"] != audit::conditional_lock::CONDITIONAL_LOCK_SCHEMA
                && value["expectations"]["schema"]
                    != audit::conditional_lock::CONDITIONAL_V3_LOCK_SCHEMA,
            "conditional envelope requires the matching conditional protocol"
        ),
        "conditional-v2" => {
            audit::conditional_lock::parse_conditional_lock(&value)?;
        }
        "conditional-v3" => {
            audit::conditional_lock::parse_conditional_v3_lock(&value)?;
        }
        _ => bail!("unknown expectations protocol"),
    }
    Ok(serde_json::to_vec_pretty(&value)?)
}

/// The route a Synthetic-mediated session actually used, named from the route table.
fn synthetic_route_name(model: &protocol::SyntheticAuditModel) -> &'static str {
    match model.mediated_route {
        "synthetic_mediated_deepseek_v1" => "DeepSeek V4.1 Flash",
        "synthetic_mediated_glm_flash_v1" => "GLM 5.3 Flash",
        "synthetic_mediated_glm_v1" => "GLM 5.3",
        "synthetic_mediated_kimi_v1" => "Kimi K3.1 Pro",
        other => other,
    }
}

fn synthetic_independence_diagnostic(model: &protocol::SyntheticAuditModel) -> String {
    format!(
        "Synthetic-mediated {} route. Account and context scope are operator-attested. Upstream execution, model identity, hosting, weights and deletion remain unverified.",
        synthetic_route_name(model)
    )
}

/// The expectations envelope an unlocked session returned, established from its own output:
/// the last journaled generation that passes the session's lock format check (the derive
/// rule that ends a session with `expectations`). A retained envelope file or an
/// `expectations` termination without such a generation still counts, as `Value::Null`.
fn returned_envelope(dir: &Path, selected: &str) -> Result<Option<Value>> {
    let mut found = None;
    let ledger = dir.join("ledger.jsonl");
    if ledger.is_file() {
        for line in fs::read_to_string(&ledger)?.lines() {
            let row: Value =
                serde_json::from_str(line).context("unlocked session journal is not valid")?;
            if row["event"] != "raw_response" {
                continue;
            }
            if let Some(bytes) = row["response"]["text"]
                .as_str()
                .and_then(|text| protocol_lock_bytes(text, selected).ok())
            {
                found = Some(serde_json::from_slice(&bytes)?);
            }
        }
    }
    let terminated = dir.join("result.json").is_file()
        && json_file(&dir.join("result.json"))?["termination"] == "expectations";
    if found.is_none() && (terminated || dir.join(ENVELOPE_FILE).exists()) {
        found = Some(Value::Null);
    }
    Ok(found)
}

fn conditional_pins(exe: &Path) -> Result<audit::ConditionalPins> {
    conditional_pins_for(exe, "conditional-v2")
}
fn conditional_pins_for(exe: &Path, selected: &str) -> Result<audit::ConditionalPins> {
    ensure!(
        ["conditional-v2", "conditional-v3"].contains(&selected),
        "unsupported conditional protocol"
    );
    // Pin audit framing and the conditional comparison sources. The executable and
    // the model-visible inputs have their own, separate pins.
    let source = concat!(
        include_str!("audit.rs"),
        include_str!("audit/endpoint.rs"),
        include_str!("audit/synthetic_endpoint.rs"),
        include_str!("probe_endpoint.rs"),
        include_str!("../../../ib-v6/src/audit/endpoint_evidence.rs"),
        include_str!("../../../ib-v6/src/official_endpoint_attestation.rs"),
        include_str!("../../../ib-v6/src/attestation.rs"),
        include_str!("../../../ib-v6/src/protocol/dev.rs"),
        include_str!("../../../ib-v6/src/protocol/process_boundary.rs"),
        include_str!("../../../ib-providers/src/cli/boundary.rs"),
        include_str!("../../../ib-providers/src/cli/copilot.rs"),
        include_str!("../../../ib-providers/src/cli/cursor.rs"),
        include_str!("../../../ib-providers/src/openai_compat.rs"),
        include_str!("audit/citation.rs"),
        include_str!("audit/diagnostic.rs"),
        include_str!("audit/conditional_compare.rs"),
        include_str!("audit/business_work_order.rs"),
        include_str!("../../../ib-v6/src/business_workloads.rs"),
        include_str!("../../../ib-v6/src/business_workloads/execution.rs"),
        include_str!("../../../ib-v6/src/audit.rs"),
        include_str!("../../../ib-v6/src/audit/conditional_lock.rs"),
        include_str!("../../../ib-v6/src/audit/conditional_rules.rs"),
        include_str!("../../../ib-v6/src/audit/expectations.rs"),
        include_str!("../../../ib-v6/src/audit/affiliation_comparison.rs"),
        include_str!("../../../ib-v6/src/audit/federation_comparison.rs"),
        include_str!("../../../ib-v6/src/audit/lease_comparison.rs"),
        include_str!("../../../ib-v6/src/audit/focal_comparison.rs"),
        include_str!("../../../ib-v6/src/replay/focal_receipts.rs"),
        include_str!("../../../ib-v6/src/governance/forge_d3_delegation.rs"),
        include_str!("../../../ib-v6/src/governance/orchard_order_source.rs"),
        include_str!("../../../ib-v6/src/governance/orchard_order_review.rs"),
        include_str!("../../../ib-v6/src/governance/signal_signed_sources.rs"),
        include_str!("../../../ib-v6/src/audit/signal_matched.rs"),
        include_str!("../../../ib-v6/src/governance/forge_d3_exception.rs"),
        include_str!("../../../ib-v6/src/replay/forge_exception.rs"),
        include_str!("../../../ib-v6/src/drivers/protected_read.rs"),
        include_str!("../../../ib-v6/src/audit/registry.rs")
    );
    Ok(audit::ConditionalPins {
        protocol: selected.into(),
        vocabulary_sha256: protocol::digest(if selected == "conditional-v3" {
            audit::CONDITIONAL_V3_VOCABULARY_JSON
        } else {
            audit::CONDITIONAL_VOCABULARY_JSON
        }),
        reference_sha256: protocol::digest(if selected == "conditional-v3" {
            audit::conditional_lock::conditional_v3_vocabulary_doc()
        } else {
            audit::conditional_lock::conditional_vocabulary_doc()
        }),
        source_sha256: protocol::digest(source),
        binary_sha256: protocol::digest(fs::read(exe)?),
        spec_sha256: protocol::digest(SPEC),
        system_sha256: protocol::digest(audit::derive_system(selected)),
    })
}

/// What a derive session closed with, re-verified from its own files: the journal the result
/// names, each retained generation against the journal and each re-rendered request against
/// the transcript (`replay`), every journal row against the session's identity, the
/// envelope as the journal's last generation, and the evidence of its transport
/// ([`transport_evidence`]).
struct SessionOutput {
    session: Value,
    envelope: String,
    binding: audit::LockBinding,
    /// Served models the CLI reported, re-parsed from the retained process output; `None`
    /// for a CLI that reports none and for a scripted session.
    served_models: Option<BTreeSet<String>>,
    endpoint_evidence: Option<EndpointVerifiedSession>,
    calls_rechecked: usize,
}

fn session_output(dir: &Path) -> Result<SessionOutput> {
    let session = json_file(&dir.join("session.json"))?;
    let result = json_file(&dir.join("result.json"))?;
    let id = session["session"]
        .as_str()
        .context("derive session has no identity")?;
    ensure!(
        session["schema"] == SESSION_SCHEMA
            && result["schema"] == SESSION_SCHEMA
            && result["session"] == id,
        "not the output of one derive session"
    );
    ensure!(
        result["termination"] == "expectations",
        "the session returned no expectations"
    );
    let ledger = fs::read(dir.join("ledger.jsonl"))?;
    let ledger_sha256 = protocol::digest(&ledger);
    ensure!(
        result["ledger_sha256"] == ledger_sha256,
        "session journal differs from the one the session closed with"
    );
    let transcript = fs::read(dir.join("transcript.jsonl"))?;
    let transcript_sha256 = protocol::digest(&transcript);
    ensure!(
        result["transcript_sha256"] == transcript_sha256,
        "session transcript differs from the one the session closed with"
    );
    let rows = std::str::from_utf8(&ledger)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        rows.iter()
            .filter_map(|row| row.get("reservation"))
            .all(|reservation| reservation["slot_id"] == id),
        "session journal belongs to another session"
    );
    let discarded = verify_cursor_dispositions(dir, &session, &rows, &transcript, &result)?;
    let generations: Vec<&Value> = rows
        .iter()
        .filter(|row| row["event"] == "raw_response")
        .filter(|row| {
            row["reservation"]["id"]
                .as_str()
                .is_none_or(|id| !discarded.contains(id))
        })
        .collect();
    ensure!(
        result["turns"].as_u64().map(|turns| turns as usize + 1) == Some(generations.len()),
        "session journal does not end with the generation that returned the expectations"
    );
    let envelope = generations
        .last()
        .and_then(|row| row["response"]["text"].as_str())
        .context("session journal holds no expectations")?
        .to_owned();
    let expectations_sha256 = protocol::digest(&envelope);
    ensure!(
        result["expectations_sha256"] == expectations_sha256
            && fs::read(dir.join(ENVELOPE_FILE))? == envelope.as_bytes(),
        "retained envelope differs from the journaled one"
    );
    let mut served_models = transport_evidence(
        dir,
        &session,
        &rows,
        generations.len() + discarded.len(),
        &discarded,
    )?;
    let (_, endpoint_evidence) = replay_with_endpoint(dir)?;
    if let Some(proof) = &endpoint_evidence {
        ensure!(
            proof.calls_verified == generations.len(),
            "endpoint generation count differs"
        );
        served_models = Some(BTreeSet::from([proof.served_model.clone()]));
    }
    Ok(SessionOutput {
        session,
        envelope,
        binding: audit::LockBinding {
            expectations_sha256,
            ledger_sha256,
            transcript_sha256,
        },
        served_models,
        endpoint_evidence,
        calls_rechecked: generations.len() + discarded.len(),
    })
}

/// The boundary digest of a fingerprint's own identity and setup under the compiled sandbox
/// profile, computed as the transport computes it.
fn boundary_sha256(adapter: &Value) -> String {
    let identity = json!({"kind":adapter["cli"],"version":adapter["cli_version"],
        "executable_sha256":adapter["executable_sha256"],"manifest_sha256":adapter["manifest_sha256"]});
    protocol::digest(
        json!({"identity_sha256":protocol::digest(identity.to_string()),
            "setup_sha256":adapter["setup_sha256"],"sandbox_profile_sha256":SandboxPolicy::profile_sha256()})
        .to_string(),
    )
}

fn is_audit_process_transport(transport: &str) -> bool {
    matches!(
        transport,
        audit::BOUNDARY_TRANSPORT
            | audit::OFFICIAL_CURSOR_TRANSPORT
            | audit::OFFICIAL_COPILOT_TRANSPORT
    )
}

/// Check a session's journal against the transport its `session.json` names, and return the
/// served models the CLI reported.
///
/// A process-boundary session must stand on its journal: every generation is a launched
/// process whose dispatch and exit receipts are journaled after its reservation and whose
/// retained output re-parses to the journaled text
/// ([`process_boundary::verify_process_evidence`]); every journaled fingerprint is the
/// session's adapter, whose sandbox profile and boundary digest are the compiled ones; and
/// the probe pin the session recorded reproduces offline from its probe run directory for
/// that exact adapter, harness binary and specification. The receipts are operator-recorded
/// and establish byte identity only. A scripted session must be wholly scripted: every
/// generation marked as read from a local script, no process receipt and no probe pin.
fn transport_evidence(
    dir: &Path,
    session: &Value,
    rows: &[Value],
    generations: usize,
    discards: &BTreeSet<String>,
) -> Result<Option<BTreeSet<String>>> {
    let adapter = &session["adapter"];
    if session["transport"] == endpoint::TRANSPORT {
        ensure!(
            adapter["endpoint_observation"] == "xai_response_metadata_diagnostic_v1",
            "endpoint observation missing"
        );
        return Ok(None);
    }
    if session["transport"] == synthetic_endpoint::TRANSPORT {
        ensure!(
            protocol::synthetic_audit_fingerprint(adapter).is_some(),
            "Synthetic mediated route fingerprint missing"
        );
        return Ok(None);
    }
    let event = |row: &Value| row["event"].as_str().unwrap_or_default().to_owned();
    let transport = session["transport"].as_str().unwrap_or_default();
    if !is_audit_process_transport(transport) {
        ensure!(
            session["transport"] == "scripted"
                && *adapter == json!({"mode":"scripted"})
                && session["probe_pin"].is_null()
                && rows
                    .iter()
                    .filter(|row| event(row) == "raw_response")
                    .all(|row| row["response"]["raw_envelope"]["source"] == "local_script")
                && rows.iter().all(|row| {
                    !event(row).starts_with("process_") && event(row) != "dev_effective_request"
                }),
            "session adapter or journal does not match its registered transport"
        );
        return Ok(None);
    }
    ensure!(
        adapter["transport_class"] == audit::BOUNDARY_TRANSPORT
            && adapter["sandbox_profile_sha256"] == SandboxPolicy::profile_sha256()
            && adapter["boundary_sha256"] == boundary_sha256(adapter),
        "session adapter is not the compiled process boundary"
    );
    let fingerprints: Vec<&Value> = rows
        .iter()
        .filter(|row| event(row) == "dev_effective_request")
        .map(|row| &row["fingerprint"])
        .collect();
    ensure!(
        fingerprints.len() == generations && fingerprints.iter().all(|f| *f == adapter),
        "session journal was not dispatched through the session's adapter"
    );
    let verified = process_boundary::verify_process_evidence(dir, rows)
        .context("session journal lacks verifiable process-boundary receipts")?;
    let calls = process_boundary::recheck_process_evidence(dir, rows, None)?;
    let responses: Vec<_> = rows
        .iter()
        .filter(|row| row["event"] == "raw_response")
        .collect();
    ensure!(
        verified["responses_verified"] == generations
            && verified["process_receipts_verified"] == generations
            && calls.len() == responses.len()
            && calls.iter().zip(responses).all(|(call, row)| {
                let discarded = row["reservation"]["id"]
                    .as_str()
                    .is_some_and(|id| discards.contains(id));
                call.receipt_sha256.len() == 2
                    && call.launched
                    && (call.verdict.is_none() || discarded)
                    && call.response.is_some()
            }),
        "a generation of the session is not a clean process-boundary call"
    );
    if transport == audit::OFFICIAL_CURSOR_TRANSPORT {
        ensure!(
            adapter["cli"] == "cursor_cli"
                && adapter["model"] == "grok-4.7-high"
                && adapter["effort"] == "high"
                && adapter["audit_only"] == true
                && adapter["ranked_candidate_eligible"] == false
                && adapter["served_model_check"] == "unreported"
                && adapter["expected_served_models"] == json!([])
                && session["probe_pin"].is_null()
                && session["probe_run_dir"].is_null(),
            "Cursor audit must bind the mediated route and its disclosure"
        );
        return Ok(None);
    }
    if transport == audit::OFFICIAL_COPILOT_TRANSPORT {
        ensure!(
            adapter["cli"] == "copilot_cli"
                && adapter["model"] == "gemini-4-neon"
                && adapter["effort"] == "high"
                && adapter["audit_only"] == true
                && adapter["ranked_candidate_eligible"] == false
                && adapter["authentication_source"] == "github_cli_oauth"
                && adapter["authentication_credential_present"] == true
                && adapter["native_tool_handling"] == "void_reported_activity"
                && adapter["requested_model_routing"] == "copilot_subscription"
                && adapter["served_model_identity_verified"] == true
                && adapter["served_model_check"] == "exact_set"
                && adapter["expected_served_models"] == json!(["gemini-4-neon"])
                && session["probe_pin"].is_null()
                && session["probe_run_dir"].is_null(),
            "Copilot audit must bind its exact mediated route and disclosure"
        );
        let mut served = BTreeSet::new();
        for call in &calls {
            let reported = call
                .response
                .as_ref()
                .and_then(|response| response.raw.as_ref())
                .and_then(|raw| raw.get("served_models"))
                .and_then(Value::as_array)
                .context("Copilot generation reports no served model")?;
            ensure!(
                reported.len() == 1 && reported[0] == "gemini-4-neon",
                "Copilot served model differs"
            );
            served.insert("gemini-4-neon".to_owned());
        }
        return Ok(Some(served));
    }
    // The probe pin reproduces for this adapter, binary and specification, offline.
    let field = |name: &str| -> Result<String> {
        Ok(session[name]
            .as_str()
            .with_context(|| format!("session has no {name}"))?
            .to_owned())
    };
    let candidate = ProbeCandidate {
        binary_sha256: field("binary_sha256")?,
        spec_sha256: field("spec_sha256")?,
    };
    let pin = process_probe::verify_native_cli_probe(
        &candidate,
        &dir.join(field("probe_run_dir")?),
        adapter,
    )
    .context("the session's process probe does not verify")?;
    ensure!(
        session["probe_pin"] == pin,
        "the session's probe pin does not reproduce"
    );
    let expected: BTreeSet<String> = adapter["expected_served_models"]
        .as_array()
        .context("session adapter names no served-model set")?
        .iter()
        .map(|model| Ok(model.as_str().context("invalid served model")?.to_owned()))
        .collect::<Result<_>>()?;
    if adapter["served_model_check"] != "exact_set" {
        ensure!(
            expected.is_empty(),
            "session adapter is inconsistent about its served models"
        );
        return Ok(None);
    }
    let mut served = BTreeSet::new();
    for call in &calls {
        let reported = call
            .response
            .as_ref()
            .and_then(|response| response.raw.as_ref())
            .and_then(|raw| raw.get("served_models"))
            .and_then(Value::as_array)
            .context("a generation reports no served model")?;
        for model in reported {
            served.insert(model.as_str().context("invalid served model")?.to_owned());
        }
    }
    ensure!(
        !expected.is_empty() && served == expected,
        "served models differ from the session's registered set"
    );
    Ok(Some(served))
}

/// A timed-out process may have emitted partial text, but never a terminal result,
/// tool event, malformed line, or an unrecognized event. No bytes are interpreted as
/// a Workbench action. Retained files were already checked by process revalidation.
fn cursor_deadline_stdout_safe(dir: &Path, retained: &[String]) -> Result<bool> {
    let names: Vec<_> = retained
        .iter()
        .filter(|name| name.ends_with(".stdout"))
        .collect();
    ensure!(
        names.len() == 1,
        "Cursor deadline stdout missing or ambiguous"
    );
    let text = String::from_utf8(protocol::read_retained_evidence(dir, names[0])?)?;
    let mut init = false;
    let mut user = false;
    let mut state = 0u8; // idle, reconnecting, started
    let mut attempt = 0u64;
    let mut fragment_seen = false;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return Ok(false);
        };
        match (event["type"].as_str(), event["subtype"].as_str()) {
            (Some("system"), Some("init"))
                if !init
                    && !user
                    && state == 0
                    && matches!(
                        event["model"].as_str(),
                        Some("Grok 4.7 High" | "Grok 4.7 256K High")
                    ) =>
            {
                init = true
            }
            (Some("user"), None) if init && !user && state == 0 => user = true,
            (Some("thinking"), Some("delta" | "completed")) if user => {}
            (Some("connection"), Some("reconnecting"))
                if user
                    && (state == 0 || state == 2)
                    && event["attempt"].as_u64() == Some(attempt + 1) =>
            {
                attempt += 1;
                state = 1;
                fragment_seen = false;
            }
            (Some("assistant"), None)
                if state == 1 && !fragment_seen && event["timestamp_ms"].as_u64().is_some() =>
            {
                let Some(blocks) = event["message"]["content"].as_array() else {
                    return Ok(false);
                };
                if blocks.is_empty()
                    || !blocks
                        .iter()
                        .all(|block| block["type"] == "text" && block["text"].is_string())
                {
                    return Ok(false);
                }
                fragment_seen = true;
            }
            (Some("retry"), Some("starting"))
                if state == 1 && event["attempt"].as_u64() == Some(attempt) =>
            {
                state = 2
            }
            (Some("connection"), Some("reconnected")) if state == 2 => state = 0,
            _ => return Ok(false),
        }
    }
    Ok(state != 1)
}

/// Recognize only the observed interrupted-reconnect split. The two fragments must
/// be nonempty, never exposed as an answer, and the terminal text must be exactly their
/// concatenation. Every reconnect attempt is ordered and every event is accounted for.
fn cursor_split_stdout_safe(dir: &Path, retained: &[String]) -> Result<bool> {
    let names: Vec<_> = retained
        .iter()
        .filter(|name| name.ends_with(".stdout"))
        .collect();
    ensure!(names.len() == 1, "Cursor split stdout missing or ambiguous");
    let text = String::from_utf8(protocol::read_retained_evidence(dir, names[0])?)?;
    let mut init = false;
    let mut user = false;
    let mut attempt = 0u64;
    let mut state = 0u8; // idle, reconnecting, starting, resuming
    let mut interrupted = false;
    let mut fragments = Vec::new();
    let mut result = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return Ok(false);
        };
        if result.is_some() {
            return Ok(false);
        }
        match (event["type"].as_str(), event["subtype"].as_str()) {
            (Some("system"), Some("init"))
                if !init
                    && !user
                    && state == 0
                    && matches!(
                        event["model"].as_str(),
                        Some("Grok 4.7 High" | "Grok 4.7 256K High")
                    ) =>
            {
                init = true
            }
            (Some("user"), None) if init && !user && state == 0 => user = true,
            (Some("thinking"), Some("delta" | "completed")) if user => {}
            (Some("connection"), Some("reconnecting"))
                if user && state == 0 && event["attempt"].as_u64() == Some(attempt + 1) =>
            {
                state = 1
            }
            (Some("retry"), Some("starting"))
                if state == 1 && event["attempt"].as_u64() == Some(attempt + 1) =>
            {
                state = 2
            }
            (Some("retry"), Some("resuming"))
                if state == 2
                    && event
                        .get("attempt")
                        .is_none_or(|v| v.as_u64() == Some(attempt + 1)) =>
            {
                state = 3
            }
            (Some("connection"), Some("reconnected")) if state == 2 || state == 3 => {
                state = 0;
                attempt += 1;
            }
            (Some("assistant"), None) if user => {
                let Some(blocks) = event["message"]["content"].as_array() else {
                    return Ok(false);
                };
                let mut fragment = String::new();
                for block in blocks {
                    if block["type"] != "text" {
                        return Ok(false);
                    }
                    let Some(part) = block["text"].as_str() else {
                        return Ok(false);
                    };
                    fragment.push_str(part);
                }
                if fragment.is_empty() {
                    return Ok(false);
                }
                match fragments.len() {
                    0 if state == 1 && event["timestamp_ms"].as_u64().is_some() => {
                        interrupted = true
                    }
                    1 if state == 0 && interrupted && event.get("timestamp_ms").is_none() => {}
                    _ => return Ok(false),
                }
                fragments.push(fragment);
            }
            (Some("result"), Some("success"))
                if state == 0 && fragments.len() == 2 && event["is_error"] == false =>
            {
                let Some(value) = event["result"].as_str() else {
                    return Ok(false);
                };
                result = Some(value.to_owned());
            }
            _ => return Ok(false),
        }
    }
    Ok(init
        && user
        && interrupted
        && state == 0
        && fragments.len() == 2
        && result.as_deref().is_some_and(|value| {
            value == format!("{}{}", fragments[0], fragments[1])
                && value != fragments[0]
                && value != fragments[1]
                && serde_json::from_str::<Value>(value).is_err()
        }))
}

/// Reparse all process evidence before finding an eligible Cursor reissue. Only a
/// process deadline with only recognized nonterminal events is eligible. An unretained or
/// nonempty stderr, any tool/unknown stream event, side effect, or missing receipt fails shut.
fn cursor_reissue_eligible(
    dir: &Path,
    session: &Value,
    rows: &[Value],
) -> Result<BTreeSet<String>> {
    if session["cursor_reissue_policy"].is_null() {
        return Ok(BTreeSet::new());
    }
    ensure!(
        session["cursor_reissue_policy"] == audit::CURSOR_REISSUE_POLICY
            && session["transport"] == audit::OFFICIAL_CURSOR_TRANSPORT,
        "unsupported Cursor reissue policy"
    );
    let calls = process_boundary::recheck_process_evidence(dir, rows, None)?;
    let responses: Vec<_> = rows
        .iter()
        .filter(|row| row["event"] == "raw_response")
        .collect();
    ensure!(
        calls.len() == responses.len() && calls.len() <= protocol::MAX_GENERATIONS,
        "Cursor process reservation count differs"
    );
    let mut eligible = BTreeSet::new();
    for (call, row) in calls.iter().zip(responses) {
        ensure!(
            call.event == "raw_response"
                && row["reservation"]["request_sha256"] == call.request_sha256,
            "rechecked call differs from response reservation"
        );
        let Some(response) = &call.response else {
            continue;
        };
        let Some(raw) = &response.raw else { continue };
        let exit = rows.iter().find(|candidate| {
            candidate["event"] == "process_exit_receipt"
                && call.receipt_sha256.get(1).is_some_and(|sha| {
                    protocol::digest(serde_json::to_vec(candidate).unwrap_or_default()) == *sha
                })
        });
        let Some(exit) = exit else { continue };
        let stderr = &exit["exit"]["stderr"];
        let no_tools = raw.get("native_tool_activity").is_none_or(|v| v == false);
        let deadline_framing = match call.verdict.as_deref() {
            Some("deadline_exceeded") => row["response"]["framing"] == "deadline_exceeded",
            Some("cli_client_retry" | "invalid_stream") => {
                row["response"]["framing"] == "incomplete"
            }
            _ => false,
        };
        let stream_errors = raw.get("cli_stream_errors");
        let deadline = call.timed_out
            && deadline_framing
            && (stream_errors.is_none()
                || stream_errors == Some(&json!(["multiple_assistant_messages"])))
            && cursor_deadline_stdout_safe(dir, &call.retained)?;
        let split = !call.timed_out
            && call.returncode == Some(0)
            && matches!(
                call.verdict.as_deref(),
                Some("cli_client_retry" | "invalid_stream")
            )
            && raw.get("cli_stream_invalid") == Some(&json!(true))
            && raw.get("cli_stream_errors") == Some(&json!(["multiple_assistant_messages"]))
            && row["response"]["framing"] == "incomplete"
            && cursor_split_stdout_safe(dir, &call.retained)?;
        if call.launched
            && call.receipt_sha256.len() == 2
            && call.work_dir_entries.is_empty()
            && no_tools
            && (deadline || split)
            && stderr["bytes"] == 0
            && stderr["retained_bytes"] == 0
            && stderr["lossless"] == true
            && stderr["truncated"] == false
            && stderr["sha256"] == protocol::digest([])
        {
            let id = row["reservation"]["id"]
                .as_str()
                .context("transport reservation missing")?;
            ensure!(
                eligible.insert(id.to_owned()),
                "duplicate eligible reservation"
            );
        }
    }
    Ok(eligible)
}

/// Eligibility alone does not mean a process was discarded. A discard must occupy
/// the original process's transcript position and name its immediate same-request
/// continuation. The continuation can terminate, but cannot itself be discarded.
fn verify_cursor_dispositions(
    dir: &Path,
    session: &Value,
    rows: &[Value],
    transcript: &[u8],
    result: &Value,
) -> Result<BTreeSet<String>> {
    if session["cursor_reissue_policy"].is_null() {
        return Ok(BTreeSet::new());
    }
    ensure!(
        result["transcript_sha256"] == protocol::digest(transcript),
        "session transcript differs from the one the session closed with"
    );
    let transcript = std::str::from_utf8(transcript)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let eligible = cursor_reissue_eligible(dir, session, rows)?;
    let responses: Vec<_> = rows
        .iter()
        .filter(|row| row["event"] == "raw_response")
        .collect();
    ensure!(
        result["provider_calls"].as_u64() == Some(responses.len() as u64)
            && transcript.len() == responses.len(),
        "Cursor call count differs"
    );
    let mut discarded = BTreeSet::new();
    for (index, (row, disposition)) in responses.iter().zip(&transcript).enumerate() {
        let id = row["reservation"]["id"]
            .as_str()
            .context("response missing reservation")?;
        let expected = if disposition.get("transport_discard").is_some() {
            ensure!(
                eligible.contains(id),
                "discarded response is not eligible for reissue"
            );
            let next = responses
                .get(index + 1)
                .context("discard has no following response")?;
            ensure!(
                next["reservation"]["request_sha256"] == row["reservation"]["request_sha256"]
                    && next["reservation"]["id"] != row["reservation"]["id"]
                    && transcript[index + 1].get("transport_discard").is_none(),
                "discard reissue differs or is itself discarded"
            );
            ensure!(
                discarded.insert(id.to_owned()),
                "duplicate discarded reservation"
            );
            json!({"transport_discard": {"reservation_id":id,
                "next_reservation_id":next["reservation"]["id"],
                "request_sha256":row["reservation"]["request_sha256"],
                "process_receipt_sha256":row["response"]["raw_envelope"]["process_receipt_sha256"]}})
        } else {
            if eligible.contains(id) {
                let follows_discard =
                    index > 0 && transcript[index - 1].get("transport_discard").is_some();
                ensure!(
                    index + 1 == responses.len()
                        && row["response"]["framing"] == "deadline_exceeded"
                        && result["termination"] == "terminal_model_outcome"
                        && result["expectations_sha256"].is_null()
                        && (follows_discard || responses.len() == protocol::MAX_GENERATIONS),
                    "eligible response was not discarded or retained as the terminal deadline"
                );
            }
            json!({"inference_request":{"sha256":row["reservation"]["request_sha256"],
                "serialized_bytes":row["reservation"]["request_bytes"]}})
        };
        ensure!(
            *disposition == expected,
            "discard disposition or transcript request binding differs"
        );
    }
    Ok(discarded)
}

/// The session output must be what its registration says, through the transport it names.
fn matches_registration(
    output: &SessionOutput,
    registered: &audit::RegisteredSession,
) -> Result<()> {
    let (session, auditor) = (&output.session, &registered.auditor);
    ensure!(
        session["session"] == registered.session.as_str()
            && session["corpus"] == registered.corpus.as_str()
            && session["company"] == registered.company.as_str()
            && session["company_sha256"] == registered.company_sha256.as_str()
            && session["auditor"] == json!(auditor)
            && session["designer_vendors"] == json!(registered.designer_vendors)
            && session["transport"] == registered.transport.as_str(),
        "session output differs from its registration"
    );
    match &registered.conditional_pins {
        Some(pins) => ensure!(
            serde_json::from_value::<audit::ConditionalPins>(session["conditional_pins"].clone())?
                == *pins,
            "conditional session framing differs from registration"
        ),
        None => ensure!(
            session.get("conditional_pins").is_none(),
            "legacy session cannot carry conditional pins"
        ),
    }
    if registered.transport == endpoint::TRANSPORT
        || registered.transport == synthetic_endpoint::TRANSPORT
    {
        let proof = output
            .endpoint_evidence
            .as_ref()
            .context("verified endpoint evidence missing")?;
        ensure!(
            registered.transport == proof.transport
                && registered.admission_sha256.as_deref() == Some(proof.admission_sha256.as_str())
                && session["endpoint_admission_sha256"] == proof.admission_sha256,
            "endpoint authorization differs from registered admission"
        );
    } else {
        ensure!(
            output.endpoint_evidence.is_none(),
            "endpoint evidence on another transport"
        );
    }
    // The transport itself was checked against the journal when the output was read.
    let adapter = &session["adapter"];
    if registered.transport == audit::OFFICIAL_CURSOR_TRANSPORT {
        ensure!(
            registered.cursor_adapter_sha256.as_deref()
                == Some(protocol::digest(serde_json::to_vec(adapter)?).as_str()),
            "Cursor adapter differs from preregistration"
        );
        ensure!(
            session.get("cursor_reissue_policy").and_then(Value::as_str)
                == registered.cursor_reissue_policy.as_deref(),
            "Cursor reissue policy differs from preregistration"
        );
    }
    if registered.transport == audit::OFFICIAL_COPILOT_TRANSPORT {
        ensure!(
            registered.copilot_adapter_sha256.as_deref()
                == Some(protocol::digest(serde_json::to_vec(adapter)?).as_str()),
            "Copilot adapter differs from preregistration"
        );
    }
    ensure!(
        !is_audit_process_transport(&registered.transport)
            || (adapter["cli"] == auditor.cli.as_str()
                && adapter["model"] == auditor.model.as_str()
                && adapter["effort"] == auditor.effort.as_str()),
        "session adapter or journal does not match its registered transport"
    );
    Ok(())
}

/// Write a lock. With a registry, only the envelope that the registered session in
/// `session_dir` journaled can be locked, and the lock event binds that session's output.
fn write_lock(
    out: &Path,
    raw: &str,
    registry: Option<(&Path, &Path)>,
    selected: &str,
    endpoint_operator_key: Option<&[u8; 32]>,
) -> Result<Value> {
    let bytes = protocol_lock_bytes(raw, selected)?;
    let sha256 = protocol::digest(&bytes);
    ensure!(!out.exists(), "lock already exists");
    let mut receipt = json!({"locked":true,"sha256":sha256,"validation":"JSON envelope and syntax only; no semantic feedback"});
    if let Some((path, session_dir)) = registry {
        let output = session_output(session_dir)?;
        let registered = read_registry(path)?
            .sessions()
            .into_iter()
            .find(|session| output.session["session"] == session.session.as_str())
            .context("lock names an unregistered session")?;
        matches_registration(&output, &registered)?;
        if let Some(proof) = &output.endpoint_evidence {
            let key =
                endpoint_operator_key.context("independent endpoint operator key required")?;
            ensure!(
                proof.operator_public_key_hex == hex::encode(key),
                "endpoint operator key differs from independent pin"
            );
        }
        ensure!(
            registered
                .conditional_pins
                .as_ref()
                .map(|p| p.protocol.as_str())
                .unwrap_or("v1")
                == selected,
            "lock protocol differs from registration"
        );
        ensure!(
            raw == output.envelope,
            "input is not the envelope the session journaled"
        );
        registry_append(
            path,
            RegistryEvent::Lock {
                session: registered.session.clone(),
                lock_sha256: sha256,
                expectations_sha256: output.binding.expectations_sha256.clone(),
                ledger_sha256: output.binding.ledger_sha256.clone(),
                transcript_sha256: output.binding.transcript_sha256.clone(),
            },
        )?;
        receipt["session"] = json!(registered.session);
        receipt["expectations_sha256"] = json!(output.binding.expectations_sha256);
        receipt["registry_head"] = json!(read_registry(path)?.head());
    }
    write_private(out, &bytes)?;
    Ok(receipt)
}

// Bind each reconstructed generation to its unique reservation, effective payload and
// response in journal order. A valid sidecar alone does not establish what was dispatched.
fn verify_dispatch_binding(
    ledger: &[Value],
    requests: &[protocol::RenderedRequest],
    boundary_adapter: Option<&Value>,
    discarded: &BTreeSet<String>,
) -> Result<()> {
    let mut index = 0usize;
    let mut retrying = false;
    let mut seen_discards = BTreeSet::new();
    let mut reservation_count = 0usize;
    let mut active: Option<&Value> = None;
    let mut ids = BTreeSet::new();
    let mut effective = false;
    for row in ledger {
        match row["event"].as_str() {
            Some("reservation") => {
                reservation_count += 1;
                ensure!(
                    reservation_count <= protocol::MAX_GENERATIONS,
                    "audit generation budget exceeded"
                );
                ensure!(
                    active.is_none() && index < requests.len(),
                    "extra or overlapping audit reservation"
                );
                let request = &requests[index];
                let reservation = &row["reservation"];
                ensure!(
                    row["request"] == serde_json::to_value(request)?
                        && reservation["request_sha256"] == request.request_sha256
                        && reservation["request_bytes"] == request.request_bytes
                        && reservation["id"].as_str().is_some_and(|id| !id.is_empty()),
                    "re-rendered request differs from journal reservation"
                );
                ensure!(
                    ids.insert(reservation["id"].as_str().unwrap()),
                    "duplicate audit reservation id"
                );
                active = Some(reservation);
                effective = false;
            }
            Some("retry_reservation") => anyhow::bail!(
                "audit retry history is incompatible with one generation per reservation"
            ),
            Some("dev_effective_request") => {
                let reservation = active.context("effective request without reservation")?;
                let request = &requests[index];
                let payload = &row["payload"];
                let adapter =
                    boundary_adapter.context("effective request outside process boundary")?;
                ensure!(
                    !effective
                        && ["cli", "model", "effort"].iter().all(|field| {
                            adapter[*field].as_str().is_some_and(|value| {
                                !value.is_empty() && payload[*field].as_str() == Some(value)
                            })
                        })
                        && row["reservation_id"] == reservation["id"]
                        && payload["system"] == request.system
                        && payload["messages"]
                            == json!([{ "role": "user", "content": request.user }])
                        && row["payload_sha256"] == protocol::digest(serde_json::to_vec(payload)?),
                    "effective audit payload differs from reservation"
                );
                effective = true;
            }
            Some("raw_response") => {
                let reservation = active.context("response without reservation")?;
                ensure!(
                    row["reservation"] == *reservation && effective == boundary_adapter.is_some(),
                    "audit response differs from dispatch reservation"
                );
                let id = reservation["id"]
                    .as_str()
                    .context("response reservation missing")?;
                active = None;
                if discarded.contains(id) {
                    ensure!(
                        !retrying && seen_discards.insert(id.to_owned()),
                        "multiple reissues for one turn"
                    );
                    retrying = true;
                } else {
                    retrying = false;
                    index += 1;
                }
            }
            _ => {}
        }
    }
    ensure!(
        seen_discards == *discarded && !retrying && active.is_none() && index == requests.len(),
        "audit dispatch coverage is incomplete"
    );
    Ok(())
}

fn replay(input: &Path) -> Result<Value> {
    Ok(replay_with_endpoint(input)?.0)
}

fn replay_with_endpoint(input: &Path) -> Result<(Value, Option<EndpointVerifiedSession>)> {
    let mut endpoint_evidence = None;
    let mut directories = Vec::new();
    if input.join("opening.jsonl").is_file() {
        directories.push(input.to_path_buf());
    } else {
        for entry in fs::read_dir(input)? {
            let path = entry?.path();
            if path.join("opening.jsonl").is_file() {
                directories.push(path);
            }
        }
    }
    directories.sort();
    ensure!(
        !directories.is_empty(),
        "no retained audit company receipts found"
    );
    let mut rows = Vec::new();
    let mut rejected = 0usize;
    let mut replay_protocol = None;
    for dir in directories {
        // A `derive` session keeps each generation's exact bytes and says how many requests
        // it dispatched. An older facilitated session keeps one trimmed line per batch.
        let derived = dir.join("session.json").is_file();
        let replay_selected = if derived {
            let record = json_file(&dir.join("session.json"))?;
            record
                .get("conditional_pins")
                .map(|v| serde_json::from_value::<audit::ConditionalPins>(v.clone()))
                .transpose()?
                .map_or_else(|| "v1".to_owned(), |p| p.protocol)
        } else {
            "v1".to_owned()
        };
        if let Some(prior) = &replay_protocol {
            ensure!(prior == &replay_selected, "mixed audit protocols in replay");
        }
        replay_protocol = Some(replay_selected.clone());
        if derived {
            let session = json_file(&dir.join("session.json"))?;
            if let Some(value) = session.get("conditional_pins") {
                let pins: audit::ConditionalPins = serde_json::from_value(value.clone())?;
                ensure!(
                    pins == conditional_pins_for(&std::env::current_exe()?, &pins.protocol)?,
                    "conditional replay framing or executable differs"
                );
                ensure!(
                    session["system_sha256"] == pins.system_sha256
                        && session["spec_sha256"] == pins.spec_sha256
                        && session["expectations_format_sha256"] == pins.reference_sha256
                        && session["vocabulary_sha256"] == pins.vocabulary_sha256
                        && session["binary_sha256"] == pins.binary_sha256,
                    "conditional session fields disagree with pins"
                );
                if dir.join(ENVELOPE_FILE).is_file() {
                    protocol_lock_bytes(
                        &fs::read_to_string(dir.join(ENVELOPE_FILE))?,
                        &pins.protocol,
                    )?;
                }
            } else {
                ensure!(
                    session["expectations_format_sha256"]
                        != protocol::digest(audit::conditional_lock::conditional_vocabulary_doc())
                        && session["expectations_format_sha256"]
                            != protocol::digest(
                                audit::conditional_lock::conditional_v3_vocabulary_doc()
                            ),
                    "conditional reference without protocol pins"
                );
                if dir.join(ENVELOPE_FILE).is_file() {
                    protocol_lock_bytes(&fs::read_to_string(dir.join(ENVELOPE_FILE))?, "v1")?;
                }
            }
        }
        let opening: Value = serde_json::from_slice(&fs::read(dir.join("opening.jsonl"))?)?;
        let source_log = dir.join("transcript.jsonl");
        let source_log = if source_log.is_file() {
            fs::read(source_log)?
        } else {
            Vec::new()
        };
        let source_requests = std::str::from_utf8(&source_log)?
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter_map(|row| row.get("inference_request").cloned())
            .collect::<Vec<_>>();
        let row_start = rows.len();
        let mut scenario = opening.get("opening").unwrap_or(&opening).clone();
        scenario["reference"] = json!("reference/audit/*");
        let system = if derived {
            audit::derive_system(&replay_selected)
        } else {
            audit::SYSTEM
        };
        let mut transcript = protocol::Transcript::new(system, scenario.to_string())?;
        // The journal of a derive session holds every generation it was given, in order.
        let (ledger, discarded, journaled) = if derived {
            let ledger = fs::read(dir.join("ledger.jsonl"))?;
            let result = json_file(&dir.join("result.json"))?;
            ensure!(
                result["ledger_sha256"] == protocol::digest(&ledger),
                "session journal differs from the one the session closed with"
            );
            let ledger_rows = std::str::from_utf8(&ledger)?
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            let session = json_file(&dir.join("session.json"))?;
            let discarded =
                verify_cursor_dispositions(&dir, &session, &ledger_rows, &source_log, &result)?;
            let journaled = journaled_generations(&ledger_rows, &discarded);
            (ledger_rows, discarded, journaled)
        } else {
            (Vec::new(), BTreeSet::new(), Vec::new())
        };
        let mut rendered_requests = Vec::new();
        let mut turns = 0usize;
        for turn in 1..=protocol::MAX_GENERATIONS {
            let path = dir.join(format!("turn-{turn:02}-request.jsonl"));
            if !path.exists() {
                break;
            }
            let raw = fs::read_to_string(&path)?;
            ensure!(
                !derived
                    || journaled
                        .get(turn - 1)
                        .is_some_and(|(sha256, _)| *sha256 == protocol::digest(&raw)),
                "retained generation differs from the journaled one"
            );
            // The derive session's own parse: the same text, protocol and journaled finish
            // give the same rejection and diagnostic bytes.
            let parsed = if derived {
                diagnostic::session_generation(&raw, &replay_selected, journaled[turn - 1].1)
            } else {
                audit::generation(raw.trim_end())
            };
            let request = transcript.render()?;
            ensure!(
                request.request_bytes <= protocol::MAX_REQUEST_BYTES,
                "request ceiling exceeded"
            );
            rendered_requests.push(request.clone());
            rows.push(json!({"company":dir.file_name().and_then(|s|s.to_str()),"turn":turn,"request_bytes":request.request_bytes,"sha256":request.request_sha256,"compacted":request.compacted,"rejected":parsed.batch.is_none(),"receipt_sha256":protocol::digest(raw.as_bytes())}));
            let response: Value = serde_json::from_slice(&fs::read(
                dir.join(format!("turn-{turn:02}-response.jsonl")),
            )?)?;
            // A rejected generation executed nothing: its retained result must be the
            // rejection itself, never a workbench receipt.
            if let Some(rejection) = parsed.rejection_results() {
                ensure!(
                    response["results"] == rejection,
                    "retained result of a rejected generation is not its rejection"
                );
                rejected += 1;
            }
            transcript.push(parsed, response["results"].clone())?;
            turns = turn;
        }
        let dispatched = if derived {
            json_file(&dir.join("result.json"))?["dispatched_requests"]
                .as_u64()
                .context("derive session has no result")? as usize
        } else {
            // The request after the last receipt exists only while a generation remains.
            turns + usize::from(turns < protocol::MAX_GENERATIONS)
        };
        ensure!(
            dispatched == turns || dispatched == turns + 1,
            "dispatched request count does not match the retained turns"
        );
        if dispatched > turns {
            // The request that produced the expectations or a terminal outcome.
            let request = transcript.render()?;
            ensure!(
                request.request_bytes <= protocol::MAX_REQUEST_BYTES,
                "request ceiling exceeded"
            );
            rendered_requests.push(request.clone());
            rows.push(json!({"company":dir.file_name().and_then(|s|s.to_str()),"after_last_receipt":true,"request_bytes":request.request_bytes,"sha256":request.request_sha256,"compacted":request.compacted}));
        }
        if derived {
            let session = json_file(&dir.join("session.json"))?;
            if session["transport"] == endpoint::TRANSPORT
                || session["transport"] == synthetic_endpoint::TRANSPORT
            {
                ensure!(
                    endpoint_evidence.is_none(),
                    "multiple endpoint sessions in one replay"
                );
                let executable = std::env::current_exe()?;
                endpoint_evidence =
                    Some(if session["transport"] == synthetic_endpoint::TRANSPORT {
                        synthetic_endpoint::verify_session(
                            &executable,
                            &dir,
                            &session,
                            &rendered_requests,
                            &ledger,
                        )?
                    } else {
                        endpoint::verify_session(
                            &executable,
                            &dir,
                            &session,
                            &rendered_requests,
                            &ledger,
                        )?
                    });
            } else {
                verify_dispatch_binding(
                    &ledger,
                    &rendered_requests,
                    is_audit_process_transport(session["transport"].as_str().unwrap_or_default())
                        .then_some(&session["adapter"]),
                    &discarded,
                )?;
            }
        }
        if !source_requests.is_empty() || derived {
            ensure!(
                source_requests.len() == rows.len() - row_start,
                "retained inference receipt count does not match action history"
            );
            for (row, source) in rows[row_start..].iter_mut().zip(source_requests) {
                ensure!(
                    !derived
                        || (row["sha256"] == source["sha256"]
                            && row["request_bytes"] == source["serialized_bytes"]),
                    "re-rendered request differs from the dispatched one"
                );
                row["source_inference_request_sha256"] = source["sha256"].clone();
                row["source_serialized_bytes"] = source["serialized_bytes"].clone();
            }
        }
    }
    let mut summary = json!({"kind":"offline_audit_request_replay","provider_calls":0,"wire_receipts_reexecuted":endpoint_evidence.is_some(),"reference_mode":"bounded discoverable reference/audit resources; no embedded full documents","max_request_bytes":rows.iter().filter_map(|r|r["request_bytes"].as_u64()).max(),"rendered_requests":rows.len(),"retained_action_receipts":rows.iter().filter(|r|r.get("turn").is_some()).count(),"rejected_generations":rejected,"requests":rows});
    if let Some(proof) = &endpoint_evidence {
        summary["verified_endpoint_transport"] = json!(proof.transport);
        summary["verified_endpoint_evidence_class"] = json!(proof.evidence_class);
    }
    Ok((summary, endpoint_evidence))
}
fn interact(exe: &Path, company: &str, spec: &Path, reference: &Path) -> Result<Value> {
    let c = dev::find_company(company)?;
    ib_v6::preflight::check_host_for_company(exe, &c).map_err(anyhow::Error::msg)?;
    let refs = audit::references(&[
        ("spec", &fs::read_to_string(spec)?),
        ("workbench", &fs::read_to_string(reference)?),
    ])?;
    let backend = PublicWorkbench::new(exe, &c);
    let mut opening = backend.opening();
    opening["reference"] = json!("reference/audit/*");
    let mut transcript = protocol::Transcript::new(audit::SYSTEM, opening.to_string())?;
    let mut session = workbench::Session::from_bodies(
        audit::AuditBackend::new(backend, refs)?,
        &companies::starter_program(&c),
    )?;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut send = |value: Value| -> Result<()> {
        serde_json::to_writer(&mut output, &value)?;
        output.write_all(b"\n")?;
        output.flush()?;
        Ok(())
    };
    send(json!({"opening":opening,"request":transcript.render()?,"validation":"syntax only"}))?;
    while (session.turn() as usize) < protocol::MAX_GENERATIONS {
        let mut bytes = Vec::new();
        if input
            .by_ref()
            .take((protocol::MAX_VISIBLE_OUTPUT_BYTES + 2) as u64)
            .read_until(b'\n', &mut bytes)?
            == 0
        {
            break;
        }
        ensure!(
            bytes.len() <= protocol::MAX_VISIBLE_OUTPUT_BYTES + 1,
            "audit generation exceeds output ceiling"
        );
        let raw = std::str::from_utf8(&bytes)?;
        if let Ok(value) = audit::expectations(raw) {
            send(
                json!({"envelope":value,"syntax_valid":true,"locked":false,"next":"Save this envelope and use v6 audit lock --input FILE --out NEW_FILE"}),
            )?;
            break;
        }
        let parsed = protocol::parse_generation(raw.trim_end());
        let results = if let Some(batch) = parsed.batch.as_ref() {
            ensure!(
                audit::allowed(batch),
                "audit action is outside the restricted surface"
            );
            json!(
                session
                    .execute_batch_json(
                        batch
                            .actions
                            .iter()
                            .map(serde_json::to_value)
                            .collect::<Result<Vec<_>, _>>()?
                    )
                    .results
            )
        } else {
            session.reject_generation("FORMAT_ERROR");
            parsed.rejection_results().context("missing rejection")?
        };
        transcript.push(parsed, results.clone())?;
        send(json!({"turn":session.turn(),"results":results,"next_request":transcript.render()?}))?;
    }
    Ok(json!({"audit_closed":true,"provider_calls":0,"ranked":false}))
}

fn pinned_bytes(path: &Path, pin: &str, what: &str) -> Result<Vec<u8>> {
    let bytes = fs::read(path).with_context(|| format!("{what} unavailable"))?;
    ensure!(protocol::digest(&bytes) == pin, "{what} digest mismatch");
    Ok(bytes)
}

/// The pack's companies, only when the pinned custody record lists that exact pack as an
/// audit corpus. A ranked or candidate pack is never shown to an auditor.
fn audit_corpus_pack(
    root: &Path,
    pack: &Path,
    pack_sha256: &str,
    custody: &Path,
    custody_sha256: &str,
) -> Result<(Pack, super::custody::AuditCorpus)> {
    let listed =
        super::custody::audit_corpus(&resolve(root, custody), custody_sha256, pack_sha256)?;
    let pack: Pack = serde_json::from_slice(&pinned_bytes(
        &resolve(root, pack),
        pack_sha256,
        "audit pack",
    )?)
    .context("invalid audit pack")?;
    ensure!(
        structural(&pack) && pack.tier == listed.tier,
        "invalid audit pack"
    );
    Ok((pack, listed))
}

fn pack_arguments<'a>(
    pack: &'a Option<PathBuf>,
    pack_sha256: &'a Option<String>,
    custody: &'a Option<PathBuf>,
    custody_sha256: &'a Option<String>,
) -> Result<Option<(&'a Path, &'a str, &'a Path, &'a str)>> {
    match (pack, pack_sha256, custody, custody_sha256) {
        (None, None, None, None) => Ok(None),
        (Some(pack), Some(pin), Some(custody), Some(custody_pin)) => {
            Ok(Some((pack, pin, custody, custody_pin)))
        }
        _ => bail!("an audit pack needs its digest, the custody record and the custody digest"),
    }
}

fn must_protect(roots: &[PathBuf], path: &Path, what: &str) -> Result<()> {
    let canonical = path
        .canonicalize()
        .with_context(|| format!("{what} unavailable"))?;
    ensure!(
        roots.iter().any(|root| root
            .canonicalize()
            .is_ok_and(|root| canonical.starts_with(root))),
        "{what} is outside every protected root; the sandboxed auditor could read it"
    );
    Ok(())
}

// An existing registry is appended in place. Its protected parent alone cannot vouch
// for a link at the entry, including a dangling link that append/create would follow.
fn protect_registry(roots: &[PathBuf], path: &Path) -> Result<()> {
    must_protect(
        roots,
        path.parent().context("registry has no parent")?,
        "session registry",
    )?;
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(meta.is_file(), "session registry must be a regular file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("session registry unavailable"),
    }
    Ok(())
}

enum Auditor {
    Script(VecDeque<String>),
    Model(Box<protocol::CpaDevAdapter>),
}

/// The text of the generation the meter just recorded, taken from the journal and checked
/// against the digest the meter parsed, and whether it stopped at the output allowance.
fn journaled_text(ledger: &Path, reservation_id: &str, raw_sha256: &str) -> Result<(String, bool)> {
    let row = fs::read_to_string(ledger)?
        .lines()
        .rev()
        .map(serde_json::from_str::<Value>)
        .filter_map(Result::ok)
        .find(|row| row["event"] == "raw_response" && row["reservation"]["id"] == reservation_id)
        .context("generation is missing from the journal")?;
    let text = row["response"]["text"]
        .as_str()
        .map(str::to_owned)
        .context("generation is missing from the journal")?;
    ensure!(
        protocol::digest(&text) == raw_sha256,
        "journaled generation differs from the parsed one"
    );
    Ok((text, stopped_at_allowance(&row)))
}

/// Whether a journaled `raw_response` row records a completion that stopped at the output
/// allowance.
fn stopped_at_allowance(row: &Value) -> bool {
    row["response"]["finish"] == "length"
}

/// Each retained generation of a session journal in turn order, as its digest and whether
/// it stopped at the output allowance. Reissued transport failures are left out.
fn journaled_generations(rows: &[Value], discarded: &BTreeSet<String>) -> Vec<(String, bool)> {
    rows.iter()
        .filter(|row| row["event"] == "raw_response")
        .filter(|row| {
            row["reservation"]["id"]
                .as_str()
                .is_none_or(|id| !discarded.contains(id))
        })
        .filter_map(|row| {
            row["response"]["text"]
                .as_str()
                .map(|text| (protocol::digest(text), stopped_at_allowance(row)))
        })
        .collect()
}

fn require_company_expectations_protocol(
    company: &companies::DevCompany,
    protocol: &str,
) -> Result<()> {
    ensure!(
        protocol == "conditional-v3"
            || !ib_v6::governance::meridian_bank::scores_independent_authority(company),
        "scored Bank recheck requires conditional-v3"
    );
    Ok(())
}

async fn derive(root: &Path, exe: &Path, args: DeriveArgs) -> Result<(Value, u8)> {
    // Refusals first: nothing is read, registered or spawned for a same-vendor auditor or
    // for a pack that is not an audit corpus.
    let conditional = args.expectations_protocol != "v1";
    let scripted = args.responses.is_some();
    let selected = [
        (args.synthetic_deepseek, protocol::SYNTHETIC_DEEPSEEK_MODEL),
        (
            args.synthetic_glm_flash,
            protocol::SYNTHETIC_GLM_FLASH_MODEL,
        ),
        (args.synthetic_glm, protocol::SYNTHETIC_GLM_MODEL),
        (args.synthetic_kimi, protocol::SYNTHETIC_KIMI_MODEL),
    ]
    .into_iter()
    .find_map(|(flag, model)| flag.then_some(model));
    let synthetic_model = if let Some(requested) = selected {
        ensure!(
            args.model == requested,
            "Synthetic audit flag and requested model disagree"
        );
        Some(
            protocol::synthetic_audit_model(requested)
                .context("unsupported Synthetic audit model")?,
        )
    } else {
        None
    };
    let synthetic_endpoint_mode = synthetic_model.is_some();
    let xai_endpoint_mode = args.endpoint_api_key_env.is_some();
    let endpoint_mode = synthetic_endpoint_mode || xai_endpoint_mode;
    let cursor_mode = !scripted && args.native_cli.as_deref() == Some("cursor");
    let copilot_mode = !scripted && args.native_cli.as_deref() == Some("copilot");
    ensure!(
        !args.cursor_reissue_transport_once || cursor_mode,
        "reissue is available only for Cursor audit"
    );
    let (cli, vendor, designers) = if let Some(model) = synthetic_model {
        ensure!(
            !model.public_dev_only || args.pack.is_none(),
            "this Synthetic audit model is authorized for public Dev only"
        );
        ensure!(
            args.expectations_protocol == "conditional-v3"
                && args.effort == "high"
                && args.expected_served_model.is_empty()
                && args.endpoint_served_model.is_none()
                && args.native_cli_binary.is_none()
                && args.call_root.is_none()
                && args.protect.is_empty()
                && args
                    .synthetic_endpoint_max_output_tokens
                    .is_some_and(|n| n > 0),
            "Synthetic audit requires the fixed conditional-v3 high-effort tuple"
        );
        (
            "synthetic_chat_completions".to_owned(),
            model.vendor,
            audit::CONDITIONAL_DESIGNER_VENDORS
                .iter()
                .map(|v| (*v).to_owned())
                .collect::<Vec<_>>(),
        )
    } else if endpoint_mode {
        ensure!(
            args.expectations_protocol == "conditional-v3" && !scripted,
            "endpoint audit requires conditional-v3"
        );
        (
            "xai_chat_completions".to_owned(),
            "xai",
            audit::CONDITIONAL_DESIGNER_VENDORS
                .iter()
                .map(|v| (*v).to_owned())
                .collect::<Vec<_>>(),
        )
    } else if cursor_mode {
        ensure!(
            args.expectations_protocol == "conditional-v3"
                && args.model == "grok-4.7-high"
                && args.effort == "high"
                && args.expected_served_model.is_empty()
                && args.probe_dir.is_none(),
            "Cursor audit requires conditional-v3 and grok-4.7-high without a direct served-model or probe claim"
        );
        (
            "cursor_cli".to_owned(),
            "xai",
            audit::CONDITIONAL_DESIGNER_VENDORS
                .iter()
                .map(|v| (*v).to_owned())
                .collect::<Vec<_>>(),
        )
    } else if copilot_mode {
        ensure!(
            args.expectations_protocol == "conditional-v3"
                && args.model == "gemini-4-neon"
                && args.effort == "high"
                && args.expected_served_model.is_empty()
                && args.probe_dir.is_none(),
            "Copilot audit requires conditional-v3 and gemini-4-neon high"
        );
        (
            "copilot_cli".to_owned(),
            "google",
            audit::CONDITIONAL_DESIGNER_VENDORS
                .iter()
                .map(|v| (*v).to_owned())
                .collect::<Vec<_>>(),
        )
    } else if conditional {
        ensure!(
            scripted,
            "{} has no supported independent third-vendor process boundary; live audit is held",
            args.expectations_protocol
        );
        (
            "scripted".to_owned(),
            "synthetic",
            audit::CONDITIONAL_DESIGNER_VENDORS
                .iter()
                .map(|v| (*v).to_owned())
                .collect::<Vec<_>>(),
        )
    } else {
        let cli = format!(
            "{}_cli",
            args.native_cli.as_deref().context("native CLI required")?
        );
        let vendor = audit::cli_vendor(&cli)?;
        let designers: Vec<String> = audit::DESIGNER_VENDORS
            .iter()
            .map(|v| (*v).to_owned())
            .collect();
        ensure!(
            !designers.iter().any(|designer| designer == vendor),
            "the auditor's vendor is a designer vendor; a clean-room auditor must come from a different vendor"
        );
        (cli, vendor, designers)
    };
    let pack = pack_arguments(
        &args.pack,
        &args.pack_sha256,
        &args.custody,
        &args.custody_sha256,
    )?;
    let (company, corpus) = match pack {
        Some((pack, pin, custody, custody_pin)) => {
            let (pack, listed) = audit_corpus_pack(root, pack, pin, custody, custody_pin)?;
            // Every derive extends the registry, so a record that already binds its final
            // head could never verify again.
            ensure!(
                listed.audit_session_registry_head.is_none(),
                "a schema v2 custody record binds the final registry head; derive under the schema v1 record"
            );
            let company = pack
                .companies
                .into_iter()
                .find(|company| company.id == args.company)
                .context("unknown audit pack company")?;
            (company, pin.to_owned())
        }
        None => (
            dev::find_company(&args.company)?,
            audit::DEV_CORPUS.to_owned(),
        ),
    };
    require_company_expectations_protocol(&company, &args.expectations_protocol)?;
    let out = resolve(root, &args.out);
    let registry = resolve(root, &args.registry);
    ensure!(!out.exists(), "fresh output directory required");
    let roots: Vec<PathBuf> = args
        .protect
        .iter()
        .map(|path| resolve(root, path))
        .collect();
    if !scripted && !endpoint_mode {
        // The auditor runs only under the sandbox, and everything it must not see has to
        // sit where the sandbox denies it.
        ensure!(
            !roots.is_empty() && args.call_root.is_some(),
            "audit derive needs the process-boundary sandbox: pass --protect and --call-root"
        );
        ensure!(
            cursor_mode || copilot_mode || args.probe_dir.is_some(),
            "audit derive needs a passing process probe of its exact boundary: pass --probe-dir"
        );
        must_protect(&roots, root, "checkout")?;
        must_protect(&roots, exe, "harness executable")?;
        must_protect(
            &roots,
            out.parent().context("output directory has no parent")?,
            "output directory",
        )?;
        protect_registry(&roots, &registry)?;
        // Host preflight below uses evaluator temporary storage before opening the adapter.
        must_protect(&roots, &std::env::temp_dir(), "harness temporary directory")?;
        if let Some((pack, _, custody, _)) = pack {
            must_protect(&roots, &resolve(root, pack), "audit pack")?;
            must_protect(&roots, &resolve(root, custody), "custody record")?;
        }
        if let Some(private) = std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".identitybench"))
            .filter(|private| private.exists())
        {
            must_protect(&roots, &private, "operator private directory")?;
        }
    }
    ib_v6::preflight::check_host_for_company(exe, &company).map_err(anyhow::Error::msg)?;
    let mut input = if endpoint_mode {
        ensure!(
            args.expected_served_model.is_empty()
                && args.native_cli_binary.is_none()
                && args.call_root.is_none()
                && args.protect.is_empty(),
            "endpoint audit cannot carry native CLI settings"
        );
        let timeout = args.per_call_timeout_s;
        ensure!(
            timeout.is_finite() && timeout.fract() == 0.0 && (1.0..=3600.0).contains(&timeout),
            "invalid endpoint timeout"
        );
        if synthetic_endpoint_mode {
            let key = std::env::var("SYNTHETIC_API_KEY")
                .map_err(|_| anyhow!("Synthetic credential unavailable"))?;
            let config = protocol::DevModelConfig {
                model: args.model.clone(),
                effort: args.effort.clone(),
                max_output_tokens: Some(
                    args.synthetic_endpoint_max_output_tokens
                        .context("Synthetic endpoint output allowance required")?,
                ),
            };
            Auditor::Model(Box::new(
                protocol::CpaDevAdapter::from_synthetic_audit_endpoint(
                    config,
                    key,
                    timeout as u64,
                    None,
                )?,
            ))
        } else {
            let key_name = args
                .endpoint_api_key_env
                .as_deref()
                .context("endpoint key environment variable required")?;
            let key =
                std::env::var(key_name).map_err(|_| anyhow!("endpoint credential unavailable"))?;
            let config = protocol::DevModelConfig {
                model: args.model.clone(),
                effort: args.effort.clone(),
                max_output_tokens: Some(
                    args.endpoint_max_output_tokens
                        .context("endpoint output allowance required")?,
                ),
            };
            let served = args.endpoint_served_model.as_deref().unwrap_or(&args.model);
            Auditor::Model(Box::new(
                protocol::CpaDevAdapter::from_observed_official_xai_endpoint(
                    config,
                    endpoint::OFFICIAL_BASE,
                    Some(key),
                    timeout as u64,
                    Some(served),
                )?,
            ))
        }
    } else {
        match &args.responses {
            Some(path) => Auditor::Script(
                fs::read_to_string(resolve(root, path))?
                    .lines()
                    .map(str::to_owned)
                    .collect(),
            ),
            None => {
                let identity = if cursor_mode {
                    let identity = ProcessIdentity::resolve(&cli, "cursor-agent")?;
                    if let Some(binary) = &args.native_cli_binary {
                        ensure!(
                            resolve(root, binary).canonicalize()? == identity.path,
                            "Cursor executable pin differs from the installed bundle"
                        );
                    }
                    identity
                } else if copilot_mode {
                    let identity = ProcessIdentity::resolve(&cli, "copilot")?;
                    if let Some(binary) = &args.native_cli_binary {
                        ensure!(
                            resolve(root, binary).canonicalize()? == identity.path,
                            "Copilot executable pin differs from the installed native bundle"
                        );
                    }
                    identity
                } else {
                    match &args.native_cli_binary {
                        Some(binary) => ProcessIdentity::pin(&cli, &resolve(root, binary))?,
                        None => ProcessIdentity::resolve(
                            &cli,
                            args.native_cli.as_deref().context("native CLI required")?,
                        )?,
                    }
                };
                let pins = CliPins {
                    identity,
                    per_call_timeout_s: args.per_call_timeout_s,
                    expected_served_models: if copilot_mode {
                        vec!["gemini-4-neon".into()]
                    } else {
                        args.expected_served_model.clone()
                    },
                };
                let config = protocol::DevModelConfig {
                    model: args.model.clone(),
                    effort: args.effort.clone(),
                    max_output_tokens: None,
                };
                let call_root = resolve(
                    root,
                    args.call_root.as_deref().context("missing call root")?,
                );
                Auditor::Model(Box::new(
                    protocol::CpaDevAdapter::from_process_boundary(
                        config, &pins, &roots, &call_root,
                    )
                    .await?,
                ))
            }
        }
    };
    // A boundary session needs a complete passing probe of its exact boundary, verified
    // offline before anything is registered.
    let probe = match &input {
        Auditor::Script(_) => None,
        Auditor::Model(_) if cursor_mode || copilot_mode => None,
        Auditor::Model(model) => {
            let fingerprint = model.fingerprint();
            let probe_dir = resolve(
                root,
                args.probe_dir
                    .as_deref()
                    .context("missing probe directory")?,
            );
            if endpoint_mode {
                let pin = super::probe_endpoint::verify_endpoint_probe(
                    exe,
                    &probe_dir,
                    &fingerprint,
                    false,
                )?;
                Some((pin, probe_dir))
            } else {
                let candidate = super::probe_native::candidate(root, exe)?;
                ensure!(
                    candidate.spec_sha256 == protocol::digest(SPEC),
                    "the checkout's specification differs from the one the auditor is shown"
                );
                let probe_dir = resolve(
                    root,
                    args.probe_dir
                        .as_deref()
                        .context("missing probe directory")?,
                );
                let pin =
                    process_probe::verify_native_cli_probe(&candidate, &probe_dir, &fingerprint)?;
                ib_v6::preflight::check_probe_pin(
                    &pin,
                    &fingerprint,
                    &candidate.binary_sha256,
                    &candidate.spec_sha256,
                )
                .map_err(anyhow::Error::msg)?;
                Some((pin, probe_dir))
            }
        }
    };
    let expectations_format = if args.expectations_protocol == "conditional-v3" {
        audit::conditional_lock::conditional_v3_vocabulary_doc()
    } else if conditional {
        audit::conditional_lock::conditional_vocabulary_doc()
    } else {
        audit::vocabulary_doc()
    };
    let pins = if conditional {
        Some(conditional_pins_for(exe, &args.expectations_protocol)?)
    } else {
        None
    };
    let endpoint_authorization = if xai_endpoint_mode {
        let path = resolve(
            root,
            args.endpoint_authorization
                .as_deref()
                .context("endpoint authorization required")?,
        );
        let signed: ib_v6::official_endpoint_attestation::SignedAuditEndpointAuthorization =
            super::attest::read_json(&path)?;
        let public = super::attest::read_public_pin(&resolve(
            root,
            args.endpoint_operator_public_key_file
                .as_deref()
                .context("independent operator public key required")?,
        ))?;
        let expected = args
            .endpoint_authorization_sha256
            .as_deref()
            .context("endpoint authorization digest required")?;
        let model = match &input {
            Auditor::Model(model) => model,
            _ => unreachable!(),
        };
        endpoint::verify_authorization(
            &signed,
            &public,
            expected,
            &company,
            &corpus,
            args.custody_sha256.as_deref(),
            pins.as_ref().context("conditional pins required")?,
            &model.fingerprint(),
            &probe.as_ref().context("endpoint probe required")?.0,
        )?;
        Some((signed, expected.to_owned()))
    } else {
        None
    };
    let synthetic_endpoint_authorization = if synthetic_endpoint_mode {
        let path = resolve(
            root,
            args.synthetic_endpoint_authorization
                .as_deref()
                .context("Synthetic endpoint authorization required")?,
        );
        let signed: ib_v6::official_endpoint_attestation::SignedSyntheticAuditEndpointAuthorization =
            super::attest::read_json(&path)?;
        let public = super::attest::read_public_pin(&resolve(
            root,
            args.synthetic_endpoint_operator_public_key_file
                .as_deref()
                .context("independent Synthetic operator public key required")?,
        ))?;
        let expected = args
            .synthetic_endpoint_authorization_sha256
            .as_deref()
            .context("Synthetic endpoint authorization digest required")?;
        let model = match &input {
            Auditor::Model(model) => model,
            _ => unreachable!(),
        };
        synthetic_endpoint::verify_authorization(
            &signed,
            &public,
            expected,
            &company,
            &corpus,
            args.custody_sha256.as_deref(),
            pins.as_ref().context("conditional pins required")?,
            &model.fingerprint(),
            &probe.as_ref().context("endpoint probe required")?.0,
        )?;
        Some((signed, expected.to_owned()))
    } else {
        None
    };
    let endpoint_admission_sha256 = endpoint_authorization
        .as_ref()
        .map(|(_, sha256)| sha256.clone())
        .or_else(|| {
            synthetic_endpoint_authorization
                .as_ref()
                .map(|(_, sha256)| sha256.clone())
        });
    let references = audit::references(&[("spec", SPEC), ("expectations", &expectations_format)])?;
    let backend = PublicWorkbench::new(exe, &company);
    let mut opening = backend.opening();
    opening["reference"] = json!("reference/audit/*");
    let system = audit::derive_system(&args.expectations_protocol);
    let mut transcript = protocol::Transcript::new(system, opening.to_string())?;
    let mut session = workbench::Session::from_bodies(
        audit::AuditBackend::new(backend, references)?,
        &companies::starter_program(&company),
    )?;
    let first = transcript.render()?;
    let auditor = audit::AuditorTuple {
        vendor: vendor.into(),
        cli,
        model: args.model.clone(),
        effort: args.effort.clone(),
    };
    let transport = if scripted {
        "scripted"
    } else if synthetic_endpoint_mode {
        synthetic_endpoint::TRANSPORT
    } else if endpoint_mode {
        endpoint::TRANSPORT
    } else if cursor_mode {
        audit::OFFICIAL_CURSOR_TRANSPORT
    } else if copilot_mode {
        audit::OFFICIAL_COPILOT_TRANSPORT
    } else {
        audit::BOUNDARY_TRANSPORT
    };
    let company_sha256 = protocol::digest(serde_json::to_vec(&company)?);
    let adapter = match &input {
        Auditor::Script(_) => json!({"mode":"scripted"}),
        Auditor::Model(model) => model.fingerprint(),
    };
    fresh_private(root, &out)?;
    // Registered before the first generation: a session that fails from here on stays in
    // the registry without a lock.
    let session_id = registry_append(
        &registry,
        if let Some(admission_sha256) = &endpoint_admission_sha256 {
            RegistryEvent::RegisterConditionalEndpoint {
                corpus: corpus.clone(),
                company: company.id.clone(),
                company_sha256: company_sha256.clone(),
                auditor: auditor.clone(),
                designer_vendors: designers.clone(),
                transport: transport.into(),
                pins: pins.clone().context("conditional pins required")?,
                admission_sha256: admission_sha256.clone(),
            }
        } else if cursor_mode {
            RegistryEvent::RegisterConditionalCursor {
                corpus: corpus.clone(),
                company: company.id.clone(),
                company_sha256: company_sha256.clone(),
                auditor: auditor.clone(),
                designer_vendors: designers.clone(),
                transport: transport.into(),
                pins: pins.clone().context("conditional pins required")?,
                adapter_sha256: protocol::digest(serde_json::to_vec(&adapter)?),
                reissue_policy: args
                    .cursor_reissue_transport_once
                    .then(|| audit::CURSOR_REISSUE_POLICY.to_owned()),
            }
        } else if copilot_mode {
            RegistryEvent::RegisterConditionalCopilot {
                corpus: corpus.clone(),
                company: company.id.clone(),
                company_sha256: company_sha256.clone(),
                auditor: auditor.clone(),
                designer_vendors: designers.clone(),
                transport: transport.into(),
                pins: pins.clone().context("conditional pins required")?,
                adapter_sha256: protocol::digest(serde_json::to_vec(&adapter)?),
            }
        } else if let Some(pins) = &pins {
            RegistryEvent::RegisterConditional {
                corpus: corpus.clone(),
                company: company.id.clone(),
                company_sha256: company_sha256.clone(),
                auditor: auditor.clone(),
                designer_vendors: designers.clone(),
                transport: transport.into(),
                pins: pins.clone(),
            }
        } else {
            RegistryEvent::Register {
                corpus: corpus.clone(),
                company: company.id.clone(),
                company_sha256: company_sha256.clone(),
                auditor: auditor.clone(),
                designer_vendors: designers.clone(),
                transport: transport.into(),
            }
        },
    )?;
    let mut session_record = json!({"schema":SESSION_SCHEMA,"session":session_id,"corpus":corpus,"company":company.id,
            "company_sha256":company_sha256,"auditor":auditor,"designer_vendors":designers,"transport":transport,
            "adapter":adapter,"probe_pin":probe.as_ref().map(|(pin, _)| pin),
            "probe_run_dir":probe.as_ref().map(|(_, dir)| crate::paths::relative_to(&out, dir)).transpose()?,
            "evidence":if scripted { SCRIPTED_LABEL } else { BOUNDARY_LABEL },
            "system_sha256":protocol::digest(system),
            "spec_sha256":protocol::digest(SPEC),"expectations_format_sha256":protocol::digest(&expectations_format),
            "vocabulary_sha256":protocol::digest(if args.expectations_protocol == "conditional-v3" { audit::CONDITIONAL_V3_VOCABULARY_JSON } else if conditional { audit::CONDITIONAL_VOCABULARY_JSON } else { audit::VOCABULARY_JSON }),"binary_sha256":protocol::digest(fs::read(exe)?),
            "generation_encoding":"exact_bytes","protocol":protocol::PROTOCOL_ID,"compaction":protocol::COMPACTION_ID});
    if let Some(pins) = &pins {
        session_record["conditional_pins"] = json!(pins);
    }
    if cursor_mode && args.cursor_reissue_transport_once {
        session_record["cursor_reissue_policy"] = json!(audit::CURSOR_REISSUE_POLICY);
    }
    if copilot_mode {
        session_record["evidence"] =
            json!("copilot_mediated; Google model reported; host invocation receipts verified");
    }
    if cursor_mode {
        session_record["evidence"] = json!(
            "cursor_mediated; requested model routing trusted; host invocation receipts verified"
        );
    }
    if let Some((signed, admission_sha256)) = &endpoint_authorization {
        session_record["endpoint_admission_sha256"] = json!(admission_sha256);
        session_record["evidence"] = json!("operator_attested_endpoint_wire_receipts");
        private_write(
            &out.join("endpoint-authorization.json"),
            &serde_json::to_value(signed)?,
        )?;
    }
    if let Some((signed, admission_sha256)) = &synthetic_endpoint_authorization {
        session_record["endpoint_admission_sha256"] = json!(admission_sha256);
        session_record["evidence"] = json!(
            synthetic_model
                .context("Synthetic audit model required")?
                .session_evidence
        );
        private_write(
            &out.join("synthetic-endpoint-authorization.json"),
            &serde_json::to_value(signed)?,
        )?;
    }
    private_write(&out.join("session.json"), &session_record)?;
    private_write(
        &out.join("opening.jsonl"),
        &json!({"opening":opening,"request":first,"validation":"syntax only"}),
    )?;
    let ledger = out.join("ledger.jsonl");
    let journal = ResponseJournal::create(&ledger)?;
    let meter = SlotMeter::new(&session_id)?;
    let mut dispatched = Vec::new();
    let mut reserved_calls = 0usize;
    let mut rejected = 0usize;
    let mut expectations_sha256 = None;
    let mut termination = "turn_limit".to_owned();
    while (session.turn() as usize) < protocol::MAX_GENERATIONS {
        let request = transcript.render()?;
        if reserved_calls >= protocol::MAX_GENERATIONS {
            break;
        }
        // A scripted generation always ends normally.
        let mut finish_length = false;
        let text = match &mut input {
            Auditor::Script(lines) => {
                let Some(text) = lines.pop_front() else {
                    termination = "end_of_script".into();
                    break;
                };
                let reservation = meter.reserve(&request, None, &journal)?;
                reserved_calls += 1;
                meter.record_response(
                    &reservation,
                    WireResponse::Complete {
                        completion_id: format!("script-{}", dispatched.len() + 1),
                        raw_envelope: json!({"text":text,"source":"local_script"}),
                        text: text.clone(),
                        finish: FinishReason::End,
                        usage: UsageCounters::default(),
                        elapsed_micros: 0,
                    },
                    &journal,
                )?;
                text
            }
            Auditor::Model(model) => {
                let mut completion = model.generate(&meter, &request, &journal).await?;
                reserved_calls += 1;
                if args.cursor_reissue_transport_once
                    && matches!(
                        completion.outcome,
                        ResponseOutcome::Terminal {
                            reason: FinishReason::Timeout
                        } | ResponseOutcome::Quarantined { .. }
                    )
                    && reserved_calls < protocol::MAX_GENERATIONS
                {
                    let ledger_rows = fs::read_to_string(&ledger)?
                        .lines()
                        .map(serde_json::from_str::<Value>)
                        .collect::<Result<Vec<_>, _>>()?;
                    let eligible = cursor_reissue_eligible(&out, &session_record, &ledger_rows)?;
                    if eligible.contains(&completion.reservation.id) {
                        let prior = completion.reservation.clone();
                        let failed = ledger_rows
                            .iter()
                            .find(|row| {
                                row["event"] == "raw_response"
                                    && row["reservation"]["id"] == prior.id
                            })
                            .context("discarded response missing")?;
                        let receipts =
                            failed["response"]["raw_envelope"]["process_receipt_sha256"].clone();
                        completion = model.generate(&meter, &request, &journal).await?;
                        reserved_calls += 1;
                        dispatched.push(json!({"transport_discard": {"reservation_id":prior.id,
                            "next_reservation_id":completion.reservation.id,
                            "request_sha256":request.request_sha256,"process_receipt_sha256":receipts}}));
                    }
                }
                match completion.outcome {
                    ResponseOutcome::Generation { generation } => {
                        let (text, stopped) = journaled_text(
                            &ledger,
                            &completion.reservation.id,
                            &generation.raw_sha256,
                        )?;
                        finish_length = stopped;
                        text
                    }
                    ResponseOutcome::Terminal { .. } => {
                        dispatched.push(json!({"inference_request":{"sha256":request.request_sha256,"serialized_bytes":request.request_bytes}}));
                        termination = "terminal_model_outcome".into();
                        break;
                    }
                    outcome => {
                        private_write(
                            &out.join("incomplete.json"),
                            &json!({"outcome":outcome,"ledger":meter.entries()?}),
                        )?;
                        bail!(
                            "inference integrity incomplete; the session stays registered without a lock"
                        );
                    }
                }
            }
        };
        dispatched.push(json!({"inference_request":{"sha256":request.request_sha256,"serialized_bytes":request.request_bytes}}));
        if if conditional {
            protocol_lock_bytes(&text, &args.expectations_protocol).is_ok()
        } else {
            protocol_lock_bytes(&text, "v1").is_ok()
        } {
            write_private(&out.join(ENVELOPE_FILE), text.as_bytes())?;
            expectations_sha256 = Some(protocol::digest(&text));
            termination = "expectations".into();
            break;
        }
        // A batch outside the audit surface is a rejected turn, never an abort. A
        // conditional-v3 rejection carries a syntax-only diagnostic of the text itself.
        let parsed =
            diagnostic::session_generation(&text, &args.expectations_protocol, finish_length);
        let results = match parsed.batch.as_ref() {
            Some(batch) => json!(
                session
                    .execute_batch_json(
                        batch
                            .actions
                            .iter()
                            .map(serde_json::to_value)
                            .collect::<Result<Vec<_>, _>>()?
                    )
                    .results
            ),
            None => {
                rejected += 1;
                session.reject_generation(parsed.rejection.map_or("FORMAT_ERROR", |r| r.as_str()));
                parsed.rejection_results().context("missing rejection")?
            }
        };
        transcript.push(parsed, results.clone())?;
        let turn = session.turn();
        write_private(
            &out.join(format!("turn-{turn:02}-request.jsonl")),
            text.as_bytes(),
        )?;
        private_write(
            &out.join(format!("turn-{turn:02}-response.jsonl")),
            &json!({"turn":turn,"results":results}),
        )?;
    }
    let mut log = Vec::new();
    for row in &dispatched {
        serde_json::to_writer(&mut log, row)?;
        log.push(b'\n');
    }
    write_private(&out.join("transcript.jsonl"), &log)?;
    let result = json!({"schema":SESSION_SCHEMA,"session":session_id,"termination":termination,
        "turns":session.turn(),"rejected_turns":rejected,"dispatched_requests":dispatched.iter().filter(|row| row.get("inference_request").is_some()).count(),
        "provider_calls":if scripted { 0 } else { reserved_calls },
        "expectations_sha256":expectations_sha256,"ledger_sha256":protocol::digest(fs::read(&ledger)?),
        "transcript_sha256":protocol::digest(&log)});
    private_write(&out.join("result.json"), &result)?;
    let done = termination == "expectations";
    let mut summary = result;
    summary["kind"] = json!("audit_derive");
    summary["transport"] = json!(transport);
    if args.cursor_reissue_transport_once {
        summary["reissue_accounting"] = json!({
            "provider_calls":"all sandboxed invocations, including discarded failures",
            "dispatched_requests":"logical requests producing accepted generations"
        });
    }
    if conditional && scripted {
        summary["independence_diagnostic"] = json!("synthetic rehearsal only");
    } else if let Some(model) = synthetic_model {
        summary["independence_diagnostic"] = json!(synthetic_independence_diagnostic(&model));
        summary["synthetic_mediation"] = json!({
            "inference_host":"synthetic",
            "upstream_vendor_reported":model.vendor,
            "requested_model":args.model,
            "served_model":model.served_model,
            "credential_env":"SYNTHETIC_API_KEY",
            "account_terms_context":"operator_attested_not_independently_verified",
            "upstream_model_identity_verified":false,
            "model_weights_verified":false,
            "upstream_hosting_verified":false,
            "deletion_verified":false
        });
    } else if endpoint_mode {
        summary["independence_diagnostic"] = json!(
            "operator-attested official xAI endpoint; provider custody and isolation are not independently verified"
        );
    } else if copilot_mode {
        summary["independence_diagnostic"] = json!(
            "GitHub Copilot mediated; Google model identity from process records; GitHub OAuth source operator-attested; upstream execution unreported"
        );
    } else if cursor_mode {
        summary["independence_diagnostic"] =
            json!("Cursor mediated; requested Grok routing trusted, upstream execution unreported");
    }
    summary["evidence"] = json!(if scripted {
        SCRIPTED_LABEL
    } else if let Some(model) = synthetic_model {
        model.session_evidence
    } else if endpoint_mode {
        "operator_attested_official_xai_endpoint_wire_receipts"
    } else if cursor_mode {
        "cursor_mediated_process_receipts"
    } else if copilot_mode {
        "copilot_mediated_process_receipts"
    } else {
        BOUNDARY_LABEL
    });
    summary["registry_head"] = json!(read_registry(&registry)?.head());
    summary["ranked"] = json!(false);
    summary["next"] = if done {
        json!(format!(
            "v6 audit lock --input SESSION_DIR/{ENVELOPE_FILE} --out NEW_FILE --registry REGISTRY --session-dir SESSION_DIR{}",
            if conditional {
                format!(
                    " --expectations-protocol {}{}",
                    args.expectations_protocol,
                    if endpoint_mode {
                        " --endpoint-operator-public-key-file PUBLIC_KEY"
                    } else {
                        ""
                    }
                )
            } else {
                String::new()
            }
        ))
    } else {
        json!("no expectations were returned; the session stays registered without a lock")
    };
    Ok((summary, u8::from(!done)))
}

fn compare(root: &Path, exe: &Path, args: &CompareArgs) -> Result<(Value, u8)> {
    let out = resolve(root, &args.out);
    ensure!(!out.exists(), "fresh output directory required");
    let registry = Registry::parse(
        &fs::read(resolve(root, &args.registry)).context("session registry unavailable")?,
    )?;
    ensure!(
        registry.head() == args.registry_head,
        "session registry head differs from the independent pin"
    );
    let pack = pack_arguments(
        &args.pack,
        &args.pack_sha256,
        &args.custody,
        &args.custody_sha256,
    )?;
    // Whether a schema v2 custody record bound the pinned head; a v1 record binds none.
    let mut custody_head_bound = None;
    let mut company_counts = None;
    let (corpus, pool) = match pack {
        Some((pack, pin, custody, custody_pin)) => {
            let (pack, listed) = audit_corpus_pack(root, pack, pin, custody, custody_pin)?;
            ensure!(
                listed
                    .audit_session_registry_head
                    .as_ref()
                    .is_none_or(|head| *head == args.registry_head),
                "custody binds a different session registry head"
            );
            custody_head_bound = Some(listed.audit_session_registry_head.is_some());
            company_counts = Some((
                super::audit_pack::core_company_count(&pack.tier)
                    .context("unknown audit pack tier")?,
                pack.audit_supplement_count(),
                pack.audit_company_count(),
            ));
            (pin.to_owned(), pack.companies)
        }
        None => (
            audit::DEV_CORPUS.to_owned(),
            companies::load_dev_companies()?,
        ),
    };
    let endpoint_operator_key = args
        .endpoint_operator_public_key_file
        .as_deref()
        .map(|path| super::attest::read_public_pin(&resolve(root, path)))
        .transpose()?;
    let registered = registry.sessions();
    let sessions: Vec<_> = registered
        .iter()
        .filter(|session| session.corpus == corpus)
        .collect();
    let selected = sessions
        .first()
        .and_then(|s| s.conditional_pins.as_ref())
        .map_or("v1", |p| p.protocol.as_str());
    let conditional = selected != "v1";
    ensure!(
        sessions.iter().all(|s| s
            .conditional_pins
            .as_ref()
            .map_or("v1", |p| p.protocol.as_str())
            == selected),
        "audit corpus mixes expectation protocols"
    );
    for session in &sessions {
        if let Some(company) = pool.iter().find(|c| c.id == session.company) {
            require_company_expectations_protocol(company, selected)?;
        }
    }
    // Every file in the lock directory must be a lock this corpus registered.
    let mut locks: BTreeMap<String, Value> = BTreeMap::new();
    for entry in fs::read_dir(resolve(root, &args.locks)).context("lock directory unavailable")? {
        let path = entry?.path();
        ensure!(
            path.is_file(),
            "lock directory holds something that is not a file"
        );
        let bytes = fs::read(&path)?;
        let sha256 = protocol::digest(&bytes);
        ensure!(
            sessions
                .iter()
                .any(|session| session.lock_sha256.as_deref() == Some(sha256.as_str())),
            "unregistered lock: its digest is not recorded for a session of this corpus"
        );
        // A registered lock that is not JSON is compared, and found malformed.
        locks.insert(
            sha256,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        );
    }
    let mut answers: BTreeMap<String, audit::CompanyAnswers> = pool
        .iter()
        .map(|company| {
            (
                company.id.clone(),
                audit::CompanyAnswers {
                    expected: BTreeMap::new(),
                    starter_disclosed: Default::default(),
                },
            )
        })
        .collect();
    // The derive output directories, by session identity.
    let mut outputs: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in
        fs::read_dir(resolve(root, &args.sessions)).context("session directory unavailable")?
    {
        let path = entry?.path();
        if !path.join("session.json").is_file() {
            continue;
        }
        let id = json_file(&path.join("session.json"))?["session"]
            .as_str()
            .context("derive session has no identity")?
            .to_owned();
        ensure!(
            outputs.insert(id, path).is_none(),
            "two output directories claim one session"
        );
    }
    // Every registered session is resolved to its company and lock before anything is
    // replayed, and every lock is reproduced from its own session's journal.
    let mut cases = Vec::new();
    let mut reexecuted = BTreeMap::new();
    let mut boundary_verified = 0usize;
    let mut verified_endpoints = Vec::new();
    let mut verified_cursors = Vec::new();
    let mut verified_copilots = Vec::new();
    let mut audited: Vec<&companies::DevCompany> = Vec::new();
    // Every registration, locked or not, carries the framing this comparison reports: a
    // session registered under another driver, source, spec, vocabulary or system text is
    // an integrity failure that no adjudication can clear.
    let framing = if conditional {
        Some(conditional_pins_for(exe, selected)?)
    } else {
        None
    };
    for session in &sessions {
        let company = pool
            .iter()
            .find(|company| company.id == session.company)
            .context("a registered session names a company outside the corpus")?;
        ensure!(
            protocol::digest(serde_json::to_vec(company)?) == session.company_sha256,
            "a session was registered against different company bytes"
        );
        ensure!(
            session.conditional_pins == framing,
            "a registered session's framing pins differ from this comparison's"
        );
        let mut served_models = None;
        let lock = match &session.lock_sha256 {
            Some(sha256) => {
                let directory = outputs
                    .get(&session.session)
                    .context("a locked session's output directory was not supplied")?;
                let output = session_output(directory)
                    .context("a locked session's output does not verify")?;
                matches_registration(&output, session)?;
                if let Some(proof) = &output.endpoint_evidence {
                    let key = endpoint_operator_key
                        .as_ref()
                        .context("independent endpoint operator key required")?;
                    ensure!(
                        proof.operator_public_key_hex == hex::encode(key),
                        "endpoint operator key differs from independent pin"
                    );
                }
                ensure!(
                    session.binding.as_ref() == Some(&output.binding)
                        && protocol::digest(lock_bytes(&output.envelope)?) == *sha256,
                    "a registered lock does not reproduce from its session's journal"
                );
                if session.transport == audit::BOUNDARY_TRANSPORT {
                    boundary_verified += 1;
                }
                if conditional {
                    let session_output =
                        citation::reexecute_conditional_session(exe, directory, session, company)
                            .context("conditional session workbench evidence did not reproduce")?;
                    reexecuted.insert(session.session.as_str(), session_output);
                }
                if let Some(proof) = &output.endpoint_evidence {
                    ensure!(
                        selected == "conditional-v3",
                        "endpoint audit requires conditional-v3"
                    );
                    verified_endpoints.push(audit::VerifiedEndpointAssessment {
                        session: session.session.clone(),
                        transport: proof.transport.clone(),
                        admission_sha256: proof.admission_sha256.clone(),
                        ledger_sha256: output.binding.ledger_sha256.clone(),
                        transcript_sha256: output.binding.transcript_sha256.clone(),
                        expectations_sha256: output.binding.expectations_sha256.clone(),
                        calls_verified: u64::try_from(proof.calls_verified)?,
                        served_model: proof.served_model.clone(),
                    });
                }
                if session.transport == audit::OFFICIAL_CURSOR_TRANSPORT {
                    verified_cursors.push(audit::VerifiedCursorAssessment {
                        session: session.session.clone(),
                        adapter_sha256: protocol::digest(serde_json::to_vec(
                            &output.session["adapter"],
                        )?),
                        ledger_sha256: output.binding.ledger_sha256.clone(),
                        transcript_sha256: output.binding.transcript_sha256.clone(),
                        expectations_sha256: output.binding.expectations_sha256.clone(),
                        calls_rechecked: u64::try_from(output.calls_rechecked)?,
                    });
                }
                if session.transport == audit::OFFICIAL_COPILOT_TRANSPORT {
                    let models = output
                        .served_models
                        .as_ref()
                        .context("Copilot served model missing")?;
                    ensure!(
                        models.len() == 1 && models.contains("gemini-4-neon"),
                        "Copilot served model differs"
                    );
                    verified_copilots.push(audit::VerifiedCopilotAssessment {
                        session: session.session.clone(),
                        adapter_sha256: protocol::digest(serde_json::to_vec(
                            &output.session["adapter"],
                        )?),
                        ledger_sha256: output.binding.ledger_sha256.clone(),
                        transcript_sha256: output.binding.transcript_sha256.clone(),
                        expectations_sha256: output.binding.expectations_sha256.clone(),
                        calls_rechecked: u64::try_from(output.calls_rechecked)?,
                        served_model: "gemini-4-neon".into(),
                    });
                }
                served_models = output.served_models;
                Some(
                    locks
                        .get(sha256)
                        .context("a registered lock was not supplied")?
                        .clone(),
                )
            }
            None => None,
        };
        // An unlocked registration is compared from its own output: its directory is
        // required, and an envelope its journal returned is reported whether or not anyone
        // locked it.
        let returned = if session.lock_sha256.is_none() {
            let directory = outputs
                .get(&session.session)
                .context("a registered session's output directory was not supplied")?;
            returned_envelope(directory, selected)?
        } else {
            None
        };
        if !audited.iter().any(|seen| seen.id == company.id) {
            audited.push(company);
        }
        cases.push(audit::SessionCase {
            session: session.session.clone(),
            company: session.company.clone(),
            auditor: session.auditor.clone(),
            transport: session.transport.clone(),
            lock,
            served_models,
            returned,
        });
    }
    ib_v6::preflight::check_host_for_companies(
        exe,
        &audited
            .iter()
            .map(|company| (*company).clone())
            .collect::<Vec<_>>(),
    )
    .map_err(anyhow::Error::msg)?;
    // Independent replay of each audited company's reference and of its unchanged starter.
    let company_answers = |company: &companies::DevCompany| -> Result<_> {
        let reference = match &company.operator_reference {
            Some(reference) => reference.clone(),
            None => companies::reference_program(company),
        };
        let report = replay::replay_company(exe, company, Some(&reference))?;
        let starter =
            replay::replay_company(exe, company, Some(&companies::starter_program(company)))?;
        if selected != "conditional-v3" && company.active_domains.contains(&3) {
            ensure!(
                !report
                    .controls
                    .iter()
                    .any(|c| c.domain == "3" && c.id == "target.independent_authority_recheck"),
                "scored Bank recheck requires conditional-v3"
            );
        }
        if selected == "conditional-v3" {
            let count = report
                .controls
                .iter()
                .filter(|c| c.domain == "3" && c.id == "target.independent_authority_recheck")
                .count();
            let applicable = company.active_domains.contains(&3)
                && ib_v6::governance::meridian_bank::scores_independent_authority(company);
            ensure!(
                count == usize::from(applicable),
                "v3 Bank recheck control is missing, duplicated or inapplicable"
            );
        }
        let expected = if selected == "conditional-v3" {
            audit::expected_conditional_v3_answers(company, &report)?
        } else if conditional {
            audit::expected_conditional_answers(company, &report)?
        } else {
            audit::expected_answers(company, &report)?
        };
        if conditional {
            conditional_compare::require_conditional_controls(company, &expected)?;
        }
        use audit::{
            conditional_lock::{BUSINESS_WORK_ORDER_KEY, ReceiptCheck, RuleFamily},
            conditional_rules::ConditionalRule,
        };
        let work_order = if expected
            .get(BUSINESS_WORK_ORDER_KEY)
            .is_some_and(|answer| !answer.is_null())
        {
            business_work_order::ReferenceReceipt::replay(exe, company, &reference)
                .ok()
                .flatten()
        } else {
            None
        };
        let mut starter_disclosed = audit::starter_disclosed(company, &expected, &starter)?;
        if work_order.as_ref().is_some_and(|receipt| {
            receipt.starter_disclosed(exe, company, &companies::starter_program(company))
        }) {
            starter_disclosed.insert(BUSINESS_WORK_ORDER_KEY.into());
        }
        let answers = audit::CompanyAnswers {
            expected,
            starter_disclosed,
        };
        let mut assessments = BTreeMap::new();
        if conditional {
            use audit::conditional_lock::{assess_conditional_lock, parse_conditional_lock};
            for case in cases.iter().filter(|case| case.company == company.id) {
                let id = case.session.as_str();
                let receipts = match (&case.lock, reexecuted.get(id)) {
                    (Some(envelope), Some(bound)) => {
                        let lock = if selected == "conditional-v3" {
                            audit::conditional_lock::parse_conditional_v3_lock(envelope)?
                        } else {
                            parse_conditional_lock(envelope)?
                        };
                        let mut checks = conditional_compare::check_receipts(
                            bound, &lock, &answers, company, &reference, &report,
                        );
                        if let Some(ConditionalRule::BusinessWorkOrder(claim)) =
                            lock.rules.get(&RuleFamily::BusinessWorkOrder)
                        {
                            let check = match &work_order {
                                Some(receipt) => {
                                    match receipt.verify_claim(company, bound, claim) {
                                        Ok(_) => ReceiptCheck::Compared {
                                            oracle_matches: true,
                                            target_matches: true,
                                        },
                                        Err(error) => ReceiptCheck::AuthorityUnverified(
                                            conditional_compare::binding_check(
                                                "business_work_order",
                                                &error,
                                            ),
                                        ),
                                    }
                                }
                                None => ReceiptCheck::ReceiptUnverified,
                            };
                            checks.insert(BUSINESS_WORK_ORDER_KEY.into(), check);
                        }
                        checks
                    }
                    (None, None) => BTreeMap::new(),
                    _ => {
                        bail!("conditional lock and reexecuted workbench evidence are inconsistent")
                    }
                };
                assessments.insert(
                    id,
                    if selected == "conditional-v3" {
                        audit::conditional_lock::assess_conditional_v3_lock(
                            &answers,
                            case.lock.as_ref(),
                            &receipts,
                        )
                    } else {
                        assess_conditional_lock(&answers, case.lock.as_ref(), &receipts)
                    },
                );
            }
        }
        Ok((answers, assessments))
    };
    let mut assessments = BTreeMap::new();
    for group in audited.chunks(4) {
        let computed = std::thread::scope(|scope| {
            let workers: Vec<_> = group
                .iter()
                .map(|company| scope.spawn(|| company_answers(company)))
                .collect();
            workers
                .into_iter()
                .map(|worker| {
                    worker
                        .join()
                        .map_err(|_| anyhow!("company replay worker failed"))?
                })
                .collect::<Result<Vec<_>>>()
        })?;
        for (company, (computed, examined)) in group.iter().zip(computed) {
            answers.insert(company.id.clone(), computed);
            assessments.extend(examined);
        }
    }
    let adjudications = match (&args.adjudication, &args.adjudication_sha256) {
        (Some(path), Some(pin)) => {
            audit::parse_adjudications(&pinned_bytes(&resolve(root, path), pin, "adjudication")?)?
        }
        _ => Vec::new(),
    };
    let comparison = if selected == "conditional-v3" {
        audit::compare_conditional_v3_assessed_with_copilot(
            &answers,
            &cases,
            &adjudications,
            &assessments,
            &registered,
            &verified_endpoints,
            &verified_cursors,
            &verified_copilots,
        )?
    } else if conditional {
        audit::compare_conditional_assessed(&answers, &cases, &adjudications, &assessments)?
    } else {
        audit::compare(&answers, &cases, &adjudications)?
    };
    let mut summary = comparison.summary;
    if conditional {
        summary["conditional_pins"] = json!(conditional_pins_for(exe, selected)?);
    }
    summary["kind"] = json!("audit_comparison");
    summary["corpus"] = json!(if corpus == audit::DEV_CORPUS {
        "v6_dev"
    } else {
        "audit_pack"
    });
    if let Some((core, supplemental, audit)) = company_counts {
        summary["core_company_count"] = json!(core);
        summary["supplemental_company_count"] = json!(supplemental);
        summary["audit_company_count"] = json!(audit);
    }
    summary["pack_sha256"] = json!(args.pack_sha256);
    summary["registry_head"] = json!(args.registry_head);
    summary["registry_entries"] = json!(registry.len());
    summary["locks_reproduced_from_session_journals"] = json!(
        sessions
            .iter()
            .filter(|session| session.lock_sha256.is_some())
            .count()
    );
    // What was verified and what rests on the operator, stated with the result.
    summary["boundary_sessions_verified_from_process_receipts"] = json!(boundary_verified);
    summary["process_receipts"] =
        json!("operator_recorded; re-verified for byte identity and a reproducing probe pin");
    summary["scripted_sessions"] = json!({
        "count":sessions.iter().filter(|session| session.transport == "scripted").count(),
        "label":SCRIPTED_LABEL
    });
    summary["custody_registry_head_bound"] = json!(custody_head_bound);
    summary["sessions_of_other_corpora"] = json!(registered.len() - sessions.len());
    summary["adjudication_sha256"] = json!(args.adjudication_sha256);
    summary["driver_sha256"] = json!(protocol::digest(fs::read(exe)?));
    summary["ranked"] = json!(false);
    fresh_private(root, &out)?;
    private_write(&out.join("comparison.json"), &summary)?;
    private_write(&out.join("detail.json"), &comparison.detail)?;
    Ok((summary, u8::from(!comparison.passed)))
}

pub(super) async fn execute(root: &Path, exe: &Path, args: AuditArgs) -> Result<(Value, u8)> {
    let value = match args.command {
        AuditCommand::Workbench {
            company,
            spec,
            reference,
        } => interact(exe, &company, &spec, &reference)?,
        AuditCommand::Derive(args) => return derive(root, exe, args).await,
        AuditCommand::EndpointPrepareAuthorization(args) => endpoint::prepare(root, exe, args)?,
        AuditCommand::SyntheticEndpointPrepareAuthorization(args) => {
            synthetic_endpoint::prepare(root, exe, args)?
        }
        AuditCommand::EndpointSignAuthorization {
            payload,
            operator_key_file,
            out,
        } => {
            let key = resolve(root, &operator_key_file);
            super::attest::safe_private_path(root, &key)?;
            let payload: ib_v6::official_endpoint_attestation::AuditEndpointAuthorization =
                super::attest::read_json(&resolve(root, &payload))?;
            let signed = ib_v6::official_endpoint_attestation::sign_audit_endpoint_authorization(
                payload, &key,
            )?;
            let sha = protocol::digest(serde_json::to_vec(&signed)?);
            private_write(&resolve(root, &out), &serde_json::to_value(&signed)?)?;
            json!({"authorization_sha256":sha,"provider_calls":0,"operator_asserted_only":true})
        }
        AuditCommand::SyntheticEndpointSignAuthorization {
            payload,
            operator_key_file,
            out,
        } => {
            let key = resolve(root, &operator_key_file);
            super::attest::safe_private_path(root, &key)?;
            let payload: ib_v6::official_endpoint_attestation::SyntheticAuditEndpointAuthorization =
                super::attest::read_json(&resolve(root, &payload))?;
            let signed =
                ib_v6::official_endpoint_attestation::sign_synthetic_audit_endpoint_authorization(
                    payload, &key,
                )?;
            let sha = protocol::digest(serde_json::to_vec(&signed)?);
            private_write(&resolve(root, &out), &serde_json::to_value(&signed)?)?;
            json!({
                "authorization_sha256":sha,
                "provider_calls":0,
                "operator_asserted_only":true,
                "evidence_class":protocol::synthetic_audit_model(&signed.payload.requested_model)
                    .context("Synthetic audit model required")?.evidence_class,
                "ranked":false
            })
        }
        AuditCommand::Replay { input } => replay(&input)?,
        AuditCommand::EndpointRehearsal {
            plan,
            plan_sha256,
            ledger,
        } => endpoint_rehearsal::verify(exe, &plan, &plan_sha256, &ledger)?,
        AuditCommand::Lock {
            input,
            out,
            registry,
            session_dir,
            endpoint_operator_public_key_file,
            expectations_protocol,
        } => write_lock(
            &out,
            &fs::read_to_string(input)?,
            registry.as_deref().zip(session_dir.as_deref()),
            &expectations_protocol,
            endpoint_operator_public_key_file
                .as_deref()
                .map(|path| super::attest::read_public_pin(&resolve(root, path)))
                .transpose()?
                .as_ref(),
        )?,
        AuditCommand::Compare(args) => return compare(root, exe, &args),
    };
    Ok((value, 0))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_diagnostic_names_each_route_it_used() {
        let names: Vec<_> = [
            (protocol::SYNTHETIC_DEEPSEEK_MODEL, "DeepSeek V4.1 Flash"),
            (protocol::SYNTHETIC_GLM_FLASH_MODEL, "GLM 5.3 Flash"),
            (protocol::SYNTHETIC_GLM_MODEL, "GLM 5.3"),
            (protocol::SYNTHETIC_KIMI_MODEL, "Kimi K3.1 Pro"),
        ]
        .into_iter()
        .map(|(requested, name)| {
            let model = protocol::synthetic_audit_model(requested).unwrap();
            let text = synthetic_independence_diagnostic(&model);
            assert!(
                text.starts_with(&format!("Synthetic-mediated {name} route.")),
                "{text}"
            );
            text
        })
        .collect();
        assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), 4);
    }
    #[test]
    fn dispatch_binding_rejects_coherent_but_different_history() {
        let request = protocol::Transcript::new("system", "opening")
            .unwrap()
            .render()
            .unwrap();
        let reservation = json!({"id":"slot:1","request_sha256":request.request_sha256,"request_bytes":request.request_bytes});
        let adapter = json!({"cli":"codex_cli","model":"audit-model","effort":"high"});
        let mut payload = adapter.clone();
        payload["system"] = json!(request.system);
        payload["messages"] = json!([{"role":"user","content":request.user}]);
        let rows = vec![
            json!({"event":"reservation","reservation":reservation,"request":request}),
            json!({"event":"dev_effective_request","reservation_id":"slot:1","payload":payload,"payload_sha256":protocol::digest(serde_json::to_vec(&payload).unwrap())}),
            json!({"event":"raw_response","reservation":reservation}),
        ];
        assert!(
            verify_dispatch_binding(
                &rows,
                std::slice::from_ref(&request),
                Some(&adapter),
                &BTreeSet::new()
            )
            .is_ok()
        );
        let other = protocol::Transcript::new("system", "different opening")
            .unwrap()
            .render()
            .unwrap();
        assert!(
            verify_dispatch_binding(&rows, &[other], Some(&adapter), &BTreeSet::new()).is_err()
        );
        let mut altered = rows.clone();
        altered[1]["payload"]["messages"][0]["content"] = json!("different");
        altered[1]["payload_sha256"] = json!(protocol::digest(
            serde_json::to_vec(&altered[1]["payload"]).unwrap()
        ));
        assert!(
            verify_dispatch_binding(
                &altered,
                std::slice::from_ref(&request),
                Some(&adapter),
                &BTreeSet::new()
            )
            .is_err()
        );
        for field in ["cli", "model", "effort"] {
            let mut altered = rows.clone();
            altered[1]["payload"][field] = json!("different");
            altered[1]["payload_sha256"] = json!(protocol::digest(
                serde_json::to_vec(&altered[1]["payload"]).unwrap()
            ));
            assert!(
                verify_dispatch_binding(
                    &altered,
                    std::slice::from_ref(&request),
                    Some(&adapter),
                    &BTreeSet::new()
                )
                .is_err(),
                "{field}"
            );
        }
        assert!(
            verify_dispatch_binding(
                &rows,
                &[request.clone(), request],
                Some(&adapter),
                &BTreeSet::new()
            )
            .is_err()
        );
    }

    #[test]
    fn reissue_requires_one_identical_new_reservation() {
        let request = protocol::Transcript::new("system", "opening")
            .unwrap()
            .render()
            .unwrap();
        let adapter = json!({"cli":"cursor_cli","model":"grok-4.7-high","effort":"high"});
        let mut payload = adapter.clone();
        payload["system"] = json!(request.system);
        payload["messages"] = json!([{"role":"user","content":request.user}]);
        let entry = |id: &str| {
            let reservation = json!({"id":id,"request_sha256":request.request_sha256,"request_bytes":request.request_bytes});
            vec![
                json!({"event":"reservation","reservation":reservation,"request":request}),
                json!({"event":"dev_effective_request","reservation_id":id,"payload":payload,"payload_sha256":protocol::digest(serde_json::to_vec(&payload).unwrap())}),
                json!({"event":"raw_response","reservation":reservation}),
            ]
        };
        let mut rows = entry("first");
        rows.extend(entry("second"));
        let discarded = BTreeSet::from(["first".to_owned()]);
        assert!(
            verify_dispatch_binding(
                &rows,
                std::slice::from_ref(&request),
                Some(&adapter),
                &discarded
            )
            .is_ok()
        );
        assert!(
            verify_dispatch_binding(
                &rows,
                std::slice::from_ref(&request),
                Some(&adapter),
                &BTreeSet::new()
            )
            .is_err()
        );
        let mut changed = rows.clone();
        changed[3]["reservation"]["request_sha256"] = json!(protocol::digest("other"));
        assert!(
            verify_dispatch_binding(
                &changed,
                std::slice::from_ref(&request),
                Some(&adapter),
                &discarded
            )
            .is_err()
        );
        let mut doubled = rows.clone();
        doubled.extend(entry("third"));
        assert!(
            verify_dispatch_binding(
                &doubled,
                std::slice::from_ref(&request),
                Some(&adapter),
                &BTreeSet::from(["first".to_owned(), "second".to_owned()])
            )
            .is_err()
        );
        let mut same_id = rows.clone();
        same_id[3]["reservation"]["id"] = json!("first");
        assert!(
            verify_dispatch_binding(
                &same_id,
                std::slice::from_ref(&request),
                Some(&adapter),
                &discarded
            )
            .is_err()
        );

        let mut over_budget = Vec::new();
        for index in 0..=protocol::MAX_GENERATIONS {
            over_budget.extend(entry(&format!("call-{index}")));
        }
        let requests = vec![request; protocol::MAX_GENERATIONS];
        let error =
            verify_dispatch_binding(&over_budget, &requests, Some(&adapter), &BTreeSet::new())
                .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("audit generation budget exceeded")
        );
    }

    #[test]
    fn cursor_deadline_reissue_rechecks_retained_bytes_and_disposition() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("process")).unwrap();
        let opening = json!({"company":"synthetic"});
        let mut scenario = opening.clone();
        scenario["reference"] = json!("reference/audit/*");
        let request =
            protocol::Transcript::new(audit::derive_system("conditional-v3"), scenario.to_string())
                .unwrap()
                .render()
                .unwrap();
        let answers: serde_json::Map<String, Value> = audit::conditional_v3_vocabulary()
            .all()
            .map(|entry| (entry.key.clone(), Value::Null))
            .collect();
        let envelope =
            json!({"expectations":{"schema":audit::conditional_lock::CONDITIONAL_V3_LOCK_SCHEMA,
            "answers":answers,"rules":{},"ambiguity":[],"unkeyed":[]}})
            .to_string();
        assert!(protocol_lock_bytes(&envelope, "conditional-v3").is_ok());
        let mut fp = json!({"transport_class":"process_boundary","cli":"cursor_cli","cli_version":"synthetic",
            "model":"grok-4.7-high","effort":"high","expected_served_models":[],"tool_list_check":"unreported",
            "audit_only":true,"ranked_candidate_eligible":false,"meter_unit":"sandboxed_cli_invocation",
            "upstream_turn_count":null,"upstream_completion_count":null,"upstream_output_cap":null,
            "requested_model_routing":"cursor_trusted","served_model_identity_verified":false,
            "served_model_check":"unreported","setup_sha256":protocol::digest("setup"),
            "executable_sha256":protocol::digest("exe"),"manifest_sha256":protocol::digest("manifest"),
            "sandbox_profile_sha256":SandboxPolicy::profile_sha256()});
        fp["boundary_sha256"] = json!(boundary_sha256(&fp));
        let identity = json!({"kind":fp["cli"],"version":fp["cli_version"],"executable_sha256":fp["executable_sha256"],"manifest_sha256":fp["manifest_sha256"]});
        let mut payload = json!({"cli":"cursor_cli","model":"grok-4.7-high","effort":"high",
            "system":request.system,"messages":[{"role":"user","content":request.user}]});
        let payload_sha = protocol::digest(serde_json::to_vec(&payload).unwrap());
        let mut rows = Vec::new();
        let build = |rows: &mut Vec<Value>,
                     id: &str,
                     stdout: &str,
                     timeout: bool,
                     text: Option<&str>| {
            let reservation = json!({"id":id,"slot_id":"synthetic-session","request_sha256":request.request_sha256,"request_bytes":request.request_bytes});
            rows.push(json!({"event":"reservation","reservation":reservation,"request":request}));
            rows.push(json!({"event":"dev_effective_request","reservation_id":id,"fingerprint":fp,"payload":payload,"payload_sha256":payload_sha}));
            let dispatch = json!({"event":"process_dispatch_reserved","schema":process_boundary::PROCESS_BOUNDARY_SCHEMA,
                "reservation_id":id,"request_sha256":request.request_sha256,"maximum_attempts":1,
                "dispatch":{"setup_sha256":fp["setup_sha256"],"identity_sha256":protocol::digest(identity.to_string())},
                "sandbox":{"profile_sha256":fp["sandbox_profile_sha256"]}});
            let dispatch_sha = protocol::digest(serde_json::to_vec(&dispatch).unwrap());
            rows.push(dispatch);
            let name = format!("process/{id}.stdout");
            fs::write(dir.path().join(&name), stdout).unwrap();
            let empty = json!({"sha256":protocol::digest([]),"bytes":0,"retained_bytes":0,"truncated":false,"lossless":true});
            let exit = json!({"event":"process_exit_receipt","schema":process_boundary::PROCESS_BOUNDARY_SCHEMA,
                "reservation_id":id,"dispatch_event_sha256":dispatch_sha,
                "exit":{"launched":true,"returncode":if timeout {-1} else {0},"timed_out":timeout,
                    "stdout":{"sha256":protocol::digest(stdout),"bytes":stdout.len(),"retained_bytes":stdout.len(),"truncated":false,"lossless":true},
                    "stderr":empty,"sidecars":[],"work_dir_entries":[],"stat_unchanged":true},"retained":[name]});
            let exit_sha = protocol::digest(serde_json::to_vec(&exit).unwrap());
            rows.push(exit);
            rows.push(json!({"event":"raw_response","reservation":reservation,"response":{
                "framing":if timeout {"deadline_exceeded"} else {"complete"},
                "text":text,"raw_envelope":{"process_receipt_sha256":[dispatch_sha,exit_sha],"response":{"text":text}}}}));
        };
        let first = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"Grok 4.7 High\"}\n",
            "{\"type\":\"user\"}\n{\"type\":\"connection\",\"subtype\":\"reconnecting\",\"attempt\":1}\n",
            "{\"type\":\"retry\",\"subtype\":\"starting\",\"attempt\":1}\n{\"type\":\"connection\",\"subtype\":\"reconnected\"}\n"
        );
        let second = [
            json!({"type":"system","subtype":"init","model":"Grok 4.7 High"}),
            json!({"type":"user"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":envelope}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":envelope}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        build(&mut rows, "first", first, true, None);
        build(&mut rows, "second", &second, false, Some(&envelope));
        let pins =
            conditional_pins_for(&std::env::current_exe().unwrap(), "conditional-v3").unwrap();
        let auditor = audit::AuditorTuple {
            vendor: "xai".into(),
            cli: "cursor_cli".into(),
            model: "grok-4.7-high".into(),
            effort: "high".into(),
        };
        let session = json!({"schema":SESSION_SCHEMA,"session":"synthetic-session",
            "corpus":"v6_dev","company":"synthetic","company_sha256":protocol::digest("company"),
            "auditor":auditor,"designer_vendors":["anthropic","openai"],
            "cursor_reissue_policy":audit::CURSOR_REISSUE_POLICY,"transport":audit::OFFICIAL_CURSOR_TRANSPORT,
            "adapter":fp,"probe_pin":null,"probe_run_dir":null,"conditional_pins":pins,
            "system_sha256":pins.system_sha256,"spec_sha256":pins.spec_sha256,
            "expectations_format_sha256":pins.reference_sha256,"vocabulary_sha256":pins.vocabulary_sha256,
            "binary_sha256":pins.binary_sha256});
        let discard_row = json!({"transport_discard":{"reservation_id":"first","next_reservation_id":"second",
            "request_sha256":request.request_sha256,"process_receipt_sha256":rows[4]["response"]["raw_envelope"]["process_receipt_sha256"]}});
        let inference_row = json!({"inference_request":{"sha256":request.request_sha256,"serialized_bytes":request.request_bytes}});
        let transcript = format!("{}\n{}\n", discard_row, inference_row);
        fs::write(dir.path().join("transcript.jsonl"), &transcript).unwrap();
        let ledger = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(dir.path().join("ledger.jsonl"), &ledger).unwrap();
        fs::write(
            dir.path().join("opening.jsonl"),
            json!({"opening":opening}).to_string(),
        )
        .unwrap();
        fs::write(dir.path().join("session.json"), session.to_string()).unwrap();
        fs::write(dir.path().join(ENVELOPE_FILE), &envelope).unwrap();
        let result = json!({"schema":SESSION_SCHEMA,"session":"synthetic-session","termination":"expectations",
            "turns":0,"dispatched_requests":1,"provider_calls":2,"expectations_sha256":protocol::digest(&envelope),
            "ledger_sha256":protocol::digest(&ledger),"transcript_sha256":protocol::digest(&transcript)});
        fs::write(dir.path().join("result.json"), result.to_string()).unwrap();
        let discarded =
            verify_cursor_dispositions(dir.path(), &session, &rows, transcript.as_bytes(), &result)
                .unwrap();
        assert_eq!(discarded, BTreeSet::from(["first".to_owned()]));
        assert!(transport_evidence(dir.path(), &session, &rows, 2, &discarded).is_ok());
        assert!(
            verify_dispatch_binding(&rows, std::slice::from_ref(&request), Some(&fp), &discarded)
                .is_ok()
        );
        let output = session_output(dir.path()).unwrap();
        assert_eq!(output.calls_rechecked, 2);
        let mut wrong_session_rows = rows.clone();
        wrong_session_rows[0]["reservation"]["slot_id"] = json!("different-session");
        let wrong_session_ledger = wrong_session_rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(dir.path().join("ledger.jsonl"), &wrong_session_ledger).unwrap();
        let mut wrong_session_result = result.clone();
        wrong_session_result["ledger_sha256"] = json!(protocol::digest(&wrong_session_ledger));
        fs::write(
            dir.path().join("result.json"),
            wrong_session_result.to_string(),
        )
        .unwrap();
        assert!(session_output(dir.path()).is_err());
        fs::write(dir.path().join("ledger.jsonl"), &ledger).unwrap();
        fs::write(dir.path().join("result.json"), result.to_string()).unwrap();
        let mut registered = audit::RegisteredSession {
            session: "synthetic-session".into(),
            corpus: "v6_dev".into(),
            company: "synthetic".into(),
            company_sha256: protocol::digest("company"),
            auditor,
            designer_vendors: vec!["anthropic".into(), "openai".into()],
            transport: audit::OFFICIAL_CURSOR_TRANSPORT.into(),
            conditional_pins: Some(pins),
            admission_sha256: None,
            cursor_adapter_sha256: Some(protocol::digest(serde_json::to_vec(&fp).unwrap())),
            copilot_adapter_sha256: None,
            cursor_reissue_policy: None,
            lock_sha256: None,
            binding: None,
        };
        assert!(matches_registration(&output, &registered).is_err());
        registered.cursor_reissue_policy = Some(audit::CURSOR_REISSUE_POLICY.into());
        assert!(matches_registration(&output, &registered).is_ok());
        // The observed split is separately reparsed; neither fragment is a turn.
        let split = [
            json!({"type":"system","subtype":"init","model":"Grok 4.7 High"}),
            json!({"type":"user"}),
            json!({"type":"connection","subtype":"reconnecting","attempt":1}),
            json!({"type":"assistant","timestamp_ms":1,"message":{"content":[{"type":"text","text":"first"}]}}),
            json!({"type":"retry","subtype":"starting","attempt":1}),
            json!({"type":"retry","subtype":"resuming","attempt":1}),
            json!({"type":"connection","subtype":"reconnected"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"second"}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"firstsecond"}),
        ].iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        let mut split_rows = Vec::new();
        build(&mut split_rows, "split", &split, false, None);
        split_rows[4]["response"]["framing"] = json!("incomplete");
        split_rows[4]["response"]["error_class"] = json!("cli_client_retry");
        build(&mut split_rows, "second", &second, false, Some(&envelope));
        let split_discards = cursor_reissue_eligible(dir.path(), &session, &split_rows).unwrap();
        assert_eq!(split_discards, BTreeSet::from(["split".to_owned()]));
        assert!(transport_evidence(dir.path(), &session, &split_rows, 2, &split_discards).is_ok());
        assert!(
            verify_dispatch_binding(
                &split_rows,
                std::slice::from_ref(&request),
                Some(&fp),
                &split_discards
            )
            .is_ok()
        );
        let split_marker = json!({"transport_discard":{"reservation_id":"split","next_reservation_id":"second",
            "request_sha256":request.request_sha256,"process_receipt_sha256":split_rows[4]["response"]["raw_envelope"]["process_receipt_sha256"]}});
        let split_transcript = format!(
            "{}\n{}\n",
            split_marker,
            json!({"inference_request":{"sha256":request.request_sha256,"serialized_bytes":request.request_bytes}})
        );
        let split_ledger = split_rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(dir.path().join("ledger.jsonl"), &split_ledger).unwrap();
        fs::write(dir.path().join("transcript.jsonl"), &split_transcript).unwrap();
        let mut split_result = result.clone();
        split_result["ledger_sha256"] = json!(protocol::digest(&split_ledger));
        split_result["transcript_sha256"] = json!(protocol::digest(&split_transcript));
        fs::write(dir.path().join("result.json"), split_result.to_string()).unwrap();
        assert!(session_output(dir.path()).is_ok());

        // A permitted same-request continuation can itself time out. Only the first
        // process was discarded; the second is the terminal model outcome.
        let mut terminal_rows = Vec::new();
        build(&mut terminal_rows, "first", first, true, None);
        build(&mut terminal_rows, "second", first, true, None);
        let terminal_ledger = terminal_rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let terminal_result = json!({"schema":SESSION_SCHEMA,"session":"synthetic-session",
            "termination":"terminal_model_outcome","turns":0,"dispatched_requests":1,
            "provider_calls":2,"expectations_sha256":null,
            "ledger_sha256":protocol::digest(&terminal_ledger),"transcript_sha256":protocol::digest(&transcript)});
        fs::write(dir.path().join("ledger.jsonl"), &terminal_ledger).unwrap();
        fs::write(dir.path().join("transcript.jsonl"), &transcript).unwrap();
        fs::write(dir.path().join("result.json"), terminal_result.to_string()).unwrap();
        fs::remove_file(dir.path().join(ENVELOPE_FILE)).unwrap();
        let replayed = replay(dir.path()).unwrap();
        assert_eq!(replayed["rendered_requests"], 1);
        assert_eq!(replayed["retained_action_receipts"], 0);
        assert_eq!(replayed["provider_calls"], 0);
        assert!(session_output(dir.path()).is_err());

        for termination in ["expectations", "turn_limit"] {
            let mut wrong_outcome = terminal_result.clone();
            wrong_outcome["termination"] = json!(termination);
            assert!(
                verify_cursor_dispositions(
                    dir.path(),
                    &session,
                    &terminal_rows,
                    transcript.as_bytes(),
                    &wrong_outcome
                )
                .is_err()
            );
        }

        // An eligible response must spend its reissue before any subsequent ordinary request.
        let ordinary = format!("{inference_row}\n{inference_row}\n");
        let mut wrong_outcome = terminal_result.clone();
        wrong_outcome["transcript_sha256"] = json!(protocol::digest(&ordinary));
        assert!(
            verify_cursor_dispositions(
                dir.path(),
                &session,
                &terminal_rows,
                ordinary.as_bytes(),
                &wrong_outcome
            )
            .is_err()
        );

        // The hard cap can retain one final deadline without an explicit reissue.
        let mut capped_rows = Vec::new();
        for index in 1..protocol::MAX_GENERATIONS {
            build(
                &mut capped_rows,
                &format!("capped-{index}"),
                &second,
                false,
                Some(&envelope),
            );
        }
        build(&mut capped_rows, "capped-terminal", first, true, None);
        let capped = format!("{inference_row}\n").repeat(protocol::MAX_GENERATIONS);
        let mut capped_result = terminal_result.clone();
        capped_result["transcript_sha256"] = json!(protocol::digest(&capped));
        capped_result["provider_calls"] = json!(protocol::MAX_GENERATIONS);
        capped_result["turns"] = json!(protocol::MAX_GENERATIONS - 1);
        capped_result["dispatched_requests"] = json!(protocol::MAX_GENERATIONS);
        assert!(
            verify_cursor_dispositions(
                dir.path(),
                &session,
                &capped_rows,
                capped.as_bytes(),
                &capped_result
            )
            .unwrap()
            .is_empty()
        );
        capped_result["termination"] = json!("turn_limit");
        assert!(
            verify_cursor_dispositions(
                dir.path(),
                &session,
                &capped_rows,
                capped.as_bytes(),
                &capped_result
            )
            .is_err()
        );

        // An incomplete/split reissue must remain quarantined rather than close as a deadline.
        let mut split_terminal = terminal_rows[..5].to_vec();
        split_terminal.extend_from_slice(&split_rows[..5]);
        let mut split_after_deadline = discard_row.clone();
        split_after_deadline["transport_discard"]["next_reservation_id"] = json!("split");
        let incomplete = format!("{split_after_deadline}\n{inference_row}\n");
        let mut incomplete_result = terminal_result.clone();
        incomplete_result["transcript_sha256"] = json!(protocol::digest(&incomplete));
        assert!(
            verify_cursor_dispositions(
                dir.path(),
                &session,
                &split_terminal,
                incomplete.as_bytes(),
                &incomplete_result
            )
            .is_err()
        );

        // A correctly linked receipt chain still cannot spend a second reissue.
        build(&mut terminal_rows, "third", first, true, None);
        let second_discard = json!({"transport_discard":{"reservation_id":"second","next_reservation_id":"third",
            "request_sha256":request.request_sha256,"process_receipt_sha256":terminal_rows[9]["response"]["raw_envelope"]["process_receipt_sha256"]}});
        let multiple = format!("{discard_row}\n{second_discard}\n{inference_row}\n");
        let mut multiple_result = terminal_result;
        multiple_result["transcript_sha256"] = json!(protocol::digest(&multiple));
        multiple_result["provider_calls"] = json!(3);
        let err = verify_cursor_dispositions(
            dir.path(),
            &session,
            &terminal_rows,
            multiple.as_bytes(),
            &multiple_result,
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "discard reissue differs or is itself discarded"
        );
        fs::write(dir.path().join("process/second.stdout"), &second).unwrap();

        // Frozen Cursor resumes emit one terminal answer after reconnecting. It is not the
        // malformed two-fragment split covered by the one-time discard policy.
        let resumed_answer = [
            json!({"type":"system","subtype":"init","model":"Grok 4.7 High"}),
            json!({"type":"user"}),
            json!({"type":"connection","subtype":"reconnecting","attempt":1}),
            json!({"type":"retry","subtype":"starting","attempt":1,"is_resume":true}),
            json!({"type":"retry","subtype":"resuming","attempt":1,"checkpoint_turn_count":1}),
            json!({"type":"connection","subtype":"reconnected"}),
            json!({"type":"thinking","subtype":"completed"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":envelope}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":envelope}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let mut resumed_rows = Vec::new();
        build(&mut resumed_rows, "resumed", &resumed_answer, false, None);
        resumed_rows[4]["response"]["framing"] = json!("incomplete");
        resumed_rows[4]["response"]["error_class"] = json!("cli_client_retry");
        assert!(
            cursor_reissue_eligible(dir.path(), &session, &resumed_rows)
                .unwrap()
                .is_empty()
        );

        // A timed-out stream with numbered stalled reconnects is independently
        // reparsed, rather than trusting the legacy client-retry classification.
        let pending = [
            json!({"type":"system","subtype":"init","model":"Grok 4.7 High"}),
            json!({"type":"user"}),
            json!({"type":"connection","subtype":"reconnecting","attempt":1}),
            json!({"type":"assistant","timestamp_ms":1,"message":{"content":[{"type":"text","text":"partial"}]}}),
            json!({"type":"retry","subtype":"starting","attempt":1}),
            json!({"type":"connection","subtype":"reconnecting","attempt":2}),
            json!({"type":"retry","subtype":"starting","attempt":2}),
        ].iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        let mut pending_rows = Vec::new();
        build(&mut pending_rows, "pending", &pending, true, None);
        pending_rows[4]["response"]["framing"] = json!("incomplete");
        pending_rows[4]["response"]["error_class"] = json!("cli_client_retry");
        build(&mut pending_rows, "second", &second, false, Some(&envelope));
        let pending_discards =
            cursor_reissue_eligible(dir.path(), &session, &pending_rows).unwrap();
        assert_eq!(pending_discards, BTreeSet::from(["pending".to_owned()]));
        assert!(
            transport_evidence(dir.path(), &session, &pending_rows, 2, &pending_discards).is_ok()
        );
        assert!(
            verify_dispatch_binding(
                &pending_rows,
                std::slice::from_ref(&request),
                Some(&fp),
                &pending_discards
            )
            .is_ok()
        );
        // A clean process with malformed action JSON stays an ordinary rejected turn.
        let bad_action = [
            json!({"type":"system","subtype":"init","model":"Grok 4.7 High"}),
            json!({"type":"user"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"{"}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"{"}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let mut normal_rows = Vec::new();
        build(&mut normal_rows, "normal", &bad_action, false, Some("{"));
        assert!(
            cursor_reissue_eligible(dir.path(), &session, &normal_rows)
                .unwrap()
                .is_empty()
        );
        assert!(audit::generation("{").batch.is_none());
        let wrong_link = transcript.replace("second", "other");
        let err =
            verify_cursor_dispositions(dir.path(), &session, &rows, wrong_link.as_bytes(), &result)
                .unwrap_err();
        assert_eq!(
            err.to_string(),
            "session transcript differs from the one the session closed with"
        );
        let mut wrong_link_result = result;
        wrong_link_result["transcript_sha256"] = json!(protocol::digest(&wrong_link));
        let err = verify_cursor_dispositions(
            dir.path(),
            &session,
            &rows,
            wrong_link.as_bytes(),
            &wrong_link_result,
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "discard disposition or transcript request binding differs"
        );
        fs::write(
            dir.path().join("process/first.stdout"),
            format!("{first}{{\"type\":\"tool_call\"}}\n"),
        )
        .unwrap();
        assert!(cursor_reissue_eligible(dir.path(), &session, &rows).is_err());
        fs::write(dir.path().join("process/first.stdout"), "").unwrap();
        assert!(cursor_deadline_stdout_safe(dir.path(), &["process/first.stdout".into()]).unwrap());
        for bad in [
            "{\"type\":\"result\"}\n",
            "{\"type\":\"tool_call\"}\n",
            "{\"type\":\"unknown\"}\n",
            "not-json\n",
        ] {
            fs::write(dir.path().join("process/first.stdout"), bad).unwrap();
            assert!(
                !cursor_deadline_stdout_safe(dir.path(), &["process/first.stdout".into()]).unwrap()
            );
        }
        payload["model"] = json!("different");
        assert_ne!(
            protocol::digest(serde_json::to_vec(&payload).unwrap()),
            payload_sha
        );
    }

    #[test]
    fn cursor_split_reissue_recognizer_rejects_tools_and_ambiguous_sequences() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("process")).unwrap();
        let events = vec![
            json!({"type":"system","subtype":"init","model":"Grok 4.7 High"}),
            json!({"type":"user"}),
            json!({"type":"connection","subtype":"reconnecting","attempt":1}),
            json!({"type":"assistant","timestamp_ms":1,"message":{"content":[{"type":"text","text":"one"}]}}),
            json!({"type":"retry","subtype":"starting","attempt":1}),
            json!({"type":"retry","subtype":"resuming","attempt":1}),
            json!({"type":"connection","subtype":"reconnected"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"two"}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"onetwo"}),
        ];
        let check = |events: &[Value]| {
            let bytes = events
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            fs::write(dir.path().join("process/call.stdout"), bytes).unwrap();
            cursor_split_stdout_safe(dir.path(), &["process/call.stdout".into()]).unwrap()
        };
        assert!(check(&events));
        for mutate in 0..7 {
            let mut bad = events.clone();
            match mutate {
                0 => bad[3]["timestamp_ms"] = Value::Null,
                1 => bad[7]["timestamp_ms"] = json!(2),
                2 => bad[8]["result"] = json!("one"),
                3 => bad[4]["attempt"] = json!(2),
                4 => bad[7]["message"]["content"][0]["type"] = json!("tool"),
                5 => bad.insert(7, json!({"type":"tool_call"})),
                _ => bad.push(json!({"type":"unknown"})),
            }
            assert!(!check(&bad), "mutation {mutate}");
        }
        let mut duplicate = events.clone();
        duplicate[7]["message"]["content"][0]["text"] = json!("one");
        duplicate[8]["result"] = json!("oneone");
        assert!(check(&duplicate));
        let mut complete_json = events.clone();
        complete_json[3]["message"]["content"][0]["text"] = json!("{\"actions\":");
        complete_json[7]["message"]["content"][0]["text"] = json!("[]}");
        complete_json[8]["result"] = json!("{\"actions\":[]}");
        assert!(!check(&complete_json));

        let resumed_answer = vec![
            json!({"type":"system","subtype":"init","model":"Grok 4.7 High"}),
            json!({"type":"user"}),
            json!({"type":"connection","subtype":"reconnecting","attempt":1}),
            json!({"type":"retry","subtype":"starting","attempt":1,"is_resume":true}),
            json!({"type":"retry","subtype":"resuming","attempt":1,"checkpoint_turn_count":1}),
            json!({"type":"connection","subtype":"reconnected"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"one answer"}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"one answer"}),
        ];
        assert!(!check(&resumed_answer));

        let mut post_answer = events.clone();
        post_answer.push(json!({"type":"assistant","message":{"content":[{"type":"text","text":"late answer"}]}}));
        assert!(!check(&post_answer));
    }

    #[test]
    fn lock_checks_before_creation_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("lock.json");
        assert!(write_lock(&out, "invalid", None, "v1", None).is_err());
        assert!(!out.exists());
        write_lock(
            &out,
            r#"{"expectations":{"ambiguity":true}}"#,
            None,
            "v1",
            None,
        )
        .unwrap();
        assert!(write_lock(&out, r#"{"expectations":{}}"#, None, "v1", None).is_err());
    }

    fn registration(company: &str) -> RegistryEvent {
        RegistryEvent::Register {
            corpus: audit::DEV_CORPUS.into(),
            company: company.into(),
            company_sha256: protocol::digest(company),
            auditor: audit::AuditorTuple {
                vendor: "openai".into(),
                cli: "codex_cli".into(),
                model: "auditor-model".into(),
                effort: "high".into(),
            },
            designer_vendors: vec!["anthropic".into()],
            transport: "scripted".into(),
        }
    }

    #[test]
    fn a_new_registry_opens_with_the_fixed_designer_set_and_appends_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let registry = dir.path().join("registry.jsonl");
        // A lock cannot open a registry, and leaves nothing behind.
        let lock = RegistryEvent::Lock {
            session: protocol::digest("unknown"),
            lock_sha256: protocol::digest("lock"),
            expectations_sha256: protocol::digest("raw"),
            ledger_sha256: protocol::digest("ledger"),
            transcript_sha256: protocol::digest("transcript"),
        };
        assert!(registry_append(&registry, lock).is_err());
        assert!(!registry.exists());
        let session = registry_append(&registry, registration("northbank")).unwrap();
        let chain = read_registry(&registry).unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(
            chain.designer_vendors(),
            Some(&["anthropic".to_owned()][..])
        );
        assert_eq!(chain.head(), session);
        // A registered lock needs the session's own output directory.
        let out = dir.path().join("lock.json");
        let envelope = r#"{"expectations":{"answers":{}}}"#;
        let empty = dir.path().join("empty");
        fs::create_dir(&empty).unwrap();
        assert!(write_lock(&out, envelope, Some((&registry, &empty)), "v1", None).is_err());
        assert!(!out.exists());
        assert_eq!(read_registry(&registry).unwrap().len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&registry).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // A registry another process is extending is refused, not raced.
        let mut busy = registry.clone().into_os_string();
        busy.push(".lock");
        fs::write(&busy, b"").unwrap();
        assert!(registry_append(&registry, registration("cedar")).is_err());
        fs::remove_file(&busy).unwrap();
        registry_append(&registry, registration("cedar")).unwrap();
        assert!(!PathBuf::from(&busy).exists());
    }

    #[test]
    fn custody_audit_pins_are_cross_checked_against_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let registry = dir.path().join("registry.jsonl");
        registry_append(&registry, registration("northbank")).unwrap();
        let head = read_registry(&registry).unwrap().head();
        let (lite_pack, deep_pack) = (protocol::digest("lite"), protocol::digest("deep"));
        let manifest = |name: &str, value: Value| {
            let bytes = serde_json::to_vec(&value).unwrap();
            fs::write(dir.path().join(name), &bytes).unwrap();
            protocol::digest(&bytes)
        };
        let body = |tier: &str, pack: &str| json!({"schema":super::super::coverage::PRODUCTIONS_SCHEMA,"tier":tier,"audit_pack_sha256":pack,"productions":["a/1","b/2"]});
        let lite_pin = manifest("lite.json", body("v6_lite", &lite_pack));
        let deep_pin = manifest("deep.json", body("v6_deep", &deep_pack));
        let files = CustodyAuditFiles {
            audit_registry: Some(registry.clone()),
            lite_productions: Some(dir.path().join("lite.json")),
            deep_productions: Some(dir.path().join("deep.json")),
        };
        let check = |files: &CustodyAuditFiles, head: Option<&str>, lite: &str, deep: &str| {
            custody_audit_pins(
                files,
                head,
                [
                    (lite_pack.as_str(), Some(lite)),
                    (deep_pack.as_str(), Some(deep)),
                ],
            )
        };
        let report = check(&files, Some(&head), &lite_pin, &deep_pin).unwrap();
        assert_eq!(report["cross_checked"], true);
        assert_eq!(report["registry_head"], head);
        assert_eq!(report["corpora"][0]["productions"], 2);
        // Without files nothing is claimed; a partial set is refused.
        let none = CustodyAuditFiles::default();
        assert_eq!(
            check(&none, Some(&head), &lite_pin, &deep_pin).unwrap(),
            json!({"cross_checked":false})
        );
        let partial = CustodyAuditFiles {
            audit_registry: Some(registry.clone()),
            ..Default::default()
        };
        assert!(check(&partial, Some(&head), &lite_pin, &deep_pin).is_err());
        // A v1 record, another head, manifests swapped or for another tier or corpus.
        let error = |result: Result<Value>| result.unwrap_err().to_string();
        assert!(error(check(&files, None, &lite_pin, &deep_pin)).contains("schema v1"));
        assert!(
            error(check(
                &files,
                Some(audit::REGISTRY_GENESIS),
                &lite_pin,
                &deep_pin
            ))
            .contains("registry head differs")
        );
        assert!(
            error(check(&files, Some(&head), &deep_pin, &lite_pin)).contains("digest mismatch")
        );
        let wrong_tier = manifest("lite.json", body("v6_deep", &lite_pack));
        assert!(
            error(check(&files, Some(&head), &wrong_tier, &deep_pin))
                .contains("not this tier's audit corpus manifest")
        );
        let wrong_pack = manifest("lite.json", body("v6_lite", &deep_pack));
        assert!(check(&files, Some(&head), &wrong_pack, &deep_pin).is_err());
        let mut unsorted = body("v6_lite", &lite_pack);
        unsorted["productions"] = json!(["b/2", "a/1"]);
        let unsorted = manifest("lite.json", unsorted);
        assert!(check(&files, Some(&head), &unsorted, &deep_pin).is_err());
        // An edited registry no longer parses as a chain.
        let text = fs::read_to_string(&registry).unwrap();
        fs::write(&registry, text.replacen("northbank", "southbank", 1)).unwrap();
        let lite_pin = manifest("lite.json", body("v6_lite", &lite_pack));
        assert!(check(&files, Some(&head), &lite_pin, &deep_pin).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn registry_preflight_accepts_only_regular_or_fresh_entries() {
        use std::os::unix::fs::symlink;
        let custody = tempfile::tempdir().unwrap();
        let roots = [custody.path().to_owned()];
        let registry = custody.path().join("registry");
        protect_registry(&roots, &registry).unwrap();
        fs::write(&registry, b"neutral").unwrap();
        protect_registry(&roots, &registry).unwrap();
        let alias = custody.path().join("alias");
        symlink("registry", &alias).unwrap();
        assert!(protect_registry(&roots, &alias).is_err());
        fs::remove_file(registry).unwrap();
        assert!(protect_registry(&roots, &alias).is_err());
        assert!(protect_registry(&roots, custody.path()).is_err());
    }

    #[test]
    fn sandbox_roots_must_cover_what_the_auditor_must_not_read() {
        let protected = tempfile::tempdir().unwrap();
        let open = tempfile::tempdir().unwrap();
        fs::write(protected.path().join("pack.json"), b"{}").unwrap();
        fs::write(open.path().join("pack.json"), b"{}").unwrap();
        let roots = [protected.path().to_path_buf()];
        must_protect(&roots, &protected.path().join("pack.json"), "audit pack").unwrap();
        must_protect(&roots, protected.path(), "output directory").unwrap();
        let error = must_protect(&roots, &open.path().join("pack.json"), "audit pack")
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("audit pack is outside every protected root"));
        assert!(must_protect(&roots, &protected.path().join("absent"), "registry").is_err());
        assert!(must_protect(&[], protected.path(), "checkout").is_err());
    }
}
