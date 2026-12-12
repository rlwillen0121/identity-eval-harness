//! Ranked tier admission, registration anchor, execution, status and entry bundling.
//! Only `run` reaches a model, through the admitted transport. Private pack content stays
//! in the owner-only run directory:
//! stdout carries states, counts and digests, and failure detail goes to `operator-log.jsonl`
//! there. `v6 preflight --ranked` keeps refusing; a ranked run is admitted only here.
use super::attest::{read_json, read_public_pin};
use super::audit_pack::{self, Pack};
use super::run::{self, DryRun, DryRunFault, Input, SlotContext, SlotExit};
use super::*;
use ib_providers::cli::boundary::ProcessIdentity;
use ib_v6::attestation::ranked_runtime::{SignedRankedRuntime, verify_ranked_runtime};
use ib_v6::attestation::{
    self as att, EntryCommitmentPayload, RunAdmissionPayload, SealExpectations, SignedRunAdmission,
    SignedSeal, VerifiedRunAdmission, VerifiedSeal,
};
use ib_v6::gates::operator::{
    CALIBRATION_OWNER_CERTIFIED, CalibrationCertification, DIRECT_DISCLOSURE_SCOPE,
    PRECOMMIT_SCHEMA_V5, PRECOMMIT_SCHEMA_V6, PRIVATE_EVIDENCE_OWNER_CERTIFIED,
    PUBLIC_AUDIT_OWNER_CERTIFIED, PrivateEvidenceCertification, PublicAuditCertification,
};
use ib_v6::preflight::{
    self, Condition, DRY_RUN_CLASS, OPENAI_ENDPOINT_CLASS, PROCESS_BOUNDARY_CLASS,
};
use ib_v6::protocol::{CpaDevAdapter, process_boundary::CliPins, process_probe};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

const RECEIPT_SCHEMA: &str = "identitybench.v6.ranked-admission-receipt.v2";
const ANCHOR_SCHEMA: &str = "identitybench.v6.registration-anchor.v1";
const SLOTS_SCHEMA: &str = "identitybench.v6.ranked-slots.v1";
const LEDGER: &str = "tier-ledger.jsonl";
const LOG: &str = "operator-log.jsonl";
/// Host paths the run needs to reopen its boundary. Owner-only, beside the registration and
/// never in the entry bundle: the bundled `registration/launch.json` holds only its digest.
const HOST_LAUNCH: &str = "host-launch.json";
/// Held for the whole of every command that writes a run directory after admission.
const RUN_LOCK: &str = ".run.lock";
/// The specification this binary was built from; a ranked admission requires the seal's.
const COMPILED_SPEC: &[u8] = include_bytes!("../../../../SPEC-v6.md");
/// What the single-registration condition can and cannot see.
pub(super) const REGISTRY_SCOPE: &str = "operator-local: the registry is a directory on the operator's host, so it refuses a second admission only within that directory; standings additionally count every registration among the entries they are given, void or incomplete ones included, and see nothing beyond them";
const PRIVATE_OUTPUT: &str = "fresh, owner-only (0700) and outside the checkout";
/// Every file `registration/` may hold; anything else fails the entry bundle.
const REGISTRATION_FILES: [&str; 9] = [
    "admission-payload.json",
    "admission-receipt.json",
    "admission.json",
    "anchor-external-receipt",
    "anchor.json",
    "fingerprint.json",
    "launch.json",
    "probe-pin.json",
    "slots.json",
];
const ATTESTED_ONLY: [&str; 3] = [
    "vendor data-use setting of the account",
    "exclusive use of the account during the run",
    "inspection of any vendor wrapper around the pinned executable",
];

#[derive(Debug, Args)]
pub struct RankedArgs {
    #[command(subcommand)]
    pub command: RankedCommand,
}

/// Externally supplied pins for the seal and its sealed tier pack.
#[derive(Debug, Args)]
pub struct SealPins {
    /// Signed seal built by `v6 seal build`.
    #[arg(long)]
    pub seal: PathBuf,
    /// Coverage bytes bound by the signed seal; current admission requires strict targeting.
    #[arg(long)]
    pub seal_coverage: Option<PathBuf>,
    /// Independently pinned 32-byte public key of the seal.
    #[arg(long)]
    pub seal_public_key_file: PathBuf,
    /// Independently obtained seal expectations.
    #[arg(long)]
    pub expectations: PathBuf,
    /// The sealed tier pack; its exact bytes must reproduce the seal.
    #[arg(long)]
    pub operator_pack: PathBuf,
}

#[derive(Debug, Subcommand)]
pub enum RankedCommand {
    /// Check every mechanical admission condition with its evidence digest and write the
    /// registration and the unsigned run admission. No model call.
    Admit(Box<AdmitArgs>),
    /// Anchor the signed admission before the first slot. `--local-only` is disclosed and
    /// never ranked; otherwise an external receipt must name the admission digest.
    Anchor {
        #[arg(long)]
        run: PathBuf,
        #[arg(
            long,
            conflicts_with = "external_receipt",
            required_unless_present = "external_receipt"
        )]
        local_only: bool,
        #[arg(long)]
        external_receipt: Option<PathBuf>,
    },
    /// Run every company of the tier once, in registered order. Exit 4: paused before
    /// inference (resume later); 3: void; 5: halted on an infrastructure error; 6: the
    /// optional company-job limit ended this invocation at a resumable company boundary.
    Run(Box<RunTierArgs>),
    /// Report a tier run's state and counts from its records. No verification, no model call.
    Status {
        #[arg(long)]
        run: PathBuf,
    },
    /// Commit a completed tier run's entry bundle and write the unsigned entry payload.
    Bundle {
        #[arg(long)]
        run: PathBuf,
    },
    /// Write the public synthetic tier pack the ranked dry run uses.
    #[command(hide = true)]
    Fixture {
        #[arg(long, value_parser = ["v6_lite", "v6_deep"])]
        tier: String,
        #[arg(long)]
        out: PathBuf,
    },
}

/// Public publication evidence required for live ranked admission and execution.
#[derive(Debug, Args)]
pub(super) struct RankedPublication {
    #[arg(long)]
    precommit: Option<PathBuf>,
    #[arg(long)]
    beacon_record: Option<PathBuf>,
    /// Exact public Dev clean-room comparison pinned by the precommit.
    #[arg(long)]
    dev_clean_room_comparison: Option<PathBuf>,
    /// Exact Lite audit clean-room comparison for a schema-v5 precommit.
    #[arg(long)]
    lite_clean_room_comparison: Option<PathBuf>,
    /// Exact Deep audit clean-room comparison for a schema-v5 precommit.
    #[arg(long)]
    deep_clean_room_comparison: Option<PathBuf>,
    /// Release review receipt committed before the beacon round.
    #[arg(long)]
    release_review: Option<PathBuf>,
    #[command(flatten)]
    publication: super::seal::PublicationArgs,
}

#[derive(Debug, Args)]
pub struct AdmitArgs {
    #[command(flatten)]
    pins: SealPins,
    #[command(flatten)]
    publication: RankedPublication,
    #[arg(long)]
    model: String,
    #[arg(long)]
    effort: String,
    #[arg(long, value_parser = ["claude", "codex", "agy", "cursor", "copilot"], required_unless_present_any = ["scripted_dry_run", "openai_endpoint_url_env"], conflicts_with = "openai_endpoint_url_env")]
    native_cli: Option<String>,
    /// Environment variable containing the explicit OpenAI-compatible base URL.
    #[arg(long, conflicts_with = "scripted_dry_run")]
    openai_endpoint_url_env: Option<String>,
    /// Environment variable containing the endpoint credential, if required.
    #[arg(long, requires = "openai_endpoint_url_env")]
    openai_endpoint_key_env: Option<String>,
    /// Documented maximum output tokens for this endpoint model and mode, matching its probe.
    #[arg(long, requires = "openai_endpoint_url_env", value_parser = clap::value_parser!(u64).range(1..))]
    endpoint_max_output_tokens: Option<u64>,
    /// Seal-authority certificate authorizing an alternate runtime for this transport.
    #[arg(long, conflicts_with = "scripted_dry_run")]
    runtime_certificate: Option<PathBuf>,
    /// Canonical absolute path of the vendor's native executable.
    #[arg(long, requires = "native_cli")]
    native_cli_binary: Option<PathBuf>,
    /// Independently obtained SHA-256 of that executable.
    #[arg(long, requires = "native_cli")]
    native_cli_sha256: Option<String>,
    /// The vendor's code-signing team identifier, obtained independently; `codesign --verify
    /// --strict` must pass and report exactly this team.
    #[arg(long, requires = "native_cli")]
    native_cli_team_id: Option<String>,
    /// Directory the sandboxed CLI must not read or write; repeat for each root.
    #[arg(long, requires = "native_cli")]
    protect: Vec<PathBuf>,
    #[arg(long, requires = "native_cli")]
    call_root: Option<PathBuf>,
    #[arg(long, default_value_t = 1800.0)]
    per_call_timeout_s: f64,
    /// Exact served model; endpoint mode accepts at most one.
    #[arg(long, conflicts_with = "scripted_dry_run")]
    served_model: Vec<String>,
    /// Directory a `v6 probe execute` of this exact transport wrote.
    #[arg(long, conflicts_with = "scripted_dry_run")]
    probe_dir: Option<PathBuf>,
    /// Operator registry directory: one registration per seal, model, effort and transport.
    #[arg(long)]
    registry: PathBuf,
    /// Fresh owner-only run directory outside the checkout.
    #[arg(long)]
    out: PathBuf,
    /// Register a scripted dry run of the tier runner instead; never rankable.
    #[arg(long, hide = true, conflicts_with = "native_cli")]
    scripted_dry_run: bool,
    /// ORDINAL=rejection|timeout: inject a fault into that slot's first request.
    #[arg(long, hide = true, requires = "scripted_dry_run")]
    script_fault: Vec<String>,
}

#[derive(Debug, Args)]
pub struct RunTierArgs {
    #[arg(long)]
    run: PathBuf,
    #[command(flatten)]
    pins: SealPins,
    #[command(flatten)]
    publication: RankedPublication,
    /// Independently pinned 32-byte public key of the run admission.
    #[arg(long)]
    run_public_key_file: PathBuf,
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=4))]
    jobs: u8,
    /// Continue a started tier run at its documented checkpoints.
    #[arg(long)]
    resume: bool,
    /// Stop this invocation after starting at most N new or incomplete company jobs.
    /// Already-scored companies are kept and do not consume the limit.
    #[arg(long, value_parser = parse_positive_company_limit)]
    max_companies: Option<usize>,
}

fn parse_positive_company_limit(value: &str) -> Result<usize, String> {
    let limit = value
        .parse::<usize>()
        .map_err(|_| "--max-companies must be a positive integer".to_owned())?;
    if limit == 0 {
        Err("--max-companies must be a positive integer".into())
    } else {
        Ok(limit)
    }
}

/// How the run reaches its model, as registered and bundled. It names no host path: those are
/// in the owner-only [`HostLaunch`] beside the registration, bound here by digest.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Launch {
    class: String,
    model: String,
    effort: String,
    native_cli: Option<String>,
    native_cli_sha256: Option<String>,
    native_cli_team_id: Option<String>,
    per_call_timeout_s: f64,
    served_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    endpoint_max_output_tokens: Option<u64>,
    script_faults: BTreeMap<usize, String>,
    host_launch_sha256: String,
}

/// The host paths a run reopens its boundary with. Never bundled.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostLaunch {
    native_cli_binary: Option<PathBuf>,
    protect: Vec<PathBuf>,
    call_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    openai_endpoint_url_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    openai_endpoint_key_env: Option<String>,
}

/// A tier start no earlier than its anchor. A missing or non-integer time on either side is
/// refused, never compared as absent.
fn started_after_anchor(row: &Value, anchor: &Value) -> bool {
    matches!(
        (row["at_unix_millis"].as_u64(), anchor["anchored_unix_millis"].as_u64()),
        (Some(at), Some(anchored)) if at >= anchored
    )
}

/// The registered launch and its host paths, which must reproduce the registered digest.
fn read_launch(run: &Path) -> Result<(Launch, HostLaunch)> {
    let launch: Launch = read_json(&run.join("registration/launch.json"))?;
    let bytes = fs::read(run.join(HOST_LAUNCH)).context("host launch record unavailable")?;
    ensure!(
        protocol::digest(&bytes) == launch.host_launch_sha256,
        "host launch record differs from the registration"
    );
    Ok((launch, serde_json::from_slice(&bytes)?))
}

enum Source {
    Boundary(Arc<CpaDevAdapter>),
    Endpoint(Arc<CpaDevAdapter>),
    /// A scripted class: the faults to inject and the fingerprint its slots record.
    DryRun(BTreeMap<usize, DryRunFault>, Value),
}

/// The live classes standings may give an official rank (and, in this crate's own test build,
/// the unit-test fixture class, which no release build can admit, open or rank).
pub(super) fn rankable_class(class: &str) -> bool {
    preflight::live_ranked_transport(class)
        || (cfg!(test) && class == preflight::TEST_FIXTURE_CLASS)
}

impl Launch {
    fn approved_transport(&self) -> Result<String> {
        match self.class.as_str() {
            OPENAI_ENDPOINT_CLASS => Ok(OPENAI_ENDPOINT_CLASS.into()),
            PROCESS_BOUNDARY_CLASS => match self.native_cli.as_deref() {
                Some(cli @ ("claude" | "codex" | "agy" | "cursor" | "copilot")) => {
                    Ok(format!("{cli}_cli"))
                }
                _ => bail!("unknown native CLI transport"),
            },
            _ => bail!("runtime certificates apply only to live ranked transports"),
        }
    }

    /// The fingerprint of a scripted class, or `None` for a live transport.
    fn scripted_fingerprint(&self) -> Result<Option<Value>> {
        if self.class == DRY_RUN_CLASS {
            return Ok(Some(DryRun::fingerprint()));
        }
        #[cfg(test)]
        if self.class == preflight::TEST_FIXTURE_CLASS {
            return Ok(Some(DryRun::fixture_fingerprint(&self.model, &self.effort)));
        }
        ensure!(
            preflight::live_ranked_transport(&self.class),
            "unknown ranked transport class"
        );
        Ok(None)
    }

    async fn open(&self, host: &HostLaunch) -> Result<Source> {
        if let Some(fingerprint) = self.scripted_fingerprint()? {
            let faults = self
                .script_faults
                .iter()
                .map(|(ordinal, fault)| {
                    Ok((
                        *ordinal,
                        match fault.as_str() {
                            "rejection" => DryRunFault::Rejection,
                            "timeout" => DryRunFault::Timeout,
                            _ => bail!("unknown dry-run fault"),
                        },
                    ))
                })
                .collect::<Result<_>>()?;
            return Ok(Source::DryRun(faults, fingerprint));
        }
        ensure!(
            self.script_faults.is_empty(),
            "a live ranked run takes no scripted fault"
        );
        let config = protocol::DevModelConfig {
            model: self.model.clone(),
            effort: self.effort.clone(),
            max_output_tokens: None,
        };
        if self.class == OPENAI_ENDPOINT_CLASS {
            ensure!(
                self.per_call_timeout_s.is_finite()
                    && self.per_call_timeout_s.fract() == 0.0
                    && (1.0..=f64::from(u32::MAX)).contains(&self.per_call_timeout_s),
                "an endpoint timeout must be a positive integer number of seconds"
            );
            let endpoint = super::probe_endpoint::EndpointArgs {
                openai_endpoint_url_env: host.openai_endpoint_url_env.clone(),
                openai_endpoint_key_env: host.openai_endpoint_key_env.clone(),
                endpoint_served_model: self.served_models.first().cloned(),
                endpoint_timeout_s: None,
                observe_official_xai: false,
                synthetic_api_key_env: None,
            };
            let allowance = self
                .endpoint_max_output_tokens
                .context("ranked endpoint requires --endpoint-max-output-tokens")?;
            return Ok(Source::Endpoint(Arc::new(endpoint.adapter(
                &self.model,
                &self.effort,
                Some(allowance),
                self.per_call_timeout_s as u64,
                None,
            )?)));
        }
        let kind = match self.native_cli.as_deref() {
            Some("claude") => "claude_cli",
            Some("codex") => "codex_cli",
            Some("agy") => "agy_cli",
            Some("cursor") => "cursor_cli",
            Some("copilot") => "copilot_cli",
            _ => bail!("a ranked run requires --native-cli claude, codex, agy, cursor or copilot"),
        };
        let binary = host
            .native_cli_binary
            .as_deref()
            .filter(|binary| binary.is_absolute())
            .context("a ranked run requires the absolute --native-cli-binary")?;
        let pins = CliPins {
            identity: ProcessIdentity::pin(kind, binary)?,
            per_call_timeout_s: self.per_call_timeout_s,
            expected_served_models: self.served_models.clone(),
        };
        Ok(Source::Boundary(Arc::new(
            CpaDevAdapter::from_ranked_process_boundary(
                config,
                &pins,
                &host.protect,
                host.call_root
                    .as_deref()
                    .context("a ranked run requires --call-root")?,
            )
            .await?,
        )))
    }
}

impl Source {
    fn fingerprint(&self) -> Value {
        match self {
            Source::Boundary(adapter) | Source::Endpoint(adapter) => adapter.fingerprint(),
            Source::DryRun(_, fingerprint) => fingerprint.clone(),
        }
    }
    fn mode(&self) -> &'static str {
        match self {
            Source::Boundary(_) | Source::Endpoint(_) => "live_ranked",
            Source::DryRun(..) => DRY_RUN_CLASS,
        }
    }
    fn input(&self, ordinal: usize, company: &companies::DevCompany) -> Result<Input> {
        Ok(match self {
            Source::Boundary(adapter) | Source::Endpoint(adapter) => {
                Input::Model(Arc::clone(adapter))
            }
            Source::DryRun(faults, fingerprint) => Input::DryRun(DryRun::new(
                company,
                faults.get(&ordinal).copied(),
                fingerprint.clone(),
            )?),
        })
    }
    /// The run's records and the pack must sit where the sandboxed CLI cannot read them.
    fn ensure_protects(&self, run: &Path, pack: &Path) -> Result<()> {
        if let Source::Boundary(adapter) = self {
            adapter.ensure_boundary_protects(run, "ranked run directory")?;
            adapter.ensure_boundary_protects(pack, "sealed pack")?;
            adapter.ensure_boundary_protects(
                pack.parent().context("sealed pack has no directory")?,
                "sealed pack directory",
            )?;
        }
        Ok(())
    }
}

pub(super) fn load_seal(root: &Path, pins: &SealPins) -> Result<(SignedSeal, VerifiedSeal)> {
    let signed: SignedSeal = read_json(&resolve(root, &pins.seal))?;
    let key = read_public_pin(&resolve(root, &pins.seal_public_key_file))?;
    let expected: SealExpectations = read_json(&resolve(root, &pins.expectations))?;
    let verified = att::verify_seal(&signed, &key, &expected).map_err(|e| anyhow!(e))?;
    let path = pins
        .seal_coverage
        .as_ref()
        .context("current ranked admission requires signed strict seal coverage")?;
    let bytes = fs::read(resolve(root, path)).context("seal coverage unavailable")?;
    let coverage: Value = serde_json::from_slice(&bytes).context("invalid seal coverage")?;
    ensure!(
        protocol::digest(&bytes) == signed.payload.coverage_sha256,
        "seal coverage differs from signed coverage digest"
    );
    // A schema-v5 or schema-v6 sealing record, or a rehearsal-mode record the operator signed
    // without publication evidence (all-zero receipt digest), bound to its replay-validated pack.
    let sealing = coverage["sealing"] == true;
    let public_only = coverage["precommit_schema"] == PRECOMMIT_SCHEMA_V6;
    let coverage_schema = if public_only {
        super::seal::SEAL_COVERAGE_SCHEMA_V3
    } else {
        super::seal::SEAL_COVERAGE_SCHEMA
    };
    ensure!(
        coverage["schema"] == coverage_schema
            && (!public_only
                || (coverage["clean_room"] == "public_dev_only"
                    && coverage.get("clean_room_attestation_sha256") == Some(&Value::Null)
                    && coverage["dev_clean_room_comparison_sha256"]
                        .as_str()
                        .is_some_and(lowercase_sha256)))
            && coverage["precommit_sha256"] == signed.payload.precommit_sha256
            && coverage["pack_sha256"] == signed.payload.materialization_sha256
            && coverage["tier"] == signed.payload.tier
            && if sealing {
                matches!(
                    coverage["precommit_schema"].as_str(),
                    Some(PRECOMMIT_SCHEMA_V5 | PRECOMMIT_SCHEMA_V6)
                ) && coverage["unmet"].as_array().is_some_and(Vec::is_empty)
            } else {
                coverage["sealing"] == false
                    && coverage["precommit_schema"] == ib_v6::gates::operator::PRECOMMIT_SCHEMA
                    && signed.payload.precommit_receipt_sha256 == "0".repeat(64)
            },
        "current ranked admission requires coverage bound to a current signed seal"
    );
    coverage_build_binding(&coverage)?;
    coverage_public_audit(&coverage)?;
    coverage_calibration(&coverage)?;
    let certified_private = coverage_private_evidence(&coverage)?.is_some();
    if sealing {
        admitted_direct_obligations(&coverage, certified_private)?;
    }
    Ok((signed, verified))
}

/// Amendment 2026-12-10: the owner-certified release calibration a signed coverage record
/// discloses, if any. It exists only on a schema-v6 sealing record.
fn coverage_calibration(coverage: &Value) -> Result<Option<Value>> {
    let Some(disclosed) = coverage.get("calibration") else {
        return Ok(None);
    };
    let certification: CalibrationCertification = serde_json::from_value(disclosed.clone())
        .context("signed coverage calibration disclosure is not valid")?;
    ensure!(
        coverage["sealing"] == true
            && coverage["precommit_schema"] == PRECOMMIT_SCHEMA_V6
            && certification.status == CALIBRATION_OWNER_CERTIFIED
            && certification.validate().is_ok(),
        "signed coverage calibration disclosure is not an owner certification on a sealing record"
    );
    Ok(Some(disclosed.clone()))
}

/// Amendment 2026-12-10: the owner-certified private-tier pre-draw evidence a signed coverage
/// record discloses, if any. It names the seal's own audit corpus and production manifest and
/// stands beside an owner-certified public audit.
fn coverage_private_evidence(coverage: &Value) -> Result<Option<Value>> {
    let Some(disclosed) = coverage.get("private_evidence") else {
        return Ok(None);
    };
    let certification: PrivateEvidenceCertification = serde_json::from_value(disclosed.clone())
        .context("signed coverage private evidence disclosure is not valid")?;
    let tier = match coverage["tier"].as_str() {
        Some("v6_lite") => &certification.v6_lite,
        Some("v6_deep") => &certification.v6_deep,
        _ => bail!("signed coverage private evidence disclosure names no ranked tier"),
    };
    ensure!(
        coverage["sealing"] == true
            && coverage["precommit_schema"] == PRECOMMIT_SCHEMA_V6
            && coverage.get("public_audit").is_some()
            && certification.status == PRIVATE_EVIDENCE_OWNER_CERTIFIED
            && certification.validate().is_ok()
            && coverage["audit_pack_sha256"] == tier.audit_pack_sha256.as_str()
            && coverage["productions_sha256"] == tier.productions_sha256.as_str()
            && coverage["audit_production_index_sha256"]
                == tier.audit_production_index_sha256.as_str(),
        "signed coverage private evidence disclosure is not an owner certification of its corpora"
    );
    Ok(Some(disclosed.clone()))
}

/// Amendment 2026-12-10: the owner-certified public Dev audit a signed coverage record discloses,
/// if any. It exists only on a schema-v6 sealing record and names that record's Dev comparison.
fn coverage_public_audit(coverage: &Value) -> Result<Option<Value>> {
    let Some(disclosed) = coverage.get("public_audit") else {
        return Ok(None);
    };
    let certification: PublicAuditCertification = serde_json::from_value(disclosed.clone())
        .context("signed coverage public audit disclosure is not valid")?;
    ensure!(
        coverage["sealing"] == true
            && coverage["precommit_schema"] == PRECOMMIT_SCHEMA_V6
            && certification.status == PUBLIC_AUDIT_OWNER_CERTIFIED
            && !certification.comparison_passed
            && coverage["dev_clean_room_comparison_sha256"]
                == certification.comparison_sha256.as_str()
            && coverage["audit_session_registry_head"] == certification.registry_head.as_str(),
        "signed coverage public audit disclosure is not an owner certification of its Dev comparison"
    );
    Ok(Some(disclosed.clone()))
}

pub(super) fn verify_live_publication(
    root: &Path,
    pins: &SealPins,
    proof: &RankedPublication,
) -> Result<()> {
    let coverage_path = pins
        .seal_coverage
        .as_ref()
        .context("live ranked execution requires seal coverage")?;
    let coverage: Value = read_json(&resolve(root, coverage_path))?;
    ensure!(
        coverage["sealing"] == true
            && matches!(
                coverage["precommit_schema"].as_str(),
                Some(PRECOMMIT_SCHEMA_V5 | PRECOMMIT_SCHEMA_V6)
            ),
        "live ranked execution requires a sealing schema-v5 or schema-v6 precommit"
    );
    let precommit = resolve(
        root,
        proof
            .precommit
            .as_ref()
            .context("live ranked execution requires --precommit")?,
    );
    let beacon = resolve(
        root,
        proof
            .beacon_record
            .as_ref()
            .context("live ranked execution requires --beacon-record")?,
    );
    let key = read_public_pin(&resolve(root, &pins.seal_public_key_file))?;
    let expected: SealExpectations = read_json(&resolve(root, &pins.expectations))?;
    let seal_path = resolve(root, &pins.seal);
    let coverage_path = resolve(root, coverage_path);
    let witness = proof.publication.witness(root);
    let report = super::seal::verify_public(
        root,
        &super::seal::PublicSeal {
            seal: &seal_path,
            public_key: &key,
            tier: &expected.tier,
            payload_sha256: &expected.payload_sha256,
            precommit: &precommit,
            precommit_sha256: &expected.precommit_sha256,
            beacon_record: &beacon,
            coverage: &coverage_path,
            publication: &proof.publication,
        },
        witness.as_ref().map(|w| w as &dyn super::seal::TimeWitness),
    )?;
    ensure!(
        report["sealing"] == true,
        "live ranked execution requires a published sealing record"
    );
    super::seal::verify_ranked_release_review(
        root,
        &precommit,
        &expected.precommit_sha256,
        proof
            .release_review
            .as_deref()
            .context("live ranked execution requires --release-review")?,
    )?;
    super::seal::verify_ranked_clean_rooms(
        root,
        &precommit,
        &expected.precommit_sha256,
        proof
            .dev_clean_room_comparison
            .as_deref()
            .context("live ranked execution requires --dev-clean-room-comparison")?,
        proof.lite_clean_room_comparison.as_deref(),
        proof.deep_clean_room_comparison.as_deref(),
    )?;
    Ok(())
}

/// Operator ruling 2026-12-05: the signed coverage must bind the public Dev direct gate,
/// a complete broad obligation panel for the drawn tier, and that tier's current direct
/// counts as a disclosure. Incomplete direct counts are admitted only as disclosed.
/// Under an owner private evidence certification (amendment 2026-12-10) the precommit carries
/// the Dev projection alone and no private-tier projection.
fn admitted_direct_obligations(coverage: &Value, certified_private: bool) -> Result<()> {
    let direct = &coverage["independent_targeting"];
    let disclosed = &coverage["direct_obligations"];
    let precommitted = &disclosed["precommit"];
    let panel = &coverage["obligation_panel"];
    let projected: &[&str] = if certified_private {
        &["dev"]
    } else {
        &["dev", "v6_lite", "v6_deep"]
    };
    ensure!(
        projected
            .iter()
            .all(|tier| precommitted[*tier]["target_contract_sha256"]
                == direct["target_contract_sha256"]
                && precommitted[*tier]["target_contract_sha256"].is_string())
            && (!certified_private
                || (precommitted["v6_lite"].is_null() && precommitted["v6_deep"].is_null()))
            && disclosed["dev"]["scope"] == "hard_gate"
            && disclosed["dev"]["status"] == "passed"
            && disclosed["dev"]["target_contract_sha256"] == direct["target_contract_sha256"],
        "signed coverage direct proof differs from its precommit projection"
    );
    ensure!(
        direct["schema"] == super::coverage::INDEPENDENT_TARGETING_SCHEMA
            && direct["scope"] == DIRECT_DISCLOSURE_SCOPE
            && direct["evidence_current"] == true
            && direct["target_contract_sha256"]
                == ib_v6::coverage::mutants::targeting::contract_sha256()
            && direct["operator_table_sha256"] == ib_v6::coverage::mutants::table_sha256()
            && direct["expected"].as_u64().is_some_and(|n| n > 0)
            && direct["missing"].as_array().map(|rows| rows.len() as u64)
                == direct["missing_count"].as_u64()
            && direct["covered"]
                .as_u64()
                .zip(direct["missing_count"].as_u64())
                .map(|(covered, missing)| covered + missing)
                == direct["expected"].as_u64()
            && disclosed["scope"] == DIRECT_DISCLOSURE_SCOPE
            && disclosed["expected"] == direct["expected"]
            && disclosed["covered"] == direct["covered"]
            && disclosed["missing"] == direct["missing_count"],
        "current ranked admission requires a current source-pinned direct disclosure"
    );
    ensure!(
        panel["complete"] == true
            && panel["expected"] == direct["expected"]
            && panel["covered"] == panel["expected"],
        "current ranked admission requires a complete broad obligation panel"
    );
    Ok(())
}

fn lowercase_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn coverage_build_binding(coverage: &Value) -> Result<(&str, &str)> {
    let digest = |field: &str| -> Result<&str> {
        let value = coverage[field]
            .as_str()
            .with_context(|| format!("signed coverage {field} missing"))?;
        ensure!(
            lowercase_sha256(value),
            "signed coverage {field} is not a SHA-256 digest"
        );
        Ok(value)
    };
    Ok((digest("driver_sha256")?, digest("source_manifest_sha256")?))
}

/// Read a build identity only from the exact coverage bytes the verified seal signed.
/// Offline readers compare recorded identities to this proof, not to their own binary.
pub(super) struct SealBuild {
    pub(super) driver_sha256: String,
    source_manifest_sha256: String,
    pub(super) sealing: bool,
    /// The signed owner-certified public audit disclosure, shown on every entry of the seal.
    pub(super) public_audit: Option<Value>,
    /// The signed owner-certified calibration and private evidence disclosures, likewise.
    pub(super) calibration: Option<Value>,
    pub(super) private_evidence: Option<Value>,
}

pub(super) fn seal_build(root: &Path, pins: &SealPins, signed: &SignedSeal) -> Result<SealBuild> {
    let path = pins
        .seal_coverage
        .as_ref()
        .context("signed seal coverage missing")?;
    let bytes = fs::read(resolve(root, path))?;
    ensure!(
        protocol::digest(&bytes) == signed.payload.coverage_sha256,
        "seal coverage differs from signed coverage digest"
    );
    let coverage: Value = serde_json::from_slice(&bytes)?;
    let (driver, source_manifest) = coverage_build_binding(&coverage)?;
    Ok(SealBuild {
        driver_sha256: driver.to_owned(),
        source_manifest_sha256: source_manifest.to_owned(),
        sealing: coverage["sealing"] == true,
        public_audit: coverage_public_audit(&coverage)?,
        calibration: coverage_calibration(&coverage)?,
        private_evidence: coverage_private_evidence(&coverage)?,
    })
}

fn verify_runtime(
    seal: &VerifiedSeal,
    baseline: &SealBuild,
    runtime: &str,
    launch: &Launch,
    certificate: Option<&SignedRankedRuntime>,
) -> Result<()> {
    if runtime == baseline.driver_sha256 && certificate.is_none() {
        return Ok(());
    }
    let certificate =
        certificate.context("alternate ranked runtime requires a seal-authority certificate")?;
    verify_ranked_runtime(
        certificate,
        seal,
        &baseline.driver_sha256,
        &baseline.source_manifest_sha256,
        runtime,
        &launch.approved_transport()?,
    )
    .map(|_| ())
    .map_err(|error| anyhow!(error))
}

/// The sealed pack's companies, in their sealed order, after its bytes reproduce the seal.
pub(super) fn sealed_companies(
    root: &Path,
    pins: &SealPins,
    seal: &VerifiedSeal,
) -> Result<(Vec<companies::DevCompany>, Value)> {
    let bytes = fs::read(resolve(root, &pins.operator_pack))
        .map_err(|_| anyhow!("sealed pack unavailable"))?;
    let pack: Pack = serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid sealed pack"))?;
    let structural = pack.tier == seal.tier() && audit_pack::ranked_structural(&pack);
    let evidence = preflight::check_sealed_pack(seal, &bytes, pack.companies.len(), structural)
        .map_err(|e| anyhow!(e))?;
    Ok((pack.companies, evidence))
}

fn company_sha256(company: &companies::DevCompany) -> Result<String> {
    Ok(protocol::digest(serde_json::to_vec(company)?))
}

fn slot_dir(run: &Path, ordinal: usize) -> PathBuf {
    run.join("slots").join(format!("{ordinal:03}"))
}

fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|_| anyhow!("fresh private directory required"))
}

fn append_private(path: &Path, row: &Value) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let mut line = serde_json::to_vec(row)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_all()?;
    Ok(())
}

fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Failure detail is operator-only: it may name a company or a host path.
fn note(run: &Path, stage: &str, detail: &str) {
    let _ = append_private(
        &run.join(LOG),
        &json!({"at_unix_millis":unix_millis(),"stage":stage,"detail":detail}),
    );
}

fn nonce() -> Result<String> {
    let mut random = [0u8; 32];
    use std::io::Read;
    fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(hex::encode(random))
}

pub async fn execute(root: &Path, exe: &Path, args: RankedArgs) -> Result<(Value, u8)> {
    match args.command {
        RankedCommand::Admit(args) => admit(root, exe, *args).await,
        RankedCommand::Anchor {
            run,
            local_only,
            external_receipt,
        } => anchor(
            &resolve(root, &run),
            local_only,
            external_receipt.map(|path| resolve(root, &path)),
        ),
        RankedCommand::Run(args) => run_tier(root, exe, *args).await,
        RankedCommand::Status { run } => status(&resolve(root, &run)),
        RankedCommand::Bundle { run } => bundle(&resolve(root, &run)),
        RankedCommand::Fixture { tier, out } => {
            let pack = audit_pack::fixture::authored_synthetic_pack(tier == "v6_deep");
            let bytes = serde_json::to_vec(&pack)?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(resolve(root, &out))?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok((
                json!({"tier":tier,"pack_sha256":att::sealed_pack_digest(&bytes),
                    "companies":pack["companies"].as_array().map_or(0, Vec::len),
                    "scope":"public synthetic runner fixture; not a ranked pack"}),
                0,
            ))
        }
    }
}

async fn admit(root: &Path, exe: &Path, args: AdmitArgs) -> Result<(Value, u8)> {
    let class = if args.scripted_dry_run {
        DRY_RUN_CLASS
    } else if args.openai_endpoint_url_env.is_some() {
        OPENAI_ENDPOINT_CLASS
    } else {
        PROCESS_BOUNDARY_CLASS
    };
    admit_as(root, exe, args, class).await
}

/// How the dependency receipt is scoped: the targets run on the operator's loopback, and what
/// keeps the vendor process away from them is the boundary's sandbox, not the backend.
const HOST_SCOPE: &str = "operator host dependencies (JDBC driver witness, LDAP tools); targets run on loopback and are isolated from the vendor process by the process-boundary sandbox, not by the backend";

fn host_scope(class: &str) -> &'static str {
    if class == OPENAI_ENDPOINT_CLASS {
        "operator host dependencies (JDBC driver witness, LDAP tools); the endpoint receives messages without tool access"
    } else {
        HOST_SCOPE
    }
}

fn endpoint_identity(launch: &Launch, fingerprint: &Value) -> Result<Value> {
    let route = fingerprint["route_sha256"]
        .as_str()
        .filter(|s| lowercase_sha256(s))
        .context("endpoint fingerprint lacks a route commitment")?;
    let timeout = fingerprint["per_call_timeout_s"].as_u64();
    ensure!(
        launch.served_models.len() <= 1,
        "endpoint requires at most one exact served model"
    );
    let served = launch.served_models.first().unwrap_or(&launch.model);
    ensure!(
        fingerprint["provider"] == OPENAI_ENDPOINT_CLASS
            && fingerprint["transport_class"] == OPENAI_ENDPOINT_CLASS
            && fingerprint["transport_mode"] == "chat_nonstreaming"
            && fingerprint["model"] == launch.model
            && fingerprint["effort"] == launch.effort
            && launch.endpoint_max_output_tokens.is_some_and(|tokens| {
                tokens > 0 && fingerprint["requested_output_tokens"] == tokens
            })
            && fingerprint["expected_served_models"] == json!([served])
            && fingerprint["max_adapter_retries"] == 0
            && fingerprint["provider_response_body_receipt"] == true
            && timeout.is_some_and(|seconds| seconds as f64 == launch.per_call_timeout_s),
        "endpoint fingerprint differs from the ranked launch"
    );
    Ok(
        json!({"route_sha256":route,"served_models":fingerprint["expected_served_models"],
        "per_call_timeout_s":timeout,"transport_mode":fingerprint["transport_mode"]}),
    )
}

fn check_endpoint_probe_pin(
    pin: &Value,
    fingerprint: &Value,
    binary_sha256: &str,
    spec_sha256: &str,
) -> Result<()> {
    ensure!(
        pin["schema"] == super::probe_endpoint::PIN_SCHEMA
            && pin["binary_sha256"] == binary_sha256
            && pin["spec_sha256"] == spec_sha256
            && pin["base_adapter_sha256"] == protocol::digest(fingerprint.to_string())
            && [
                "probe_plan_sha256",
                "probe_receipt_sha256",
                "dispatch_reservation_sha256"
            ]
            .into_iter()
            .all(|field| pin[field].as_str().is_some_and(lowercase_sha256)),
        "probe pin is not for this exact endpoint transport"
    );
    Ok(())
}

/// `codesign --verify --strict` passes and the signature names exactly the registered team.
fn check_signature(binary: &Path, team_id: Option<&str>) -> Result<Value> {
    let team = team_id.context("a ranked admission requires --native-cli-team-id")?;
    ensure!(
        !team.is_empty() && team.len() <= 32 && team.bytes().all(|b| b.is_ascii_alphanumeric()),
        "invalid team identifier"
    );
    ensure!(
        cfg!(target_os = "macos"),
        "executable signatures are checked only on macOS"
    );
    let codesign = Path::new("/usr/bin/codesign");
    let verified = std::process::Command::new(codesign)
        .args(["--verify", "--strict"])
        .arg(binary)
        .output()?;
    ensure!(
        verified.status.success(),
        "codesign --verify --strict refused the executable"
    );
    let described = std::process::Command::new(codesign)
        .args(["-d", "--verbose=2"])
        .arg(binary)
        .output()?;
    let text = String::from_utf8_lossy(&described.stderr);
    let found = text
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .context("the executable's signature names no team")?;
    ensure!(
        found.trim() == team,
        "the executable is signed by another team"
    );
    Ok(json!({"codesign_verify_strict":true,"team_identifier":team,
        "team_identifier_source":"operator_registered"}))
}

/// Admit a run of `class`. Every mechanical condition is checked in order, and the evidence of
/// each one that passed is kept in the receipt, where standings recompute it offline.
async fn admit_as(
    root: &Path,
    exe: &Path,
    args: AdmitArgs,
    class: &'static str,
) -> Result<(Value, u8)> {
    let out = resolve(root, &args.out);
    // Fresh, owner-only and outside the checkout, before anything else is read or written.
    audit_pack::fresh_private(root, &out)?;
    let registration = out.join("registration");
    private_dir(&registration)?;
    let mut script_faults = BTreeMap::new();
    for fault in &args.script_fault {
        let (ordinal, kind) = fault
            .split_once('=')
            .context("--script-fault takes ORDINAL=rejection|timeout")?;
        script_faults.insert(ordinal.parse::<usize>()?, kind.to_owned());
    }
    let host = HostLaunch {
        native_cli_binary: args.native_cli_binary.clone(),
        protect: args
            .protect
            .iter()
            .map(|path| resolve(root, path))
            .collect(),
        call_root: args.call_root.as_ref().map(|path| resolve(root, path)),
        openai_endpoint_url_env: args.openai_endpoint_url_env.clone(),
        openai_endpoint_key_env: args.openai_endpoint_key_env.clone(),
    };
    let host_bytes = serde_json::to_vec(&host)?;
    let launch = Launch {
        class: class.into(),
        model: args.model.clone(),
        effort: args.effort.clone(),
        native_cli: args.native_cli.clone(),
        native_cli_sha256: args.native_cli_sha256.clone(),
        native_cli_team_id: args.native_cli_team_id.clone(),
        per_call_timeout_s: args.per_call_timeout_s,
        served_models: args.served_model.clone(),
        endpoint_max_output_tokens: args.endpoint_max_output_tokens,
        script_faults,
        host_launch_sha256: protocol::digest(&host_bytes),
    };
    let mut evidence = BTreeMap::<&str, Result<Value, String>>::new();
    let failure = |id: &'static str, error: anyhow::Error| -> Result<Value, String> {
        note(&out, id, &format!("{error:#}"));
        Err(id.to_owned())
    };
    let binary_sha256 = protocol::digest(fs::read(exe)?);
    let certificate = args
        .runtime_certificate
        .as_ref()
        .map(|path| read_json::<SignedRankedRuntime>(&resolve(root, path)))
        .transpose();
    let mut public_audit = None;
    let mut calibration = None;
    let mut private_evidence = None;
    let seal = match load_seal(root, &args.pins).and_then(|(signed, verified)| {
        if matches!(class, PROCESS_BOUNDARY_CLASS | OPENAI_ENDPOINT_CLASS) {
            verify_live_publication(root, &args.pins, &args.publication)?;
        }
        let certificate = certificate
            .as_ref()
            .map_err(|_| anyhow!("cannot read ranked runtime certificate"))?;
        let build = seal_build(root, &args.pins, &signed)?;
        verify_runtime(
            &verified,
            &build,
            &binary_sha256,
            &launch,
            certificate.as_ref(),
        )?;
        public_audit = build.public_audit;
        calibration = build.calibration;
        private_evidence = build.private_evidence;
        Ok((signed, verified))
    }) {
        Ok((signed, verified)) => {
            evidence.insert(
                "seal_verified",
                Ok(
                    json!({"seal_payload_sha256":verified.payload_sha256(),"tier":verified.tier(),
                    "scoring_revision":verified.scoring_revision()}),
                ),
            );
            evidence.insert(
                "spec_matches_seal",
                preflight::check_spec(&signed.payload.spec_sha256, COMPILED_SPEC)
                    .map_err(|e| anyhow!(e))
                    .or_else(|e| failure("spec_matches_seal", e)),
            );
            Some((signed, verified))
        }
        Err(error) => {
            evidence.insert("seal_verified", failure("seal_verified", error));
            None
        }
    };
    let mut pack = None;
    if let Some((_, verified)) = &seal {
        match sealed_companies(root, &args.pins, verified) {
            Ok((companies, proof)) => {
                evidence.insert("sealed_pack", Ok(proof));
                pack = Some(companies);
            }
            Err(error) => {
                evidence.insert("sealed_pack", failure("sealed_pack", error));
            }
        }
    }
    let digests = preflight::run_digests(&binary_sha256, &args.model, &args.effort);
    evidence.insert("run_digests", Ok(digests.clone()));
    let source = launch.open(&host).await;
    let fingerprint = match &source {
        Ok(source) => Some(source.fingerprint()),
        Err(error) => {
            note(&out, "transport_identity", &format!("{error:#}"));
            None
        }
    };
    let mut pin = None;
    if class == PROCESS_BOUNDARY_CLASS {
        let opened = || {
            fingerprint
                .as_ref()
                .context("process boundary did not open")
        };
        let identity = opened().and_then(|fingerprint| {
            preflight::check_cli_identity(
                fingerprint,
                args.native_cli_sha256.as_deref().unwrap_or_default(),
                &args.model,
                &args.effort,
            )
            .map_err(|e| anyhow!(e))
        });
        evidence.insert(
            "native_cli_identity",
            identity.or_else(|e| failure("native_cli_identity", e)),
        );
        let signature = host
            .native_cli_binary
            .as_deref()
            .context("a ranked admission requires --native-cli-binary")
            .and_then(|binary| check_signature(binary, args.native_cli_team_id.as_deref()));
        evidence.insert(
            "executable_signature",
            signature.or_else(|e| failure("executable_signature", e)),
        );
        let sandbox = match (&source, &fingerprint) {
            (Ok(source), Some(fingerprint)) => source
                .ensure_protects(&out, &resolve(root, &args.pins.operator_pack))
                .map(|()| {
                    json!({"selftest":"passed_at_open","sandbox_profile_sha256":fingerprint["sandbox_profile_sha256"],
                        "boundary_sha256":fingerprint["boundary_sha256"],"run_and_pack_protected":true})
                }),
            _ => Err(anyhow!("process boundary did not open")),
        };
        evidence.insert(
            "sandbox_selftest",
            sandbox.or_else(|e| failure("sandbox_selftest", e)),
        );
        let scrub = opened().and_then(|fingerprint| {
            preflight::check_environment_scrub(
                fingerprint,
                &ib_providers::env::unicode_env_snapshot(),
            )
            .map_err(|e| anyhow!(e))
        });
        evidence.insert(
            "environment_scrub",
            scrub.or_else(|e| failure("environment_scrub", e)),
        );
        let probed = (|| -> Result<Value> {
            let fingerprint = opened()?;
            let (signed, _) = seal.as_ref().context("seal unverified")?;
            let candidate = super::probe_native::candidate(root, exe)?;
            let probe_dir = resolve(
                root,
                args.probe_dir
                    .as_deref()
                    .context("a ranked admission requires --probe-dir")?,
            );
            let pinned =
                process_probe::verify_native_cli_probe(&candidate, &probe_dir, fingerprint)?;
            // The probe must have run this binary under the sealed specification.
            preflight::check_probe_pin(
                &pinned,
                fingerprint,
                &binary_sha256,
                &signed.payload.spec_sha256,
            )
            .map_err(|e| anyhow!(e))
        })();
        pin = probed.as_ref().ok().cloned();
        evidence.insert("probe_pin", probed.or_else(|e| failure("probe_pin", e)));
    } else if class == OPENAI_ENDPOINT_CLASS {
        let opened = || {
            fingerprint
                .as_ref()
                .context("endpoint adapter did not open")
        };
        evidence.insert(
            "endpoint_identity",
            opened()
                .and_then(|fingerprint| endpoint_identity(&launch, fingerprint))
                .or_else(|e| failure("endpoint_identity", e)),
        );
        let probed = (|| -> Result<Value> {
            let probe_dir = args
                .probe_dir
                .as_deref()
                .context("a ranked endpoint requires --probe-dir")?;
            let (signed, _) = seal.as_ref().context("seal unverified")?;
            let fingerprint = opened()?;
            let pinned = super::probe_endpoint::verify_endpoint_probe(
                exe,
                &resolve(root, probe_dir),
                fingerprint,
                false,
            )?;
            check_endpoint_probe_pin(
                &pinned,
                fingerprint,
                &binary_sha256,
                &signed.payload.spec_sha256,
            )?;
            Ok(pinned)
        })();
        pin = probed.as_ref().ok().cloned();
        evidence.insert("probe_pin", probed.or_else(|e| failure("probe_pin", e)));
    }
    if let Some(companies) = &pack {
        evidence.insert(
            "host_dependencies",
            preflight::check_host_for_companies(exe, companies)
                .map(|receipt| json!({"receipt":receipt,"scope":host_scope(class)}))
                .map_err(|e| anyhow!(e))
                .or_else(|e| failure("host_dependencies", e)),
        );
    }
    let slots = pack
        .as_ref()
        .context("sealed pack unavailable")
        .and_then(|companies| {
            let mut seen = std::collections::BTreeSet::new();
            let slots = companies
                .iter()
                .enumerate()
                .map(|(index, company)| {
                    let digest = company_sha256(company)?;
                    ensure!(seen.insert(digest.clone()), "a company appears twice");
                    Ok(json!({"ordinal":index + 1,"company_sha256":digest}))
                })
                .collect::<Result<Vec<_>>>()?;
            let tier = seal.as_ref().map(|(_, s)| s.tier()).unwrap_or_default();
            Ok(json!({"schema":SLOTS_SCHEMA,"tier":tier,"slots":slots}))
        });
    let slots_bytes = slots
        .as_ref()
        .ok()
        .map(serde_json::to_vec_pretty)
        .transpose()?;
    evidence.insert(
        "slots_cover_pack",
        slots_bytes
            .as_ref()
            .map(|bytes| json!({"slots_sha256":protocol::digest(bytes)}))
            .ok_or(())
            .or_else(|()| {
                failure(
                    "slots_cover_pack",
                    slots.err().unwrap_or_else(|| anyhow!("no slots")),
                )
            }),
    );
    evidence.insert("private_output", Ok(json!({"output":PRIVATE_OUTPUT})));
    let mut conditions = Vec::new();
    let run_nonce = nonce()?;
    let exempt = |id: &str| preflight::exempt(class, id);
    for &id in preflight::ranked_conditions(class) {
        if id == "single_registration" {
            // Consumed only when everything before it passed.
            let earlier_passed = conditions
                .iter()
                .all(|c: &Condition| c.status == "passed" || exempt(&c.id));
            let registered = match (&seal, &fingerprint) {
                (Some((_, verified)), Some(fingerprint)) if earlier_passed => register(
                    &resolve(root, &args.registry),
                    verified,
                    &launch,
                    fingerprint,
                )
                .or_else(|e| failure("single_registration", e)),
                _ => {
                    conditions.push(Condition::unchecked(id, "unchecked"));
                    continue;
                }
            };
            evidence.insert(id, registered);
        }
        if id == "run_nonce" {
            evidence.insert(id, Ok(json!({"run_nonce":run_nonce})));
        }
        conditions.push(match evidence.get(id) {
            _ if exempt(id) => Condition::unchecked(id, "not_applicable_dry_run"),
            Some(result) => Condition::of(id, result),
            None => Condition::unchecked(id, "unchecked"),
        });
    }
    let decision = preflight::ranked_process_decision(class, &conditions);
    let summary: Vec<Value> = conditions
        .iter()
        .map(|c| json!({"id":c.id,"status":c.status}))
        .collect();
    // Evidence of exempt conditions is never kept, so that a receipt holds evidence for
    // exactly the conditions whose digest it records.
    let evidence_record: BTreeMap<&str, Value> = evidence
        .iter()
        .filter(|(id, _)| !exempt(id))
        .filter_map(|(id, result)| Some((*id, result.as_ref().ok()?.clone())))
        .collect();
    let (Ok(()), Some((_, verified)), Some(fingerprint), Some(slots_bytes)) =
        (&decision, &seal, &fingerprint, &slots_bytes)
    else {
        audit_pack::private_write(
            &registration.join("admission-receipt.json"),
            &json!({"schema":RECEIPT_SCHEMA,"class":class,"admitted":false,"conditions":conditions,"evidence":evidence_record}),
        )?;
        return Ok((
            json!({"state":"refused","class":class,"conditions":summary,
                "detail":"see the owner-only operator log in the run directory"}),
            3,
        ));
    };
    let run_fingerprint_sha256 = run::run_fingerprint_sha256(fingerprint);
    let mut receipt = json!({"schema":RECEIPT_SCHEMA,"class":class,"admitted":true,"tier":verified.tier(),
        "scoring_revision":verified.scoring_revision(),"seal_payload_sha256":verified.payload_sha256(),
        "run_fingerprint_sha256":run_fingerprint_sha256,"run_nonce":run_nonce,
        "conditions":conditions,"evidence":evidence_record,"attested_only":ATTESTED_ONLY,
        "registry_scope":REGISTRY_SCOPE,
        "residuals":["The vendor CLI runs under the operator's account with that account's ambient network access, inside the sandbox profile and the probe's disabled-tools evidence.",
            "Usage, turn count and served model are the CLI's own unsigned report.",
            "The team identifier is the operator's registered value; codesign checks the signature against it, not against a compiled vendor list."],
        "check_host_ranked":"refused; admission is this receipt's decision"});
    if let Some(certificate) = certificate? {
        receipt["runtime_certificate"] = serde_json::to_value(certificate)?;
    }
    if let Some(disclosed) = &public_audit {
        receipt["public_audit"] = disclosed.clone();
    }
    if let Some(disclosed) = &calibration {
        receipt["calibration"] = disclosed.clone();
    }
    if let Some(disclosed) = &private_evidence {
        receipt["private_evidence"] = disclosed.clone();
    }
    if class == OPENAI_ENDPOINT_CLASS {
        receipt["attested_only"] = json!([
            "vendor data-use setting of the account",
            "endpoint operator controls inference and isolates it from benchmark files",
            "exclusive use of the account during the run"
        ]);
        receipt["residuals"] = json!([
            "The HTTPS or loopback endpoint receives benchmark requests without tools.",
            "Usage and served model are the endpoint's unsigned report."
        ]);
    }
    audit_pack::private_write(&registration.join("fingerprint.json"), fingerprint)?;
    write_bytes(&registration.join("slots.json"), slots_bytes)?;
    audit_pack::private_write(
        &registration.join("launch.json"),
        &serde_json::to_value(&launch)?,
    )?;
    write_bytes(&out.join(HOST_LAUNCH), &host_bytes)?;
    if let Some(pin) = &pin {
        audit_pack::private_write(&registration.join("probe-pin.json"), pin)?;
    }
    audit_pack::private_write(&registration.join("admission-receipt.json"), &receipt)?;
    let text = |field: &str| digests[field].as_str().unwrap_or_default().to_owned();
    let payload = RunAdmissionPayload {
        tier: verified.tier().into(),
        scoring_revision: verified.scoring_revision().into(),
        seal_payload_sha256: verified.payload_sha256().into(),
        run_fingerprint_sha256: run_fingerprint_sha256.clone(),
        binary_sha256: text("binary_sha256"),
        prompt_stack_sha256: text("prompt_stack_sha256"),
        schema_abi_sha256: text("schema_abi_sha256"),
        compaction_sha256: text("compaction_sha256"),
        meter_sha256: text("meter_sha256"),
        model_revision: args.model.clone(),
        effort: args.effort.clone(),
        sampling_sha256: text("sampling_sha256"),
        transport_sha256: transport_sha256(fingerprint),
        probe_receipt_sha256: pin
            .as_ref()
            .and_then(|pin| pin["probe_receipt_sha256"].as_str())
            .map_or_else(|| no_probe(class), str::to_owned),
        admission_receipt_sha256: protocol::digest(fs::read(
            registration.join("admission-receipt.json"),
        )?),
        reservation_ledger_sha256: protocol::digest(slots_bytes),
    };
    let canonical = att::canonical_run_admission(&payload).map_err(|e| anyhow!(e))?;
    audit_pack::private_write(
        &registration.join("admission-payload.json"),
        &serde_json::to_value(&payload)?,
    )?;
    let mut report = json!({"state":"admitted","class":class,"tier":verified.tier(),"run_fingerprint_sha256":run_fingerprint_sha256,
            "admission_payload_sha256":att::payload_sha256(&canonical),"conditions":summary,
            "registry_scope":REGISTRY_SCOPE,
            "next":["v6 attest sign-run --payload <run>/registration/admission-payload.json --out <run>/registration/admission.json",
                "v6 ranked anchor --run <run> --external-receipt <receipt naming admission_payload_sha256>",
                "v6 ranked run --run <run> ..."]});
    if let Some(disclosed) = public_audit {
        report["public_audit"] = disclosed;
    }
    if let Some(disclosed) = calibration {
        report["calibration"] = disclosed;
    }
    if let Some(disclosed) = private_evidence {
        report["private_evidence"] = disclosed;
    }
    Ok((report, 0))
}

/// What a class without a vendor process signs in place of a probe receipt digest.
fn no_probe(class: &str) -> String {
    protocol::digest(format!("no-probe:{class}"))
}

fn transport_sha256(fingerprint: &Value) -> String {
    fingerprint["boundary_sha256"]
        .as_str()
        .filter(|digest| digest.len() == 64)
        .map_or_else(|| run::run_fingerprint_sha256(fingerprint), str::to_owned)
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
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

/// The registration a run consumes: one per seal, model, effort and transport class.
pub(super) fn registration_key(
    seal_payload_sha256: &str,
    model: &str,
    effort: &str,
    class: &str,
) -> String {
    protocol::digest(
        json!({"seal_payload_sha256":seal_payload_sha256,"model":model,"effort":effort,
            "transport_class":class})
        .to_string(),
    )
}

/// One base registration per seal, model, effort and transport, recorded create-new in the
/// operator's registry. A void registration stays and is not replaced.
fn register(
    registry: &Path,
    seal: &VerifiedSeal,
    launch: &Launch,
    fingerprint: &Value,
) -> Result<Value> {
    ensure!(
        registry.is_dir(),
        "registration registry is not a directory"
    );
    let key = registration_key(
        seal.payload_sha256(),
        &launch.model,
        &launch.effort,
        &launch.class,
    );
    write_bytes(
        &registry.join(format!("{key}.json")),
        &serde_json::to_vec(&json!({"registration_key_sha256":key,
            "run_fingerprint_sha256":run::run_fingerprint_sha256(fingerprint)}))?,
    )
    .map_err(|_| {
        anyhow!("this seal already has a registration for this model, effort and transport")
    })?;
    Ok(json!({"registration_key_sha256":key,"scope":REGISTRY_SCOPE}))
}

/// An exclusive lock on the run directory, held by one ranked command at a time.
fn lock_run(run: &Path) -> Result<fs::File> {
    ensure!(
        run.join("registration").is_dir(),
        "not a ranked run directory"
    );
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(run.join(RUN_LOCK))?;
    file.try_lock()
        .map_err(|_| anyhow!("another ranked command holds this run directory"))?;
    Ok(file)
}

fn anchor(run: &Path, local_only: bool, external: Option<PathBuf>) -> Result<(Value, u8)> {
    let _lock = lock_run(run)?;
    let registration = run.join("registration");
    ensure!(
        !run.join(LEDGER).exists(),
        "a registration is anchored before its first slot"
    );
    let signed: SignedRunAdmission = read_json(&registration.join("admission.json"))?;
    let unsigned: RunAdmissionPayload = read_json(&registration.join("admission-payload.json"))?;
    ensure!(
        signed.payload == unsigned,
        "signed admission differs from the admitted payload"
    );
    let digest = att::payload_sha256(
        &att::canonical_run_admission(&signed.payload).map_err(|e| anyhow!(e))?,
    );
    let receipt = json_file(&registration.join("admission-receipt.json"))?;
    let mut record = json!({"schema":ANCHOR_SCHEMA,"admission_payload_sha256":digest,"run_nonce":receipt["run_nonce"],
        "anchored_unix_millis":unix_millis()});
    if local_only {
        record["mode"] = json!("local_only");
        record["disclosure"] = json!(
            "Recorded on the operator's host only: it proves neither time nor uniqueness outside that host, and an entry anchored this way is never given an official rank."
        );
    } else {
        let path = external.context("missing external receipt")?;
        let bytes = super::attest::bounded_read(&path, 1024 * 1024)?;
        ensure!(
            String::from_utf8_lossy(&bytes).contains(&digest),
            "external receipt does not name the admission digest"
        );
        write_bytes(&registration.join("anchor-external-receipt"), &bytes)?;
        record["mode"] = json!("external");
        record["external_receipt_sha256"] = json!(protocol::digest(&bytes));
        record["receipt_verification"] = json!(ANCHOR_RECEIPT_CHECK);
    }
    audit_pack::private_write(&registration.join("anchor.json"), &record)?;
    Ok((
        json!({"state":"anchored","mode":record["mode"],"admission_payload_sha256":digest}),
        0,
    ))
}

/// All an external anchor's receipt is checked for.
pub(super) const ANCHOR_RECEIPT_CHECK: &str = "names_admission_digest_only: no timestamp or signature on the receipt is verified; its time and publication are operator-attested";

/// A registration whose signed admission, receipt, slots, launch, digests and anchor all
/// check out against an independently verified seal and the given adapter fingerprint.
pub(super) struct Registered {
    pub(super) admission: VerifiedRunAdmission,
    pub(super) payload: RunAdmissionPayload,
    pub(super) class: String,
    pub(super) slots: Vec<String>,
    pub(super) anchor_sha256: String,
    pub(super) anchor_mode: String,
    launch: Launch,
}

/// Recompute, offline, every piece of admission evidence the receipt keeps: each kept
/// evidence value must reproduce its condition's digest, and each must agree with what the
/// verified seal, the registered fingerprint, launch and slots, the signed payload and (for a
/// process boundary) the retained probe pin say. Evidence of the host itself (the sandbox
/// self-test, the environment scrub, the dependency witness, the code signature) can only be
/// checked for consistency here: it was observed on the operator's host at admission.
#[allow(clippy::too_many_arguments)]
fn recheck_evidence(
    registration: &Path,
    seal: &VerifiedSeal,
    receipt: &Value,
    conditions: &[Condition],
    class: &str,
    payload: &RunAdmissionPayload,
    fingerprint: &Value,
    launch: &Launch,
    slots_bytes: &[u8],
    slot_count: usize,
) -> Result<()> {
    let evidence = receipt["evidence"]
        .as_object()
        .context("admission receipt keeps no evidence")?;
    for condition in conditions {
        match &condition.evidence_sha256 {
            Some(digest) => ensure!(
                evidence
                    .get(&condition.id)
                    .is_some_and(|kept| protocol::digest(kept.to_string()) == *digest),
                "evidence of {} does not reproduce its digest",
                condition.id
            ),
            None => ensure!(
                !evidence.contains_key(&condition.id),
                "evidence kept for a condition that recorded none"
            ),
        }
    }
    ensure!(
        evidence.len()
            == conditions
                .iter()
                .filter(|c| c.evidence_sha256.is_some())
                .count(),
        "admission receipt keeps evidence of no condition"
    );
    let ev = |id: &str| evidence.get(id).cloned().unwrap_or(Value::Null);
    let mut checks = vec![
        (
            "seal_verified",
            ev("seal_verified")
                == json!({"seal_payload_sha256":seal.payload_sha256(),"tier":seal.tier(),
                    "scoring_revision":seal.scoring_revision()}),
        ),
        (
            "spec_matches_seal",
            ev("spec_matches_seal") == json!({"spec_sha256":seal.spec_sha256()}),
        ),
        (
            "sealed_pack",
            ev("sealed_pack")
                == json!({"sealed_pack_sha256":seal.sealed_pack_digest(),"companies":slot_count,
                    "structural":true}),
        ),
        (
            "run_digests",
            ev("run_digests")
                == preflight::run_digests(&payload.binary_sha256, &launch.model, &launch.effort),
        ),
        (
            "host_dependencies",
            ev("host_dependencies")["receipt"]["status"] == "passed"
                && ev("host_dependencies")["scope"] == host_scope(class),
        ),
        (
            "slots_cover_pack",
            ev("slots_cover_pack") == json!({"slots_sha256":protocol::digest(slots_bytes)}),
        ),
        (
            "private_output",
            ev("private_output") == json!({"output":PRIVATE_OUTPUT}),
        ),
        (
            "single_registration",
            ev("single_registration")
                == json!({"registration_key_sha256":registration_key(seal.payload_sha256(),
                    &launch.model,&launch.effort,class),"scope":REGISTRY_SCOPE}),
        ),
        (
            "run_nonce",
            receipt["run_nonce"].as_str().is_some_and(|nonce| {
                nonce.len() == 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit())
            }) && ev("run_nonce") == json!({"run_nonce":receipt["run_nonce"]}),
        ),
    ];
    let pin_path = registration.join("probe-pin.json");
    if class == PROCESS_BOUNDARY_CLASS {
        let pin = json_file(&pin_path).unwrap_or(Value::Null);
        checks.extend([
            (
                "native_cli_identity",
                preflight::check_cli_identity(
                    fingerprint,
                    launch.native_cli_sha256.as_deref().unwrap_or_default(),
                    &launch.model,
                    &launch.effort,
                )
                .is_ok_and(|identity| ev("native_cli_identity") == identity),
            ),
            (
                "executable_signature",
                ev("executable_signature")["codesign_verify_strict"] == true
                    && launch.native_cli_team_id.is_some()
                    && ev("executable_signature")["team_identifier"]
                        == launch.native_cli_team_id.as_deref().unwrap_or_default(),
            ),
            (
                "sandbox_selftest",
                ev("sandbox_selftest")
                    == json!({"selftest":"passed_at_open",
                        "sandbox_profile_sha256":fingerprint["sandbox_profile_sha256"],
                        "boundary_sha256":fingerprint["boundary_sha256"],"run_and_pack_protected":true}),
            ),
            (
                "environment_scrub",
                ev("environment_scrub")["cli"] == fingerprint["cli"]
                    && ev("environment_scrub")["output_cap"] == fingerprint["output_cap"]
                    && ev("environment_scrub")["forbidden_surviving"] == 0,
            ),
            (
                "probe_pin",
                ev("probe_pin") == pin
                    && preflight::check_probe_pin(
                        &pin,
                        fingerprint,
                        &payload.binary_sha256,
                        seal.spec_sha256(),
                    )
                    .is_ok()
                    && pin["probe_receipt_sha256"] == payload.probe_receipt_sha256.as_str(),
            ),
        ]);
    } else if class == OPENAI_ENDPOINT_CLASS {
        let pin = json_file(&pin_path).unwrap_or(Value::Null);
        checks.extend([
            (
                "endpoint_identity",
                endpoint_identity(launch, fingerprint)
                    .is_ok_and(|identity| ev("endpoint_identity") == identity),
            ),
            (
                "probe_pin",
                ev("probe_pin") == pin
                    && check_endpoint_probe_pin(
                        &pin,
                        fingerprint,
                        &payload.binary_sha256,
                        seal.spec_sha256(),
                    )
                    .is_ok()
                    && pin["probe_receipt_sha256"] == payload.probe_receipt_sha256.as_str(),
            ),
        ]);
    } else {
        checks.push((
            "probe_pin",
            !pin_path.exists() && payload.probe_receipt_sha256 == no_probe(class),
        ));
    }
    let failed: Vec<&str> = checks
        .iter()
        .filter(|(_, ok)| !ok)
        .map(|(id, _)| *id)
        .collect();
    ensure!(
        failed.is_empty(),
        "admission evidence does not recompute: {}",
        failed.join(", ")
    );
    Ok(())
}

pub(super) fn verify_registration(
    run: &Path,
    seal: &VerifiedSeal,
    baseline: &SealBuild,
    run_key: &[u8; 32],
    fingerprint: &Value,
) -> Result<Registered> {
    let registration = run.join("registration");
    ensure!(
        json_file(&registration.join("fingerprint.json"))? == *fingerprint,
        "run adapter differs from the registered fingerprint"
    );
    let signed: SignedRunAdmission = read_json(&registration.join("admission.json"))?;
    let admission = att::verify_run_admission(
        &signed,
        run_key,
        seal,
        &run::run_fingerprint_sha256(fingerprint),
    )
    .map_err(|e| anyhow!(e))?;
    let payload = signed.payload;
    let receipt_bytes = fs::read(registration.join("admission-receipt.json"))?;
    ensure!(
        payload.admission_receipt_sha256 == protocol::digest(&receipt_bytes),
        "admission receipt differs from the signed admission"
    );
    let receipt: Value = serde_json::from_slice(&receipt_bytes)?;
    let class = receipt["class"]
        .as_str()
        .context("admission receipt names no class")?
        .to_owned();
    let conditions: Vec<Condition> = serde_json::from_value(receipt["conditions"].clone())?;
    preflight::ranked_process_decision(&class, &conditions).map_err(|e| anyhow!(e))?;
    ensure!(
        receipt["schema"] == RECEIPT_SCHEMA
            && receipt["admitted"] == true
            && receipt["run_fingerprint_sha256"] == payload.run_fingerprint_sha256.as_str()
            && fingerprint["transport_class"] == class.as_str(),
        "admission receipt does not admit this run"
    );
    ensure!(
        receipt.get("public_audit") == baseline.public_audit.as_ref(),
        "admission receipt does not carry its seal's public audit disclosure"
    );
    ensure!(
        receipt.get("calibration") == baseline.calibration.as_ref()
            && receipt.get("private_evidence") == baseline.private_evidence.as_ref(),
        "admission receipt does not carry its seal's owner certification disclosures"
    );
    let slots_bytes = fs::read(registration.join("slots.json"))?;
    ensure!(
        payload.reservation_ledger_sha256 == protocol::digest(&slots_bytes),
        "slots differ from the signed admission"
    );
    let slots_record: Value = serde_json::from_slice(&slots_bytes)?;
    let slots = slots_record["slots"]
        .as_array()
        .context("no slots")?
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            ensure!(slot["ordinal"] == index + 1, "slots out of order");
            Ok(slot["company_sha256"]
                .as_str()
                .context("slot has no company digest")?
                .to_owned())
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        slots_record["schema"] == SLOTS_SCHEMA && slots_record["tier"] == payload.tier.as_str(),
        "invalid slots record"
    );
    let launch: Launch = read_json(&registration.join("launch.json"))?;
    ensure!(
        launch.class == class
            && launch.model == payload.model_revision
            && launch.effort == payload.effort,
        "launch record differs from the signed admission"
    );
    let certificate = receipt
        .get("runtime_certificate")
        .map(|value| serde_json::from_value::<SignedRankedRuntime>(value.clone()))
        .transpose()?;
    verify_runtime(
        seal,
        baseline,
        &payload.binary_sha256,
        &launch,
        certificate.as_ref(),
    )?;
    let digests = preflight::run_digests(&payload.binary_sha256, &launch.model, &launch.effort);
    for (field, signed) in [
        ("prompt_stack_sha256", &payload.prompt_stack_sha256),
        ("schema_abi_sha256", &payload.schema_abi_sha256),
        ("compaction_sha256", &payload.compaction_sha256),
        ("meter_sha256", &payload.meter_sha256),
        ("sampling_sha256", &payload.sampling_sha256),
    ] {
        ensure!(
            digests[field] == signed.as_str(),
            "recomputed {field} differs"
        );
    }
    ensure!(
        payload.transport_sha256 == transport_sha256(fingerprint),
        "transport differs from the signed admission"
    );
    recheck_evidence(
        &registration,
        seal,
        &receipt,
        &conditions,
        &class,
        &payload,
        fingerprint,
        &launch,
        &slots_bytes,
        slots.len(),
    )?;
    let anchor_bytes =
        fs::read(registration.join("anchor.json")).context("registration is not anchored")?;
    let anchor: Value = serde_json::from_slice(&anchor_bytes)?;
    ensure!(
        anchor["schema"] == ANCHOR_SCHEMA
            && anchor["admission_payload_sha256"] == admission.payload_sha256()
            && anchor["run_nonce"] == receipt["run_nonce"],
        "anchor does not name this admission"
    );
    let anchor_mode = match anchor["mode"].as_str() {
        Some("local_only") => "local_only",
        Some("external") => {
            let bytes = fs::read(registration.join("anchor-external-receipt"))?;
            ensure!(
                anchor["external_receipt_sha256"] == protocol::digest(&bytes)
                    && anchor["receipt_verification"] == ANCHOR_RECEIPT_CHECK
                    && String::from_utf8_lossy(&bytes).contains(admission.payload_sha256()),
                "external anchor receipt does not reproduce"
            );
            "external"
        }
        _ => bail!("unknown anchor mode"),
    };
    let anchor_sha256 = protocol::digest(&anchor_bytes);
    // The anchor in force is the one every start of the tier recorded: a file written after
    // the first slot cannot stand in for it.
    let rows = ledger_rows(run)?;
    ensure!(
        rows.first().is_none_or(|row| row["event"] == "run_started"),
        "tier ledger does not open with the run's start"
    );
    for row in rows.iter().filter(|row| row["event"] == "run_started") {
        ensure!(
            row["admission_payload_sha256"] == admission.payload_sha256()
                && row["anchor_sha256"] == anchor_sha256.as_str()
                && row["anchor_mode"] == anchor_mode
                && row["run_fingerprint_sha256"] == payload.run_fingerprint_sha256.as_str()
                && started_after_anchor(row, &anchor),
            "the tier started under another admission or anchor"
        );
    }
    Ok(Registered {
        admission,
        payload,
        class,
        slots,
        anchor_sha256,
        anchor_mode: anchor_mode.into(),
        launch,
    })
}

fn ledger_rows(run: &Path) -> Result<Vec<Value>> {
    match fs::read(run.join(LEDGER)) {
        Ok(bytes) => Ok(std::str::from_utf8(&bytes)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// The tier run's state as its ledger records it.
pub(super) fn tier_state(run: &Path) -> Result<&'static str> {
    Ok(run_state(&ledger_rows(run)?))
}

fn run_state(rows: &[Value]) -> &'static str {
    match rows
        .iter()
        .rev()
        .find_map(|row| row["event"].as_str().filter(|e| e.starts_with("run_")))
    {
        _ if rows.iter().any(|row| row["event"] == "run_void") => "void",
        Some("run_complete") => "complete",
        Some("run_paused") => "paused",
        Some("run_halted") => "halted",
        Some(_) => "in_progress",
        None => "not_started",
    }
}

/// Count every company with a persisted slot summary, including completions beyond a
/// not-yet-started gap left by an earlier concurrent invocation.
fn completed_company_count(run: &Path, slots: usize) -> usize {
    (1..=slots)
        .filter(|ordinal| slot_dir(run, *ordinal).join("summary.json").exists())
        .count()
}

enum Done {
    Scored(Value),
    Paused(u8),
    Incomplete(String),
    Error(anyhow::Error),
}

const SLOT_LOCK: &str = ".slot.lock";

/// The files of a slot directory that provably dispatched nothing, if it is one: at most its
/// lock, its run record and an empty ledger. `start_slot` creates them in that order before
/// any reservation, and every dispatch is journaled as a reservation first.
fn undispatched(dir: &Path) -> Result<Option<Vec<String>>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow!("invalid name"))?;
        if !entry.file_type()?.is_file()
            || ![SLOT_LOCK, "run.json", "ledger.jsonl"].contains(&name.as_str())
        {
            return Ok(None);
        }
        names.push(name);
    }
    let ledger = dir.join("ledger.jsonl");
    if ledger.exists() && fs::metadata(&ledger)?.len() != 0 {
        return Ok(None);
    }
    names.sort();
    Ok(Some(names))
}

/// Remove an undispatched slot directory under its own lock, so that it starts afresh.
fn reset_undispatched(dir: &Path) -> Result<()> {
    let lock = dir.join(SLOT_LOCK);
    let _held = if lock.exists() {
        let file = fs::OpenOptions::new().read(true).write(true).open(&lock)?;
        file.try_lock().map_err(|_| anyhow!("slot is in use"))?;
        Some(file)
    } else {
        None
    };
    fs::remove_dir_all(dir)?;
    Ok(())
}

async fn run_tier(root: &Path, exe: &Path, args: RunTierArgs) -> Result<(Value, u8)> {
    let run = resolve(root, &args.run);
    let _lock = lock_run(&run)?;
    let (signed, seal) = load_seal(root, &args.pins)?;
    preflight::check_spec(seal.spec_sha256(), COMPILED_SPEC).map_err(|e| anyhow!(e))?;
    let baseline = seal_build(root, &args.pins, &signed)?;
    let (companies, _) = sealed_companies(root, &args.pins, &seal)?;
    let (launch, host) = read_launch(&run)?;
    if matches!(
        launch.class.as_str(),
        PROCESS_BOUNDARY_CLASS | OPENAI_ENDPOINT_CLASS
    ) {
        verify_live_publication(root, &args.pins, &args.publication)?;
    }
    let source = launch.open(&host).await?;
    let fingerprint = source.fingerprint();
    source.ensure_protects(&run, &resolve(root, &args.pins.operator_pack))?;
    if launch.class == PROCESS_BOUNDARY_CLASS {
        preflight::check_cli_identity(
            &fingerprint,
            launch.native_cli_sha256.as_deref().unwrap_or_default(),
            &launch.model,
            &launch.effort,
        )
        .map_err(|e| anyhow!(e))?;
    }
    let run_key = read_public_pin(&resolve(root, &args.run_public_key_file))?;
    let registered = verify_registration(&run, &seal, &baseline, &run_key, &fingerprint)?;
    ensure!(
        registered.payload.binary_sha256 == protocol::digest(fs::read(exe)?),
        "this executable is not the admitted binary"
    );
    ensure!(
        registered.slots.len() == companies.len()
            && companies
                .iter()
                .zip(&registered.slots)
                .all(|(c, slot)| company_sha256(c).is_ok_and(|d| d == *slot)),
        "sealed pack differs from the registered slots"
    );
    let rows = ledger_rows(&run)?;
    let previous = run_state(&rows);
    let report = |state: &str, counts: Value, completed_companies: usize| {
        json!({"state":state,"class":registered.class,"tier":registered.payload.tier,
            "run_fingerprint_sha256":registered.payload.run_fingerprint_sha256,"counts":counts,
            "completed_companies":completed_companies,
            "remaining_companies":companies.len().saturating_sub(completed_companies),
            "stopped_at_company_boundary":false})
    };
    match previous {
        "void" => {
            let completed = completed_company_count(&run, companies.len());
            return Ok((report("void", Value::Null, completed), 3));
        }
        "complete" => {
            let completed = completed_company_count(&run, companies.len());
            return Ok((report("complete", Value::Null, completed), 0));
        }
        "not_started" => ensure!(
            !args.resume,
            "nothing to resume: the tier run has not started"
        ),
        _ => ensure!(
            args.resume,
            "the tier run has started; continue it with --resume"
        ),
    }
    ib_v6::preflight::check_host_for_companies(exe, &companies).map_err(|e| anyhow!(e))?;
    if previous == "not_started" {
        fs::create_dir_all(run.join("slots"))?;
    }
    let ledger = run.join(LEDGER);
    append_private(
        &ledger,
        &json!({"event":"run_started","resume":args.resume,"jobs":args.jobs,
            "max_companies":args.max_companies,"at_unix_millis":unix_millis(),
            "admission_payload_sha256":registered.admission.payload_sha256(),"anchor_sha256":registered.anchor_sha256,
            "anchor_mode":registered.anchor_mode,"run_fingerprint_sha256":registered.payload.run_fingerprint_sha256}),
    )?;
    // Slots an earlier invocation recorded as scored or parked. Their directories hold the
    // only evidence of that attempt, so a missing one is never a reason to dispatch again.
    let settled: std::collections::BTreeSet<u64> = rows
        .iter()
        .filter(|row| matches!(row["event"].as_str(), Some("slot_scored" | "slot_paused")))
        .filter_map(|row| row["ordinal"].as_u64())
        .collect();
    let ctx = SlotContext::ranked(registered.admission.ranked_binding());
    let admission_record = json!({"mode":"ranked_tier","class":registered.class,
        "admission_payload_sha256":registered.admission.payload_sha256(),
        "anchor_sha256":registered.anchor_sha256});
    let mut set = tokio::task::JoinSet::new();
    let (mut scored, mut paused, mut incomplete, mut errors) = (0usize, 0usize, 0usize, 0usize);
    let mut stop = false;
    let mut company_limit_reached = false;
    let mut company_jobs_started = 0usize;
    let mut next = 0usize;
    loop {
        while !stop
            && !company_limit_reached
            && set.len() < usize::from(args.jobs)
            && next < companies.len()
        {
            let ordinal = next + 1;
            let company = companies[next].clone();
            let dir = slot_dir(&run, ordinal);
            if args
                .max_companies
                .is_some_and(|limit| company_jobs_started >= limit)
                && !dir.join("summary.json").exists()
            {
                // Keep already-scored slots without consuming this invocation's budget, but
                // stop before opening or changing the next unfinished company slot.
                company_limit_reached = true;
                break;
            }
            next += 1;
            let action = if !dir.exists() {
                if settled.contains(&(ordinal as u64)) {
                    "unknown_state"
                } else {
                    "start"
                }
            } else if dir.join("summary.json").exists() {
                "kept"
            } else if dir.join("incomplete.json").exists() {
                "void"
            } else if dir.join("paused.json").exists() {
                "resume_pre_inference"
            } else if dir.join("checkpoint.json").exists() {
                "finish_checkpoint"
            } else if let Some(files) = undispatched(&dir)? {
                // Interrupted before its first reservation: nothing was dispatched, so the
                // slot starts again rather than voiding the run.
                append_private(
                    &ledger,
                    &json!({"event":"slot_reset","ordinal":ordinal,"reason":"no_reservation_journaled",
                        "files":files}),
                )?;
                reset_undispatched(&dir)?;
                "restart_undispatched"
            } else if dir.join("run.json").exists() {
                "reconcile"
            } else {
                "unknown_state"
            };
            if action != "kept" {
                company_jobs_started += 1;
            }
            append_private(
                &ledger,
                &json!({"event":"slot_started","ordinal":ordinal,"company_sha256":registered.slots[ordinal - 1],"action":action}),
            )?;
            let input = if matches!(
                action,
                "start" | "restart_undispatched" | "resume_pre_inference"
            ) {
                Some(source.input(ordinal, &company)?)
            } else {
                None
            };
            let (ctx, exe, mode, admission) = (
                ctx.clone(),
                exe.to_owned(),
                source.mode(),
                admission_record.clone(),
            );
            let runtime = tokio::runtime::Handle::current();
            set.spawn_blocking(move || {
                let done = runtime.block_on(async {
                    match (action, input) {
                        ("start" | "restart_undispatched", Some(input)) => run::start_slot(
                            &ctx,
                            &exe,
                            &company,
                            input,
                            mode,
                            None,
                            &dir,
                            Some(admission),
                        )
                        .await
                        .map(exit_of),
                        ("resume_pre_inference", Some(input)) => {
                            run::resume_pre_inference(&ctx, &exe, &company, input, &dir)
                                .await
                                .map(exit_of)
                        }
                        ("kept", _) => json_file(&dir.join("summary.json")).map(Done::Scored),
                        ("finish_checkpoint", _) => {
                            run::finish_slot(&ctx, &exe, &company, &dir).map(Done::Scored)
                        }
                        ("reconcile", _) => {
                            run::reconcile_slot(&ctx, &exe, &company, &dir).map(|(value, code)| {
                                if code == 0 {
                                    Done::Scored(value)
                                } else {
                                    Done::Incomplete("unresolved_interrupted_slot".into())
                                }
                            })
                        }
                        ("void", _) => Ok(Done::Incomplete("slot_not_at_a_checkpoint".into())),
                        ("unknown_state", _) if !dir.exists() => Err(anyhow!(
                            "the tier ledger records this slot as scored or parked but its \
                             directory is missing; restore it, it is not run again"
                        )),
                        // Neither a run record nor a checkpoint, and not provably empty: halt
                        // for the operator rather than void a run nothing shows was dispatched.
                        _ => Err(anyhow!(
                            "slot directory holds unknown files and no run record; inspect it"
                        )),
                    }
                });
                (ordinal, done.unwrap_or_else(Done::Error))
            });
        }
        let Some(joined) = set.join_next().await else {
            break;
        };
        let (ordinal, done) = joined?;
        let row = match done {
            Done::Scored(summary) => {
                scored += 1;
                json!({"event":"slot_scored","ordinal":ordinal,"withheld_bundle_sha256":summary["withheld_bundle_sha256"]})
            }
            Done::Paused(retries_remaining) => {
                paused += 1;
                stop = true;
                json!({"event":"slot_paused","ordinal":ordinal,"retries_remaining":retries_remaining})
            }
            Done::Incomplete(reason) => {
                incomplete += 1;
                stop = true;
                json!({"event":"slot_incomplete","ordinal":ordinal,"reason":reason})
            }
            Done::Error(error) => {
                errors += 1;
                stop = true;
                note(&run, &format!("slot {ordinal}"), &format!("{error:#}"));
                json!({"event":"slot_error","ordinal":ordinal,"reason_code":"slot_infrastructure_error"})
            }
        };
        append_private(&ledger, &row)?;
    }
    let (state, code, event) = if incomplete > 0 {
        ("void", 3, "run_void")
    } else if paused > 0 {
        ("paused", 4, "run_paused")
    } else if errors > 0 {
        ("halted", 5, "run_halted")
    } else if company_limit_reached && scored < companies.len() {
        ("in_progress", 6, "run_slice_stopped")
    } else {
        ensure!(
            scored == companies.len(),
            "tier run ended without every slot"
        );
        ("complete", 0, "run_complete")
    };
    let completed_companies = completed_company_count(&run, companies.len());
    let remaining_companies = companies.len().saturating_sub(completed_companies);
    append_private(
        &ledger,
        &json!({"event":event,"at_unix_millis":unix_millis(),
            "stopped_at_company_boundary":event == "run_slice_stopped",
            "completed_companies":completed_companies,
            "remaining_companies":remaining_companies}),
    )?;
    let mut result = report(
        state,
        json!({"slots":companies.len(),"scored":scored,"paused":paused,"incomplete":incomplete,
            "errors":errors,"not_dispatched":companies.len() - next}),
        completed_companies,
    );
    if event == "run_slice_stopped" {
        result["stopped_at_company_boundary"] = json!(true);
    }
    Ok((result, code))
}

fn exit_of(exit: SlotExit) -> Done {
    match exit {
        SlotExit::Scored(summary) => Done::Scored(summary),
        SlotExit::PausedPreInference { retries_remaining } => Done::Paused(retries_remaining),
        SlotExit::Incomplete(outcome) => Done::Incomplete(
            serde_json::to_value(&outcome)
                .ok()
                .and_then(|value| value["outcome"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "incomplete".into()),
        ),
    }
}

fn status(run: &Path) -> Result<(Value, u8)> {
    let rows = ledger_rows(run)?;
    let receipt = json_file(&run.join("registration/admission-receipt.json"))?;
    let slots = json_file(&run.join("registration/slots.json"))?["slots"]
        .as_array()
        .map_or(0, Vec::len);
    let mut counts = BTreeMap::<&str, usize>::new();
    for ordinal in 1..=slots {
        let dir = slot_dir(run, ordinal);
        let state = if !dir.exists() {
            "not_started"
        } else if dir.join("summary.json").exists() {
            "scored"
        } else if dir.join("incomplete.json").exists() {
            "incomplete"
        } else if dir.join("paused.json").exists() {
            "paused"
        } else {
            "interrupted"
        };
        *counts.entry(state).or_default() += 1;
    }
    let stopped_at_company_boundary = rows.iter().rev().find_map(|row| {
        row["event"]
            .as_str()
            .filter(|event| event.starts_with("run_"))
    }) == Some("run_slice_stopped");
    let completed_companies = completed_company_count(run, slots);
    let remaining_companies = slots.saturating_sub(completed_companies);
    Ok((
        json!({"state":run_state(&rows),"class":receipt["class"],"admitted":receipt["admitted"],
            "run_fingerprint_sha256":receipt["run_fingerprint_sha256"],
            "anchored":run.join("registration/anchor.json").is_file(),"slots":slots,"counts":counts,
            "completed_companies":completed_companies,
            "stopped_at_company_boundary":stopped_at_company_boundary,
            "remaining_companies":remaining_companies,
            "verification":"none; records only"}),
        0,
    ))
}

/// The entry bundle: `registration/*`, the tier ledger and each slot's committed payloads,
/// commitment and summary. A slot directory may hold nothing else but its lock.
pub(super) fn commit_entry(run: &Path) -> Result<ib_v6::scoring::BundleCommitment> {
    let mut names = Vec::new();
    for entry in fs::read_dir(run.join("registration"))? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow!("invalid name"))?;
        ensure!(
            REGISTRATION_FILES.contains(&name.as_str()) && entry.file_type()?.is_file(),
            "unknown registration file"
        );
        names.push(format!("registration/{name}"));
    }
    names.push(LEDGER.into());
    let mut ordinals = Vec::new();
    for entry in fs::read_dir(run.join("slots"))? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow!("invalid name"))?;
        ensure!(
            entry.file_type()?.is_dir()
                && name.len() == 3
                && name.bytes().all(|b| b.is_ascii_digit()),
            "unknown slot directory"
        );
        ordinals.push(name);
    }
    ordinals.sort();
    for ordinal in ordinals {
        let dir = run.join("slots").join(&ordinal);
        let mut committed = run::slot_payload_names(&dir)?;
        committed.extend(["commitment.json".into(), "summary.json".into()]);
        let mut present = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow!("invalid name"))?;
            if entry.file_type()?.is_dir() && name == "process" {
                for inner in fs::read_dir(entry.path())? {
                    let inner = inner?;
                    let file = inner
                        .file_name()
                        .into_string()
                        .map_err(|_| anyhow!("invalid name"))?;
                    ensure!(inner.file_type()?.is_file(), "unknown slot file");
                    present.push(format!("process/{file}"));
                }
            } else if name != ".slot.lock" {
                ensure!(entry.file_type()?.is_file(), "unknown slot file");
                present.push(name);
            }
        }
        present.sort();
        let mut expected = committed.clone();
        expected.sort();
        ensure!(
            present == expected,
            "slot directory holds an unknown or missing file"
        );
        names.extend(
            committed
                .iter()
                .map(|name| format!("slots/{ordinal}/{name}")),
        );
    }
    ib_v6::scoring::commit_bundle(run, &names).map_err(|e| anyhow!(e))
}

/// Every slot of the tier was scored once, as it stands now: each `slot_scored` row the tier
/// ledger holds for an ordinal names that slot's current commitment. A later invocation
/// records a kept slot again from its unchanged summary, so an ordinal may have several
/// rows, all naming the same digest; a slot re-scored or swapped after it was recorded does
/// not.
pub(super) fn check_scored_slots(run: &Path, slots: usize) -> Result<()> {
    let rows = ledger_rows(run)?;
    let scored: Vec<&Value> = rows
        .iter()
        .filter(|row| row["event"] == "slot_scored")
        .collect();
    ensure!(
        scored.iter().all(|row| row["ordinal"]
            .as_u64()
            .is_some_and(|ordinal| ordinal >= 1 && ordinal <= slots as u64)),
        "the tier ledger records a score for a slot outside the tier"
    );
    for ordinal in 1..=slots {
        let commitment = json_file(&slot_dir(run, ordinal).join("commitment.json"))
            .with_context(|| format!("slot {ordinal:03} has no commitment"))?;
        let current = &commitment["withheld_bundle_sha256"];
        let recorded: Vec<_> = scored
            .iter()
            .filter(|row| row["ordinal"].as_u64() == Some(ordinal as u64))
            .collect();
        ensure!(
            !recorded.is_empty(),
            "the tier ledger records no score for slot {ordinal:03}"
        );
        ensure!(
            current.is_string()
                && recorded
                    .iter()
                    .all(|row| row["withheld_bundle_sha256"] == *current),
            "slot {ordinal:03} is not the slot the tier ledger recorded as scored: it was \
             scored again or replaced after it was recorded"
        );
    }
    Ok(())
}

fn bundle(run: &Path) -> Result<(Value, u8)> {
    let _lock = lock_run(run)?;
    ensure!(
        run_state(&ledger_rows(run)?) == "complete",
        "only a complete tier run has an entry"
    );
    let registration = run.join("registration");
    let slots = json_file(&registration.join("slots.json"))?["slots"]
        .as_array()
        .map_or(0, Vec::len);
    check_scored_slots(run, slots)?;
    let signed: SignedRunAdmission = read_json(&registration.join("admission.json"))?;
    let admission_digest = att::payload_sha256(
        &att::canonical_run_admission(&signed.payload).map_err(|e| anyhow!(e))?,
    );
    let receipt = json_file(&registration.join("admission-receipt.json"))?;
    let commitment = commit_entry(run)?;
    let payload = EntryCommitmentPayload {
        tier: signed.payload.tier.clone(),
        scoring_revision: signed.payload.scoring_revision.clone(),
        seal_payload_sha256: signed.payload.seal_payload_sha256.clone(),
        admission_payload_sha256: admission_digest,
        anchor_sha256: protocol::digest(fs::read(registration.join("anchor.json"))?),
        entry_bundle_sha256: commitment.withheld_bundle_sha256.clone(),
        transport_class: receipt["class"].as_str().unwrap_or_default().into(),
        slots: json_file(&registration.join("slots.json"))?["slots"]
            .as_array()
            .map_or(0, Vec::len)
            .try_into()?,
    };
    att::canonical_entry(&payload).map_err(|e| anyhow!(e))?;
    audit_pack::private_write(
        &run.join("entry-commitment.json"),
        &serde_json::to_value(&commitment)?,
    )?;
    audit_pack::private_write(
        &run.join("entry-payload.json"),
        &serde_json::to_value(&payload)?,
    )?;
    Ok((
        json!({"state":"bundled","entry_bundle_sha256":commitment.withheld_bundle_sha256,
            "next":"v6 attest sign-entry --payload <run>/entry-payload.json --out <run>/entry.json"}),
        0,
    ))
}

impl Registered {
    pub(super) fn model(&self) -> &str {
        &self.launch.model
    }
}

/// A fixture entry admitted, anchored, run, bundled and signed exactly like a ranked one, under
/// the unit-test class only this test build may rank, with a test-only signing key. It reaches
/// the official-rank path that no scripted dry run can.
#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn endpoint_identity_requires_the_single_signed_served_pin() {
        use super::*;
        let mut launch = Launch {
            class: OPENAI_ENDPOINT_CLASS.into(),
            model: "request-id".into(),
            effort: "transport_default".into(),
            native_cli: None,
            native_cli_sha256: None,
            native_cli_team_id: None,
            per_call_timeout_s: 1800.0,
            served_models: Vec::new(),
            endpoint_max_output_tokens: Some(100),
            script_faults: BTreeMap::new(),
            host_launch_sha256: "0".repeat(64),
        };
        let mut fp = json!({"route_sha256":"0".repeat(64),"provider":OPENAI_ENDPOINT_CLASS,"transport_class":OPENAI_ENDPOINT_CLASS,"transport_mode":"chat_nonstreaming","model":"request-id","effort":"transport_default","requested_output_tokens":100,"expected_served_models":["request-id"],"max_adapter_retries":0,"provider_response_body_receipt":true,"per_call_timeout_s":1800});
        assert!(endpoint_identity(&launch, &fp).is_ok());
        fp["expected_served_models"] = json!(["served-id"]);
        assert!(endpoint_identity(&launch, &fp).is_err());
        launch.served_models = vec!["served-id".into()];
        assert!(endpoint_identity(&launch, &fp).is_ok());
        launch.served_models.push("other".into());
        assert!(endpoint_identity(&launch, &fp).is_err());
    }
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const PRICING: &str = r#"{"schema":"identitybench-v52-pricing-table-v1","as_of":"2026-11-27","models":{
        "fixture-model-a":{"uncached_input_micros_per_million":8000000,"cached_input_micros_per_million":400000,
            "cache_write_micros_per_million":10000000,"output_micros_per_million":40000000,
            "reasoning_micros_per_million":40000000,"source_url":"https://example.invalid/a"},
        "fixture-model-b":{"uncached_input_micros_per_million":4000000,"cached_input_micros_per_million":200000,
            "cache_write_micros_per_million":5000000,"output_micros_per_million":20000000,
            "reasoning_micros_per_million":20000000,"source_url":"https://example.invalid/b"}}}"#;

    fn test_publication() -> RankedPublication {
        RankedPublication {
            precommit: None,
            beacon_record: None,
            dev_clean_room_comparison: None,
            lite_clean_room_comparison: None,
            deep_clean_room_comparison: None,
            release_review: None,
            publication: super::super::seal::PublicationArgs {
                ledger: None,
                receipt: None,
                tsa_ca: None,
                tsa_untrusted: None,
                superseded: Vec::new(),
                openssl: "openssl".into(),
            },
        }
    }

    #[test]
    fn current_coverage_requires_both_build_identity_digests() {
        let current =
            json!({"driver_sha256":"a".repeat(64),"source_manifest_sha256":"b".repeat(64)});
        assert!(coverage_build_binding(&current).is_ok());
        for field in ["driver_sha256", "source_manifest_sha256"] {
            for invalid in [
                Value::Null,
                json!(""),
                json!("A".repeat(64)),
                json!("a".repeat(63)),
            ] {
                let mut changed = current.clone();
                changed[field] = invalid;
                assert!(coverage_build_binding(&changed).is_err(), "{field}");
            }
        }
    }

    #[test]
    fn a_tier_start_needs_both_times_to_follow_its_anchor() {
        let row = |at: Value| json!({"at_unix_millis":at});
        let anchor = |at: Value| json!({"anchored_unix_millis":at});
        assert!(started_after_anchor(&row(json!(10)), &anchor(json!(10))));
        assert!(started_after_anchor(&row(json!(11)), &anchor(json!(10))));
        assert!(!started_after_anchor(&row(json!(9)), &anchor(json!(10))));
        // A missing, fractional, negative or textual time on either side is refused.
        for bad in [Value::Null, json!(10.5), json!(-1), json!("10")] {
            assert!(!started_after_anchor(&row(json!(10)), &anchor(bad.clone())));
            assert!(!started_after_anchor(&row(bad.clone()), &anchor(json!(10))));
            assert!(!started_after_anchor(&row(bad.clone()), &anchor(bad)));
        }
        assert!(!started_after_anchor(&json!({}), &json!({})));
    }

    fn d(i: u8) -> String {
        format!("{i:02x}").repeat(32)
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        base: PathBuf,
        root: PathBuf,
        exe: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let base = fs::canonicalize(dir.path()).unwrap();
            let source_exe = std::env::var_os("IDENTITYBENCH_TEST_EXE")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/identitybench")
                });
            // Cargo may replace the shared target binary while this test runs. Admission,
            // execution and replay must all observe one immutable fixture executable.
            let exe = base.join("identitybench-fixture");
            fs::copy(source_exe, &exe).expect("copy fixture benchmark executable");
            let fixture = Self {
                base,
                _dir: dir,
                root: fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                    .unwrap(),
                exe,
            };
            for directory in ["operator", "registry", "registry-2"] {
                fs::create_dir(fixture.at(directory)).unwrap();
            }
            let pack =
                serde_json::to_vec(&audit_pack::fixture::authored_synthetic_pack(false)).unwrap();
            fs::write(fixture.at("operator/pack.json"), &pack).unwrap();
            let seed = fixture.at("operator/test-only-seed");
            fs::write(&seed, [77u8; 32]).unwrap();
            fs::set_permissions(&seed, fs::Permissions::from_mode(0o600)).unwrap();
            fs::write(
                fixture.at("operator/public-key"),
                att::operator_public_key(&seed).unwrap(),
            )
            .unwrap();
            let coverage = serde_json::to_vec(&json!({
                "schema":super::super::seal::SEAL_COVERAGE_SCHEMA,
                "precommit_schema":PRECOMMIT_SCHEMA_V5, "precommit_sha256":d(2),
                "driver_sha256":protocol::digest(fs::read(&fixture.exe).expect("fixture benchmark executable")),
                "source_manifest_sha256":d(50),
                "pack_sha256":att::sealed_pack_digest(&pack),"tier":"v6_lite","sealing":true,"unmet":[],
                "direct_obligations":{"scope":"disclosure","expected":2,"covered":1,"missing":1,
                    "dev":{"scope":"hard_gate","status":"passed",
                        "target_contract_sha256":ib_v6::coverage::mutants::targeting::contract_sha256()},
                    "precommit":{
                    "dev":{"target_contract_sha256":ib_v6::coverage::mutants::targeting::contract_sha256()},
                    "v6_lite":{"target_contract_sha256":ib_v6::coverage::mutants::targeting::contract_sha256()},
                    "v6_deep":{"target_contract_sha256":ib_v6::coverage::mutants::targeting::contract_sha256()}}},
                "obligation_panel":{"expected":2,"covered":2,"missing":0,"broad_operator":0,"complete":true},
                "independent_targeting":{"schema":super::super::coverage::INDEPENDENT_TARGETING_SCHEMA,
                    "scope":"disclosure","evidence_current":true,"complete":false,
                    "target_contract_sha256":ib_v6::coverage::mutants::targeting::contract_sha256(),
                    "operator_table_sha256":ib_v6::coverage::mutants::table_sha256(),"expected":2,"covered":1,
                    "missing":[{"domain":1,"obligation":"d1.example"}],"missing_count":1}})).unwrap();
            fs::write(fixture.at("operator/coverage.json"), &coverage).unwrap();
            let payload = att::SealPayload {
                tier: "v6_lite".into(),
                scoring_revision: "v6-fixture".into(),
                beacon_id: "fixture-round".into(),
                beacon_sha256: d(1),
                precommit_sha256: d(2),
                precommit_receipt_sha256: d(3),
                plan_sha256: d(4),
                pack_commitment_sha256: d(5),
                materialization_sha256: att::sealed_pack_digest(&pack),
                episode_sha256: d(7),
                oracle_sha256: d(8),
                spec_sha256: protocol::digest(COMPILED_SPEC),
                schema_sha256: d(10),
                public_kernel_revision: "fixture-kernel".into(),
                generator_revision: "fixture-generator".into(),
                replay_revision: "fixture-replay".into(),
                reference_tool_revision: "fixture-reference".into(),
                coverage_sha256: protocol::digest(&coverage),
                counts: att::CoverageCounts {
                    companies: 24,
                    posture_counts: [8; 3],
                    active_domain_counts: [9; 8],
                    active_domain_cardinality_counts: [0, 0, 0, 24, 0, 0, 0, 0, 0],
                    industry_pattern_cells: 24,
                },
            };
            let expected = SealExpectations {
                tier: "v6_lite".into(),
                scoring_revision: "v6-fixture".into(),
                payload_sha256: att::payload_sha256(&att::canonical_seal(&payload).unwrap()),
                precommit_sha256: d(2),
                beacon_sha256: d(1),
            };
            fs::write(
                fixture.at("operator/expectations.json"),
                serde_json::to_vec(&expected).unwrap(),
            )
            .unwrap();
            fs::write(
                fixture.at("operator/seal.json"),
                serde_json::to_vec(&att::sign_seal(payload, &seed).unwrap()).unwrap(),
            )
            .unwrap();
            fs::write(fixture.at("operator/pricing.json"), PRICING).unwrap();
            fixture
        }
        fn at(&self, name: &str) -> PathBuf {
            self.base.join(name)
        }
        fn pins(&self) -> SealPins {
            SealPins {
                seal: self.at("operator/seal.json"),
                seal_coverage: Some(self.at("operator/coverage.json")),
                seal_public_key_file: self.at("operator/public-key"),
                expectations: self.at("operator/expectations.json"),
                operator_pack: self.at("operator/pack.json"),
            }
        }
        /// Admit, sign and anchor a fixture registration; `external` anchors it externally.
        async fn register(
            &self,
            run: &str,
            model: &str,
            registry: &str,
            faults: &[&str],
            external: bool,
        ) {
            let args = AdmitArgs {
                pins: self.pins(),
                publication: test_publication(),
                model: model.into(),
                effort: "high".into(),
                native_cli: None,
                openai_endpoint_url_env: None,
                openai_endpoint_key_env: None,
                endpoint_max_output_tokens: None,
                runtime_certificate: None,
                native_cli_binary: None,
                native_cli_sha256: None,
                native_cli_team_id: None,
                protect: Vec::new(),
                call_root: None,
                per_call_timeout_s: 1800.0,
                served_model: Vec::new(),
                probe_dir: None,
                registry: self.at(registry),
                out: self.at(run),
                scripted_dry_run: false,
                script_fault: faults.iter().map(|f| f.to_string()).collect(),
            };
            let (admitted, code) =
                admit_as(&self.root, &self.exe, args, preflight::TEST_FIXTURE_CLASS)
                    .await
                    .unwrap();
            assert_eq!(code, 0, "{admitted}");
            let registration = self.at(run).join("registration");
            let payload: RunAdmissionPayload =
                read_json(&registration.join("admission-payload.json")).unwrap();
            let signed =
                att::sign_run_admission(payload, &self.at("operator/test-only-seed")).unwrap();
            fs::write(
                registration.join("admission.json"),
                serde_json::to_vec(&signed).unwrap(),
            )
            .unwrap();
            let receipt = self.at(&format!("{run}-anchor-receipt"));
            fs::write(
                &receipt,
                format!(
                    "published {}",
                    admitted["admission_payload_sha256"].as_str().unwrap()
                ),
            )
            .unwrap();
            anchor(&self.at(run), !external, external.then_some(receipt)).unwrap();
        }
        async fn run(&self, run: &str) -> (Value, u8) {
            run_tier(
                &self.root,
                &self.exe,
                RunTierArgs {
                    run: self.at(run),
                    pins: self.pins(),
                    publication: test_publication(),
                    run_public_key_file: self.at("operator/public-key"),
                    jobs: 4,
                    max_companies: None,
                    resume: false,
                },
            )
            .await
            .unwrap()
        }
        fn sign_entry(&self, run: &str) {
            bundle(&self.at(run)).unwrap();
            let payload: EntryCommitmentPayload =
                read_json(&self.at(run).join("entry-payload.json")).unwrap();
            let signed = att::sign_entry(payload, &self.at("operator/test-only-seed")).unwrap();
            fs::write(
                self.at(run).join("entry.json"),
                serde_json::to_vec(&signed).unwrap(),
            )
            .unwrap();
        }
        fn standings(&self, runs: &[&str], pricing: bool) -> Value {
            // A distinct reader path must replay the signed writer's artifacts without
            // being mistaken for the original benchmark executable.
            let reader = self.at("offline-reader");
            let executable = self.exe.to_string_lossy().replace('\'', "'\\''");
            fs::write(&reader, format!("#!/bin/sh\nexec '{executable}' \"$@\"\n")).unwrap();
            fs::set_permissions(&reader, fs::Permissions::from_mode(0o700)).unwrap();
            assert_ne!(
                protocol::digest(fs::read(&reader).unwrap()),
                protocol::digest(fs::read(&self.exe).unwrap())
            );
            let (value, code) = super::super::standings::execute(
                &self.root,
                &reader,
                super::super::standings::StandingsArgs {
                    input: None,
                    entries: runs.iter().map(|run| self.at(run)).collect(),
                    seal: Some(self.at("operator/seal.json")),
                    seal_coverage: Some(self.at("operator/coverage.json")),
                    seal_public_key_file: Some(self.at("operator/public-key")),
                    expectations: Some(self.at("operator/expectations.json")),
                    operator_pack: Some(self.at("operator/pack.json")),
                    run_public_key_file: Some(self.at("operator/public-key")),
                    pricing: pricing.then(|| self.at("operator/pricing.json")),
                    publication: test_publication(),
                },
            )
            .unwrap();
            assert_eq!(code, 0);
            value
        }
    }

    #[test]
    fn live_ranked_requires_publication_evidence_and_rejects_rehearsal() {
        let fixture = Fixture::new();
        let err = verify_live_publication(&fixture.root, &fixture.pins(), &test_publication())
            .unwrap_err()
            .to_string();
        assert!(err.contains("--precommit"), "{err}");
        let mut coverage: Value = read_json(&fixture.at("operator/coverage.json")).unwrap();
        coverage["sealing"] = json!(false);
        fs::write(
            fixture.at("operator/coverage.json"),
            serde_json::to_vec(&coverage).unwrap(),
        )
        .unwrap();
        let err = verify_live_publication(&fixture.root, &fixture.pins(), &test_publication())
            .unwrap_err()
            .to_string();
        assert!(err.contains("sealing schema-v5"), "{err}");
    }

    #[test]
    fn current_ranked_admission_refuses_signed_legacy_missing_and_mixed_targeting() {
        // The base fixture discloses partial direct coverage (1 of 2) beside a complete
        // broad panel. Check the same gate under v6.
        for mode in [
            "legacy",
            "v4",
            "missing",
            "mixed",
            "incomplete",
            "detached",
            "broad_incomplete",
            "stale",
            "claims_passed",
            "dev_not_passed",
            "public_blind",
            "public_blind_incomplete",
        ] {
            let fixture = Fixture::new();
            let mut coverage: Value = read_json(&fixture.at("operator/coverage.json")).unwrap();
            if matches!(mode, "public_blind" | "public_blind_incomplete") {
                coverage["precommit_schema"] = json!(PRECOMMIT_SCHEMA_V6);
                coverage["schema"] = json!(super::super::seal::SEAL_COVERAGE_SCHEMA_V3);
                coverage["clean_room"] = json!("public_dev_only");
                coverage["clean_room_attestation_sha256"] = Value::Null;
                coverage["dev_clean_room_comparison_sha256"] = json!(d(110));
            }
            match mode {
                "legacy" => coverage["precommit_schema"] = json!("identitybench.v6.precommit.v3"),
                "v4" => coverage["precommit_schema"] = json!("identitybench.v6.precommit.v4"),
                "broad_incomplete" | "public_blind_incomplete" => {
                    coverage["obligation_panel"]["covered"] = json!(1);
                    coverage["obligation_panel"]["complete"] = json!(false);
                }
                "stale" => coverage["independent_targeting"]["evidence_current"] = json!(false),
                "claims_passed" => coverage["direct_obligations"]["scope"] = json!("passed"),
                "dev_not_passed" => {
                    coverage["direct_obligations"]["dev"]["status"] = json!("not_assessed")
                }
                "missing" => {
                    coverage
                        .as_object_mut()
                        .unwrap()
                        .remove("independent_targeting");
                }
                "mixed" => {
                    coverage["independent_targeting"]["target_contract_sha256"] =
                        json!("0".repeat(64))
                }
                "incomplete" => coverage["independent_targeting"]["covered"] = json!(0),
                "detached" => coverage["precommit_sha256"] = json!("0".repeat(64)),
                "public_blind" => {}
                _ => unreachable!(),
            }
            let bytes = serde_json::to_vec(&coverage).unwrap();
            fs::write(fixture.at("operator/coverage.json"), &bytes).unwrap();
            let signed: SignedSeal = read_json(&fixture.at("operator/seal.json")).unwrap();
            let mut payload = signed.payload;
            payload.coverage_sha256 = protocol::digest(&bytes);
            let mut expected: SealExpectations =
                read_json(&fixture.at("operator/expectations.json")).unwrap();
            expected.payload_sha256 = att::payload_sha256(&att::canonical_seal(&payload).unwrap());
            fs::write(
                fixture.at("operator/expectations.json"),
                serde_json::to_vec(&expected).unwrap(),
            )
            .unwrap();
            fs::write(
                fixture.at("operator/seal.json"),
                serde_json::to_vec(
                    &att::sign_seal(payload, &fixture.at("operator/test-only-seed")).unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
            assert_eq!(
                load_seal(&fixture.root, &fixture.pins()).is_ok(),
                mode == "public_blind",
                "{mode}"
            );
        }
        let fixture = Fixture::new();
        load_seal(&fixture.root, &fixture.pins())
            .expect("complete broad panel with incomplete but disclosed direct counts");
        let mut pins = fixture.pins();
        pins.seal_coverage = None;
        assert!(load_seal(&fixture.root, &pins).is_err());
    }

    /// Rewrite the fixture's coverage and re-sign the seal and expectations over it.
    fn resign_coverage(fixture: &Fixture, coverage: &Value) {
        let bytes = serde_json::to_vec(coverage).unwrap();
        fs::write(fixture.at("operator/coverage.json"), &bytes).unwrap();
        let signed: SignedSeal = read_json(&fixture.at("operator/seal.json")).unwrap();
        let mut payload = signed.payload;
        payload.coverage_sha256 = protocol::digest(&bytes);
        let mut expected: SealExpectations =
            read_json(&fixture.at("operator/expectations.json")).unwrap();
        expected.payload_sha256 = att::payload_sha256(&att::canonical_seal(&payload).unwrap());
        fs::write(
            fixture.at("operator/expectations.json"),
            serde_json::to_vec(&expected).unwrap(),
        )
        .unwrap();
        fs::write(
            fixture.at("operator/seal.json"),
            serde_json::to_vec(
                &att::sign_seal(payload, &fixture.at("operator/test-only-seed")).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
    }

    /// A schema-v6 coverage record whose public Dev audit the owner certified (amendment 2026-12-10).
    fn certified_coverage(fixture: &Fixture) -> Value {
        let mut coverage: Value = read_json(&fixture.at("operator/coverage.json")).unwrap();
        coverage["precommit_schema"] = json!(PRECOMMIT_SCHEMA_V6);
        coverage["schema"] = json!(super::super::seal::SEAL_COVERAGE_SCHEMA_V3);
        coverage["clean_room"] = json!("public_dev_only");
        coverage["clean_room_attestation_sha256"] = Value::Null;
        coverage["dev_clean_room_comparison_sha256"] = json!(d(110));
        coverage["audit_session_registry_head"] = json!(d(111));
        coverage["public_audit"] = json!({"status":"owner_certified",
            "replaces_condition":"public_dev_outright_12_of_12","certification_sha256":d(112),
            "date_utc":"2026-12-10","comparison_sha256":d(110),"comparison_driver_sha256":d(113),
            "registry_head":d(111),"comparison_passed":false,"companies":12,
            "companies_outright":1,"sessions":8,"sessions_locked":3,"findings_blocking":19});
        coverage
    }

    #[test]
    fn an_owner_certified_public_audit_is_admitted_only_as_a_bound_v6_disclosure() {
        for mode in [
            "certified",
            "passed",
            "other_comparison",
            "other_registry",
            "unknown_field",
            "v5",
        ] {
            let fixture = Fixture::new();
            let mut coverage = certified_coverage(&fixture);
            match mode {
                "certified" => {}
                "passed" => coverage["public_audit"]["comparison_passed"] = json!(true),
                "other_comparison" => coverage["public_audit"]["comparison_sha256"] = json!(d(120)),
                "other_registry" => coverage["public_audit"]["registry_head"] = json!(d(121)),
                "unknown_field" => coverage["public_audit"]["note"] = json!("certified"),
                "v5" => {
                    coverage["precommit_schema"] = json!(PRECOMMIT_SCHEMA_V5);
                    coverage["schema"] = json!(super::super::seal::SEAL_COVERAGE_SCHEMA);
                }
                _ => unreachable!(),
            }
            resign_coverage(&fixture, &coverage);
            assert_eq!(
                load_seal(&fixture.root, &fixture.pins()).is_ok(),
                mode == "certified",
                "{mode}"
            );
        }
        // Without the field, behaviour and the build identity are as before.
        let fixture = Fixture::new();
        let (signed, _) = load_seal(&fixture.root, &fixture.pins()).unwrap();
        assert!(
            seal_build(&fixture.root, &fixture.pins(), &signed)
                .unwrap()
                .public_audit
                .is_none()
        );
    }

    /// Every admission and every standings entry on an owner-certified seal shows the certification.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_owner_certified_seal_shows_its_public_audit_on_admission_and_every_entry() {
        let fixture = Fixture::new();
        let coverage = certified_coverage(&fixture);
        resign_coverage(&fixture, &coverage);
        fixture
            .register("run-a", "fixture-model-a", "registry", &[], true)
            .await;
        let receipt: Value =
            read_json(&fixture.at("run-a/registration/admission-receipt.json")).unwrap();
        assert_eq!(receipt["public_audit"], coverage["public_audit"]);
        let standings = fixture.standings(&["run-a"], false);
        assert_eq!(standings["public_audit"], coverage["public_audit"]);
        let entry = &standings["entries"][0];
        assert_eq!(entry["run_admission_verified"], true, "{entry}");
        assert_eq!(entry["public_audit"]["status"], "owner_certified");
        assert_eq!(entry["public_audit"]["companies_outright"], 1);
        assert_eq!(entry["public_audit"]["findings_blocking"], 19);

        // A registration whose receipt omits the seal's disclosure is not admitted.
        let (signed, verified) = load_seal(&fixture.root, &fixture.pins()).unwrap();
        let mut baseline = seal_build(&fixture.root, &fixture.pins(), &signed).unwrap();
        let fingerprint: Value =
            read_json(&fixture.at("run-a/registration/fingerprint.json")).unwrap();
        let key = read_public_pin(&fixture.at("operator/public-key")).unwrap();
        assert!(
            verify_registration(
                &fixture.at("run-a"),
                &verified,
                &baseline,
                &key,
                &fingerprint
            )
            .is_ok()
        );
        baseline.public_audit = None;
        let error = verify_registration(
            &fixture.at("run-a"),
            &verified,
            &baseline,
            &key,
            &fingerprint,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("public audit disclosure"), "{error}");
    }

    /// A coverage record under all three owner certifications (amendment 2026-12-10): the
    /// precommit projection names the Dev direct gate alone.
    fn three_certified_coverage(fixture: &Fixture) -> Value {
        let mut coverage = certified_coverage(fixture);
        coverage["audit_pack_sha256"] = json!(d(130));
        coverage["productions_sha256"] = json!(d(131));
        coverage["audit_production_index_sha256"] = json!(d(132));
        let precommit = coverage["direct_obligations"]["precommit"]
            .as_object_mut()
            .unwrap();
        precommit.remove("v6_lite");
        precommit.remove("v6_deep");
        coverage["calibration"] = json!({"status":"owner_certified",
            "replaces_condition":"release_calibration_panel_108_slots","certification_sha256":d(133),
            "date_utc":"2026-12-10","panels":[{"panel_id":"v6cal-r4","manifest_sha256":d(134),
                "preregistration_sha256":d(135)}]});
        let tier = |pack: u8, productions: u8, index: u8, panel: &str| {
            let mut tier = json!({"plan_sha256":d(136),"audit_pack_sha256":d(pack),
                "productions_sha256":d(productions),"audit_production_index_sha256":d(index),
                "audit_summary_sha256":d(137),"replay":"passed","derive_evidence_sha256":d(138),
                "proof_panel":panel});
            if panel == "passed" {
                tier["proof_panel_audit_sha256"] = json!(d(139));
            }
            tier
        };
        coverage["private_evidence"] = json!({"status":"owner_certified",
            "replaces_condition":"private_tier_pre_draw_evidence","certification_sha256":d(140),
            "date_utc":"2026-12-10","lane":"prospective-r4","lane_driver_sha256":d(141),
            "lane_source_manifest_sha256":d(142),"audit_draw_ledger_sha256":d(143),
            "v6_lite":tier(130, 131, 132, "passed"),"v6_deep":tier(144, 145, 146, "failed"),
            "prior_lanes":[]});
        coverage
    }

    #[test]
    fn owner_certified_calibration_and_private_evidence_are_admitted_only_as_bound_disclosures() {
        for mode in [
            "certified",
            "other_corpus",
            "other_productions",
            "private_projection",
            "no_public_audit",
            "calibration_unknown_field",
            "calibration_status",
            "private_outcome",
            "stale_contract",
        ] {
            let fixture = Fixture::new();
            let mut coverage = three_certified_coverage(&fixture);
            match mode {
                "certified" => {}
                "other_corpus" => coverage["audit_pack_sha256"] = json!(d(144)),
                "other_productions" => coverage["productions_sha256"] = json!(d(145)),
                "private_projection" => {
                    coverage["direct_obligations"]["precommit"]["v6_lite"] =
                        coverage["direct_obligations"]["precommit"]["dev"].clone()
                }
                "no_public_audit" => {
                    coverage.as_object_mut().unwrap().remove("public_audit");
                }
                "calibration_unknown_field" => coverage["calibration"]["note"] = json!("x"),
                "calibration_status" => coverage["calibration"]["status"] = json!("passed"),
                "private_outcome" => {
                    coverage["private_evidence"]["v6_deep"]["proof_panel"] = json!("skipped")
                }
                "stale_contract" => {
                    coverage["direct_obligations"]["precommit"]["dev"]["target_contract_sha256"] =
                        json!(d(147))
                }
                _ => unreachable!(),
            }
            resign_coverage(&fixture, &coverage);
            assert_eq!(
                load_seal(&fixture.root, &fixture.pins()).is_ok(),
                mode == "certified",
                "{mode}"
            );
        }
        // Without the private evidence disclosure, the private-tier projection is required.
        let fixture = Fixture::new();
        let mut coverage = three_certified_coverage(&fixture);
        coverage.as_object_mut().unwrap().remove("private_evidence");
        resign_coverage(&fixture, &coverage);
        assert!(load_seal(&fixture.root, &fixture.pins()).is_err());
    }

    /// Admission and every standings entry show all three owner certifications.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_owner_certified_seal_shows_its_calibration_and_private_evidence_on_every_entry() {
        let fixture = Fixture::new();
        let coverage = three_certified_coverage(&fixture);
        resign_coverage(&fixture, &coverage);
        fixture
            .register("run-a", "fixture-model-a", "registry", &[], true)
            .await;
        let receipt: Value =
            read_json(&fixture.at("run-a/registration/admission-receipt.json")).unwrap();
        for field in ["public_audit", "calibration", "private_evidence"] {
            assert_eq!(receipt[field], coverage[field], "{field}");
        }
        let standings = fixture.standings(&["run-a"], false);
        let entry = &standings["entries"][0];
        assert_eq!(entry["run_admission_verified"], true, "{entry}");
        for field in ["public_audit", "calibration", "private_evidence"] {
            assert_eq!(standings[field], coverage[field], "{field}");
            assert_eq!(entry[field]["status"], "owner_certified", "{field}");
        }
        let (signed, verified) = load_seal(&fixture.root, &fixture.pins()).unwrap();
        let mut baseline = seal_build(&fixture.root, &fixture.pins(), &signed).unwrap();
        let fingerprint: Value =
            read_json(&fixture.at("run-a/registration/fingerprint.json")).unwrap();
        let key = read_public_pin(&fixture.at("operator/public-key")).unwrap();
        baseline.private_evidence = None;
        let error = verify_registration(
            &fixture.at("run-a"),
            &verified,
            &baseline,
            &key,
            &fingerprint,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("owner certification disclosures"), "{error}");
    }

    /// A slot the tier ledger already records as scored is never dispatched again: removing
    /// its directory between invocations must not buy a fresh attempt.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_scored_slot_whose_directory_was_removed_is_not_run_again() {
        let fixture = Fixture::new();
        fixture
            .register("run-a", "fixture-model-a", "registry", &[], true)
            .await;
        let slice = |resume: bool, max_companies: Option<usize>| {
            run_tier(
                &fixture.root,
                &fixture.exe,
                RunTierArgs {
                    run: fixture.at("run-a"),
                    pins: fixture.pins(),
                    publication: test_publication(),
                    run_public_key_file: fixture.at("operator/public-key"),
                    jobs: 1,
                    max_companies,
                    resume,
                },
            )
        };
        let (report, code) = slice(false, Some(1)).await.unwrap();
        assert_eq!((report["state"].as_str(), code), (Some("in_progress"), 6));
        let slot = fixture.at("run-a").join("slots/001");
        assert!(slot.join("summary.json").exists());
        fs::remove_dir_all(&slot).unwrap();

        let (report, code) = slice(true, None).await.unwrap();
        assert_eq!(
            (report["state"].as_str(), code),
            (Some("halted"), 5),
            "{report}"
        );
        assert!(!slot.exists(), "the scored slot was dispatched again");
        let rows = ledger_rows(&fixture.at("run-a")).unwrap();
        let starts = |action: &str| {
            rows.iter()
                .filter(|row| {
                    row["event"] == "slot_started" && row["ordinal"] == 1 && row["action"] == action
                })
                .count()
        };
        assert_eq!((starts("start"), starts("unknown_state")), (1, 1));
    }

    /// Standings and `bundle` require every `slot_scored` row to name its slot's current
    /// commitment. A resumed run records a kept slot again with the same digest and passes; a
    /// second row with another digest, or a slot directory swapped after scoring, is refused
    /// even under a valid operator signature.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slot_scored_again_or_swapped_after_its_ledger_row_is_refused() {
        let fixture = Fixture::new();
        fixture
            .register("run-a", "fixture-model-a", "registry", &[], true)
            .await;
        fixture
            .register("run-b", "fixture-model-b", "registry", &[], true)
            .await;
        let run = fixture.at("run-a");
        let slice = |resume: bool, max_companies: Option<usize>| {
            run_tier(
                &fixture.root,
                &fixture.exe,
                RunTierArgs {
                    run: fixture.at("run-a"),
                    pins: fixture.pins(),
                    publication: test_publication(),
                    run_public_key_file: fixture.at("operator/public-key"),
                    jobs: 1,
                    max_companies,
                    resume,
                },
            )
        };
        let (report, code) = slice(false, Some(1)).await.unwrap();
        assert_eq!((report["state"].as_str(), code), (Some("in_progress"), 6));
        let (report, code) = slice(true, None).await.unwrap();
        assert_eq!((report["state"].as_str(), code), (Some("complete"), 0));
        let (report, code) = fixture.run("run-b").await;
        assert_eq!((report["state"].as_str(), code), (Some("complete"), 0));
        // The resume recorded the kept first slot again, under the same digest.
        let rows = ledger_rows(&run).unwrap();
        let first: Vec<_> = rows
            .iter()
            .filter(|row| row["event"] == "slot_scored" && row["ordinal"] == 1)
            .collect();
        assert_eq!(first.len(), 2);
        assert_eq!(
            first[0]["withheld_bundle_sha256"],
            first[1]["withheld_bundle_sha256"]
        );
        fixture.sign_entry("run-a");
        let honest = fixture.standings(&["run-a"], false);
        assert!(
            honest["entries"][0]["unranked_reason"].is_null(),
            "{honest}"
        );

        let resign = || {
            let mut payload: EntryCommitmentPayload =
                read_json(&run.join("entry-payload.json")).unwrap();
            payload.entry_bundle_sha256 = commit_entry(&run).unwrap().withheld_bundle_sha256;
            let signed = att::sign_entry(payload, &fixture.at("operator/test-only-seed")).unwrap();
            fs::write(run.join("entry.json"), serde_json::to_vec(&signed).unwrap()).unwrap();
        };
        let refused = |what: &str| {
            let error = bundle(&run).unwrap_err().to_string();
            assert!(
                error.contains("scored again or replaced"),
                "{what}: {error}"
            );
            resign();
            let standings = fixture.standings(&["run-a"], false);
            assert_eq!(
                standings["entries"][0]["unranked_reason"], "slot_rescored_or_replaced",
                "{what}: {standings}"
            );
        };

        // A second score for slot 1 under another digest.
        let ledger = run.join(LEDGER);
        let original = fs::read(&ledger).unwrap();
        let mut rescored = original.clone();
        rescored.extend_from_slice(
            format!(
                "{}\n",
                json!({"event":"slot_scored","ordinal":1,"withheld_bundle_sha256":"0".repeat(64)})
            )
            .as_bytes(),
        );
        fs::write(&ledger, &rescored).unwrap();
        refused("second slot_scored row");
        fs::write(&ledger, &original).unwrap();

        // Slot 1 swapped, after scoring, for another complete run's slot 1.
        let slot = run.join("slots/001");
        fs::rename(&slot, fixture.at("aside-slot-001")).unwrap();
        copy_dir(&fixture.at("run-b").join("slots/001"), &slot);
        refused("swapped slot directory");
    }

    fn copy_dir(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_verified_fixture_entry_is_ranked_and_a_local_anchor_or_second_registration_is_not() {
        let fixture = Fixture::new();
        fixture
            .register("run-a", "fixture-model-a", "registry", &[], true)
            .await;
        fixture
            .register("run-b", "fixture-model-b", "registry", &[], false)
            .await;
        for run in ["run-a", "run-b"] {
            let (report, code) = fixture.run(run).await;
            assert_eq!((report["state"].as_str(), code), (Some("complete"), 0));
            fixture.sign_entry(run);
        }

        // The externally anchored fixture entry is officially ranked; the local-only one never
        // is, whatever its position. Pricing is attached to every verified row after ranking.
        let priced = fixture.standings(&["run-b", "run-a"], true);
        let (b, a) = (&priced["entries"][0], &priced["entries"][1]);
        assert_eq!(a["transport_class"], preflight::TEST_FIXTURE_CLASS);
        assert_eq!(a["anchor"], "external");
        assert_eq!(a["anchor_receipt_verification"], ANCHOR_RECEIPT_CHECK);
        assert_eq!(a["outcomes_independently_verified"], true);
        assert!(a["unranked_reason"].is_null(), "{a}");
        assert_eq!(a["official_rank"], 1);
        assert_eq!(b["outcomes_independently_verified"], true);
        assert_eq!(b["unranked_reason"], "anchor_local_only");
        assert!(b["official_rank"].is_null());
        assert!(b["diagnostic_position"].is_u64());
        for row in [a, b] {
            assert_eq!(
                row["usage"]["pricing_sha256"],
                protocol::digest(PRICING.as_bytes())
            );
            assert!(row["usage"]["models"].is_array(), "{row}");
            assert!(row["usage"].get("official_rank").is_none());
        }

        // A second registration of the same seal, model, effort and transport made through a
        // fresh registry directory, voided on its first slot, still counts: the first entry
        // loses its rank, and the void one stays void.
        fixture
            .register(
                "run-d",
                "fixture-model-a",
                "registry-2",
                &["1=timeout"],
                true,
            )
            .await;
        let (void, code) = fixture.run("run-d").await;
        assert_eq!((void["state"].as_str(), code), (Some("void"), 3));
        let duplicated = fixture.standings(&["run-a", "run-d"], false);
        let (a, void) = (&duplicated["entries"][0], &duplicated["entries"][1]);
        assert_eq!(a["unranked_reason"], "duplicate_registration");
        assert!(a["official_rank"].is_null());
        assert_eq!(void["unranked_reason"], "run_void");
        assert_eq!(void["run_admission_verified"], true);
        assert_eq!(
            a["registration_key_sha256"],
            void["registration_key_sha256"]
        );
        assert!(
            duplicated["registration_scope"]
                .as_str()
                .unwrap()
                .contains("void or incomplete")
        );
    }

    /// Admission evidence is recomputed offline: a receipt whose kept evidence was edited (and
    /// its digest with it) is refused, and a process-boundary receipt stands only with the
    /// retained probe pin of exactly its fingerprint, binary, specification and receipt.
    #[tokio::test(flavor = "multi_thread")]
    async fn admission_evidence_is_recomputed_offline() {
        let fixture = Fixture::new();
        fixture
            .register("run-a", "fixture-model-a", "registry", &[], true)
            .await;
        let registration = fixture.at("run-a/registration");
        let (_, seal) = load_seal(&fixture.root, &fixture.pins()).unwrap();
        let receipt = json_file(&registration.join("admission-receipt.json")).unwrap();
        let conditions: Vec<Condition> =
            serde_json::from_value(receipt["conditions"].clone()).unwrap();
        let payload: RunAdmissionPayload =
            read_json(&registration.join("admission-payload.json")).unwrap();
        let fingerprint = json_file(&registration.join("fingerprint.json")).unwrap();
        let launch: Launch = read_json(&registration.join("launch.json")).unwrap();
        let slots = fs::read(registration.join("slots.json")).unwrap();
        let recheck = |receipt: &Value,
                       conditions: &[Condition],
                       class: &str,
                       payload: &RunAdmissionPayload,
                       fingerprint: &Value,
                       dir: &Path| {
            recheck_evidence(
                dir,
                &seal,
                receipt,
                conditions,
                class,
                payload,
                fingerprint,
                &launch,
                &slots,
                24,
            )
        };
        let fixture_class = preflight::TEST_FIXTURE_CLASS;
        recheck(
            &receipt,
            &conditions,
            fixture_class,
            &payload,
            &fingerprint,
            &registration,
        )
        .unwrap();
        // Edited evidence with a matching digest (a re-signed receipt) does not recompute.
        let forge = |id: &str, field: &str, value: Value| {
            let mut forged = receipt.clone();
            forged["evidence"][id][field] = value;
            let conditions: Vec<Condition> = conditions
                .iter()
                .map(|c| {
                    if c.id == id {
                        Condition::of(id, &Ok(forged["evidence"][id].clone()))
                    } else {
                        c.clone()
                    }
                })
                .collect();
            (forged, conditions)
        };
        for (id, field, value) in [
            ("run_digests", "binary_sha256", json!(d(40))),
            ("sealed_pack", "companies", json!(72)),
            ("slots_cover_pack", "slots_sha256", json!(d(41))),
            (
                "single_registration",
                "registration_key_sha256",
                json!(d(42)),
            ),
            ("spec_matches_seal", "spec_sha256", json!(d(43))),
        ] {
            let (forged, forged_conditions) = forge(id, field, value);
            let error = recheck(
                &forged,
                &forged_conditions,
                fixture_class,
                &payload,
                &fingerprint,
                &registration,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains(id), "{id}: {error}");
        }
        // Evidence whose digest was not updated with it is refused before anything else.
        let mut stale = receipt.clone();
        stale["evidence"]["run_nonce"]["run_nonce"] = json!(d(44));
        let error = recheck(
            &stale,
            &conditions,
            fixture_class,
            &payload,
            &fingerprint,
            &registration,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("reproduce its digest"), "{error}");

        // A process-boundary receipt: the probe pin must be retained and be for exactly this
        // fingerprint, binary, sealed specification and signed probe receipt.
        let boundary = json!({"transport_class":"process_boundary","cli":"claude_cli","model":"m",
            "effort":"high","boundary_sha256":d(50)});
        let pin = json!({"schema":process_probe::PROCESS_PROBE_PIN_SCHEMA,
            "base_adapter_sha256":run::run_fingerprint_sha256(&boundary),"binary_sha256":payload.binary_sha256,
            "spec_sha256":seal.spec_sha256(),"transport_canaries_passed":true,"boundary_sha256":d(50),
            "dispatch_reservation_sha256":d(51),"probe_receipt_sha256":d(52)});
        let mut pinned = receipt.clone();
        pinned["evidence"]["probe_pin"] = pin.clone();
        let mut pinned_conditions = conditions.clone();
        for condition in &mut pinned_conditions {
            if condition.id == "probe_pin" {
                *condition = Condition::of("probe_pin", &Ok(pin.clone()));
            }
        }
        let mut boundary_payload = payload.clone();
        boundary_payload.probe_receipt_sha256 = d(52);
        let dir = tempfile::tempdir().unwrap();
        let failures = |payload: &RunAdmissionPayload, fingerprint: &Value| {
            recheck(
                &pinned,
                &pinned_conditions,
                PROCESS_BOUNDARY_CLASS,
                payload,
                fingerprint,
                dir.path(),
            )
            .unwrap_err()
            .to_string()
        };
        assert!(failures(&boundary_payload, &boundary).contains("probe_pin"));
        fs::write(dir.path().join("probe-pin.json"), pin.to_string()).unwrap();
        assert!(!failures(&boundary_payload, &boundary).contains("probe_pin"));
        let mut other = boundary.clone();
        other["model"] = json!("n");
        assert!(failures(&boundary_payload, &other).contains("probe_pin"));
        assert!(failures(&payload, &boundary).contains("probe_pin"));
        // A class without a vendor process holds no pin at all.
        let error = recheck(
            &receipt,
            &conditions,
            fixture_class,
            &payload,
            &fingerprint,
            dir.path(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("probe_pin"), "{error}");
    }
}
