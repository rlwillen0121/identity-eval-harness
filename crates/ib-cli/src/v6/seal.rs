//! Seal pipeline for a generator-form private pack: precommit, void, materialize and build.
//! Every command is offline. The beacon round and the timestamp authority's certificate
//! arrive as files, and no model, provider or relay is contacted. A record marked
//! `sealing: false` is a rehearsal: nothing here signs, seals or ranks its output.
use super::super::paths::resolve;
use super::{
    audit_pack,
    coverage::{self as matrix, CoverageReceipts},
    custody::{self, Tier, TierEvidence},
    direct_dev,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::{Args, Subcommand};
use ib_v6::{
    attestation::{self, CoverageCounts, SealExpectations, SealPayload, SignedSeal},
    companies, coverage,
    dev::PublicWorkbench,
    gates::{
        self,
        beacon::{self, BeaconRecord, Randomness},
        domain_design::{PublicTierPlan, validate_plan},
        operator::{
            CALIBRATION_OWNER_CERTIFIED, CalibrationCertification, CertifiedCalibrationPanel,
            CertifiedPriorPrivateLane, CertifiedPrivateTier, DIRECT_DISCLOSURE_SCOPE,
            DirectAuditCommitment, DirectDevCommitment, DirectDisclosure, DirectObligations,
            LedgerEntry, LedgerPrecommit, OWNER_AUDIT_CERTIFICATION_SCHEMA,
            OWNER_CALIBRATION_CERTIFICATION_SCHEMA, OWNER_PRIVATE_EVIDENCE_CERTIFICATION_SCHEMA,
            PRECOMMIT_LEDGER_SCHEMA, PRECOMMIT_SCHEMA, PRECOMMIT_SCHEMA_V4, PRECOMMIT_SCHEMA_V5,
            PRECOMMIT_SCHEMA_V6, PRECOMMIT_VOID_SCHEMA, PRIVATE_EVIDENCE_OWNER_CERTIFIED,
            PUBLIC_AUDIT_OWNER_CERTIFIED, PrecommitLedger, PrecommitReceipt, PrecommitRecord,
            PrecommitTiers, PriorAuditProjection, PrivateEvidenceCertification, PrivateTierGate,
            PublicAuditCertification, REHEARSAL_NO_CLEAN_ROOM, REPLACED_PUBLIC_DEV_CONDITION,
            ReexecutionPath, TierCommitment, VoidRecord, utc_date_valid,
        },
        pack,
    },
    protocol,
    workbench::Backend,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroize;

pub(super) const BUILD_RECEIPT_SCHEMA: &str = "identitybench.v6.build-receipt.v1";
/// Version 2 (precommit schema v5, operator ruling 2026-12-05): `direct_obligations` states
/// the drawn tier's direct counts under `scope: "disclosure"` beside the Dev hard gate and
/// the precommitted projection, and `obligation_panel` the complete broad panel the tier
/// passed. Version 1 records (precommit schema v4) keep their meaning and stay verifiable.
pub(super) const SEAL_COVERAGE_SCHEMA_V3: &str = "identitybench.v6.seal-coverage.v3";
pub(super) const SEAL_COVERAGE_SCHEMA: &str = "identitybench.v6.seal-coverage.v2";
pub(super) const SEAL_COVERAGE_SCHEMA_V1: &str = "identitybench.v6.seal-coverage.v1";
pub(super) const REHEARSAL_SEAL_SCHEMA: &str = "identitybench.v6.rehearsal-seal.v1";
/// Generator contract: `ranked KEY PRECOMMIT BEACON_RECORD OUT` creates OUT holding
/// exactly these regular files, in this (byte) order: the private draw ledger, and per
/// tier the pack and its per-company production index
/// (`identitybench.v6.production-index.v1`). The build receipt pins each by digest.
pub(super) const GENERATOR_OUTPUTS: [&str; 5] = [
    "draw-ledger.json",
    "v6_deep.json",
    "v6_deep.production-index.json",
    "v6_lite.json",
    "v6_lite.production-index.json",
];
const DRAW_LEDGER: &str = "draw-ledger.json";
const SPEC_PATH: &str = "SPEC-v6.md";
/// Sources that define the typed operator pack. Their pinned digests are the schema digest.
pub(super) const PACK_SCHEMA_SOURCES: [&str; 7] = [
    "crates/ib-v6/src/gates.rs",
    "crates/ib-cli/src/v6/audit_pack.rs",
    "crates/ib-v6/src/companies.rs",
    "crates/ib-v6/src/companies/domain_profile.rs",
    "crates/ib-v6/src/resources.rs",
    "crates/ib-v6/src/workbench.rs",
    "crates/ib-v6/src/workforce.rs",
];

#[derive(Debug, Args)]
pub struct SealArgs {
    /// Owner-only JSON manifest with schema identitybench.v6.prospective-audit-replay.v2,
    /// registry, custody, custody_sha256 and a dev object naming sessions, locks,
    /// comparison and optional adjudication.
    /// Relative paths resolve beside the manifest. Required for real precommit, materialize and build.
    #[arg(long, global = true)]
    audit_replay_input: Option<PathBuf>,
    /// Independently obtained 32-byte admission key, required for direct endpoint sessions.
    #[arg(long, global = true, requires = "audit_replay_input")]
    audit_operator_public_key_file: Option<PathBuf>,
    /// Owner certification of the public Dev references (amendment 2026-12-10): JSON with schema
    /// identitybench.v6.owner-audit-certification.v1, replaces_condition, comparison_sha256,
    /// comparison_driver_sha256, registry_head, date_utc and statement. Owner certification over
    /// the cumulative audit record then replaces the per-campaign outright condition: the final
    /// Dev comparison and registry named in --audit-replay-input are bound by digest and published
    /// unchanged, not re-executed, and their verdict and counts are bound into the record.
    /// Without it, the comparison must pass as before.
    #[arg(long, global = true, requires = "audit_replay_input")]
    owner_audit_certification: Option<PathBuf>,
    /// Owner certification of the private-tier pre-draw evidence (amendment 2026-12-10): JSON
    /// with schema identitybench.v6.owner-private-evidence-certification.v1, replaces_condition,
    /// date_utc, statement, lane, lane_driver_sha256, lane_source_manifest_sha256,
    /// audit_draw_ledger_sha256, v6_lite, v6_deep and prior_lanes. It stands in for the custody
    /// record, the private tiers' proof-panel evidence and their coverage matrices. The
    /// precommit, its timestamp, the beacon draw, the materialization, the ranked replay of the
    /// drawn companies and the signed seal remain required.
    #[arg(long, global = true, requires = "owner_audit_certification")]
    owner_private_evidence_certification: Option<PathBuf>,
    #[command(subcommand)]
    pub command: SealCommand,
}
#[derive(Debug, Subcommand)]
pub enum SealCommand {
    /// Write the one precommit record for both ranked tiers. Publishing it and obtaining
    /// its timestamp are separate operator steps.
    Precommit(Box<PrecommitArgs>),
    /// Write the public void record of a sealing precommit that will never be sealed.
    Void(VoidArgs),
    /// After the round, run the pinned generator twice and keep its output only when
    /// both runs are byte-identical.
    Materialize(MaterializeArgs),
    /// Compute one tier's seal from the materialized pack, its audit, the precommit and
    /// the verified beacon, then sign it. A rehearsal is written unsigned.
    Build(Box<BuildArgs>),
}
#[derive(Debug, Args)]
#[command(group(
    clap::ArgGroup::new("release_calibration")
        .args(["release_calibration_input", "owner_calibration_certification"])
))]
pub struct PrecommitArgs {
    /// New file for the canonical precommit record.
    #[arg(long)]
    out: PathBuf,
    /// drand quicknet round whose randomness will drive the ranked draw.
    #[arg(long)]
    round: u64,
    /// Write a non-sealing record. Required for a round that is not far enough ahead.
    #[arg(long)]
    rehearsal: bool,
    /// Public precommit ledger to list the record in. Required for a sealing record.
    #[arg(long)]
    ledger: Option<PathBuf>,
    /// Voided predecessor records this one supersedes, in ledger order.
    #[arg(long)]
    supersedes: Vec<PathBuf>,
    /// Release calibration input to verify before committing a prospective ranked seal.
    #[arg(long, requires = "release_review")]
    release_calibration_input: Option<PathBuf>,
    /// Owner certification of the release calibration evidence (amendment 2026-12-10): JSON
    /// with schema identitybench.v6.owner-calibration-certification.v1, replaces_condition,
    /// date_utc, statement and the prior registered panels it covers. Used instead of
    /// --release-calibration-input; the --release-review receipt names its digest.
    #[arg(long, requires = "release_review")]
    owner_calibration_certification: Option<PathBuf>,
    /// Operator-provided review receipt binding all five release review lanes.
    #[arg(long, requires = "release_calibration")]
    release_review: Option<PathBuf>,
    #[arg(long)]
    source_manifest: PathBuf,
    #[arg(long)]
    source_manifest_sha256: String,
    /// Directory holding exactly the generator bundle files.
    #[arg(long)]
    generator_bundle: PathBuf,
    #[arg(long)]
    generator_binary: PathBuf,
    /// Owner-only stream key outside the repository. Only its commitment is recorded.
    #[arg(long)]
    key_file: PathBuf,
    #[arg(long)]
    lite_plan: PathBuf,
    #[arg(long)]
    lite_audit_pack: PathBuf,
    #[arg(long)]
    lite_audit_summary: PathBuf,
    #[arg(long)]
    deep_plan: PathBuf,
    #[arg(long)]
    deep_audit_pack: PathBuf,
    #[arg(long)]
    deep_audit_summary: PathBuf,
    /// Committed reachable-production manifest of the Lite audit corpus, as custody pins it.
    /// The corpus must reach exactly these productions by the generator's production index,
    /// `v6_lite.production-index.json` beside `--lite-audit-pack`.
    #[arg(long)]
    lite_productions: PathBuf,
    #[arg(long)]
    deep_productions: PathBuf,
    /// Historical or rehearsal Lite comparison. Omit for a public-only precommit.
    #[arg(long)]
    lite_clean_room_comparison: Option<PathBuf>,
    /// Historical or rehearsal Deep comparison. Omit for a public-only precommit.
    #[arg(long)]
    deep_clean_room_comparison: Option<PathBuf>,
    /// `comparison.json` of the passed whole-public-Dev `audit compare` under the same
    /// final registry head and driver. Required for a sealing precommit.
    #[arg(long)]
    dev_clean_room_comparison: Option<PathBuf>,
    /// Full recomputed strict direct-obligations report for the 12 public Dev companies.
    /// Required with its digest pin for a sealing precommit.
    #[arg(long, requires = "dev_direct_evidence_sha256")]
    dev_direct_evidence: Option<PathBuf>,
    #[arg(long, requires = "dev_direct_evidence")]
    dev_direct_evidence_sha256: Option<String>,
    /// Digest-bound proof-panel evidence manifest for the Lite audit pack. The precommit
    /// replays it and pins its direct target-contract digest.
    #[arg(long, requires = "lite_proof_panel_evidence_sha256")]
    lite_proof_panel_evidence: Option<PathBuf>,
    #[arg(long, requires = "lite_proof_panel_evidence")]
    lite_proof_panel_evidence_sha256: Option<String>,
    /// Digest-bound proof-panel evidence manifest for the Deep audit pack. The precommit
    /// replays it and pins its direct target-contract digest.
    #[arg(long, requires = "deep_proof_panel_evidence_sha256")]
    deep_proof_panel_evidence: Option<PathBuf>,
    #[arg(long, requires = "deep_proof_panel_evidence")]
    deep_proof_panel_evidence_sha256: Option<String>,
    /// The clean-room audit's session registry, whose head the custody record binds. Every
    /// supplied comparison must cover its registered sessions and expected company roster.
    /// Required whenever a comparison is supplied.
    #[arg(long)]
    audit_session_registry: Option<PathBuf>,
    /// Rehearsal evidence for earlier private audit corpora retained in the registry.
    /// Each descriptor binds a prior pack, its original custody and comparison, and the
    /// successor digest. The public precommit carries only verified digests and counts.
    #[arg(
        long,
        requires = "audit_session_registry",
        value_name = "EVIDENCE_JSON"
    )]
    prior_audit_evidence: Vec<PathBuf>,
    /// Schema-v3 pre-beacon custody record of both audit corpora. Its production-manifest
    /// and production-index digests and audit session registry head are carried into the
    /// record. Omitted only under an owner private evidence certification.
    #[arg(long, requires = "custody_sha256")]
    custody: Option<PathBuf>,
    #[arg(long, requires = "custody")]
    custody_sha256: Option<String>,
    #[arg(long)]
    public_kernel_revision: String,
    #[arg(long)]
    generator_revision: String,
    #[arg(long)]
    replay_revision: String,
    #[arg(long)]
    reference_tool_revision: String,
    #[arg(long)]
    scoring_revision: String,
    /// Companies whose audit-tier proof-panel evidence and public Dev direct evidence are
    /// re-executed concurrently; the record is byte-identical for every value.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=super::proof_panel::MAX_COMPANY_JOBS_ARG))]
    pub(super) jobs: u8,
    /// Operator-local `reexecution-receipt.json` that `v6 coverage` wrote for the Lite audit
    /// corpus with this driver. Every binding is verified against these inputs and the
    /// running driver, and the evidence is not re-executed again; without it, it is.
    #[arg(long, requires = "lite_reexecution_receipt_sha256")]
    pub(super) lite_reexecution_receipt: Option<PathBuf>,
    #[arg(long, requires = "lite_reexecution_receipt")]
    pub(super) lite_reexecution_receipt_sha256: Option<String>,
    /// The same for the Deep audit corpus.
    #[arg(long, requires = "deep_reexecution_receipt_sha256")]
    pub(super) deep_reexecution_receipt: Option<PathBuf>,
    #[arg(long, requires = "deep_reexecution_receipt")]
    pub(super) deep_reexecution_receipt_sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PriorAuditEvidenceInput {
    schema: String,
    pack: PathBuf,
    custody: PathBuf,
    custody_sha256: String,
    productions: PathBuf,
    comparison: PathBuf,
    comparison_sha256: String,
    adjudication: Option<PathBuf>,
    replaced_by_pack_sha256: String,
}
const PRIOR_AUDIT_EVIDENCE_SCHEMA: &str = "identitybench.v6.prior-audit-evidence.v1";
#[derive(Debug, Args)]
pub struct VoidArgs {
    #[arg(long)]
    precommit: PathBuf,
    #[arg(long)]
    precommit_sha256: String,
    /// The gate receipt that failed; only its digest is published.
    #[arg(long)]
    failing_receipt: PathBuf,
    /// Public precommit ledger in which the precommit is listed.
    #[arg(long)]
    ledger: PathBuf,
    /// New file for the void record.
    #[arg(long)]
    out: PathBuf,
}
#[derive(Debug, Args)]
pub struct MaterializeArgs {
    #[arg(long)]
    precommit: PathBuf,
    #[arg(long)]
    precommit_sha256: String,
    /// Required when, and only when, the record is a rehearsal.
    #[arg(long)]
    rehearsal: bool,
    /// A sealing record is drawn only when the ledger admits it and a verified
    /// timestamp over its digest precedes the round. A rehearsal takes none of these.
    #[command(flatten)]
    publication: PublicationArgs,
    #[command(flatten)]
    draw: DrawArgs,
    /// Fresh owner-only directory outside the checkout.
    #[arg(long)]
    out: PathBuf,
}
/// What re-runs the pinned generator: the binary, the stream key and the beacon round.
#[derive(Debug, Args)]
pub struct DrawArgs {
    /// The generator binary whose digest the precommit pins.
    #[arg(long)]
    generator: PathBuf,
    #[arg(long)]
    key_file: PathBuf,
    /// The precommitted round as a drand relay serves it, fetched by the operator.
    #[arg(long)]
    beacon_record: PathBuf,
}
/// Evidence that a sealing precommit was published before its round.
#[derive(Debug, Args)]
pub struct PublicationArgs {
    /// Public precommit ledger.
    #[arg(long)]
    pub(super) ledger: Option<PathBuf>,
    /// Publication receipt carrying the RFC 3161 timestamp token.
    #[arg(long)]
    pub(super) receipt: Option<PathBuf>,
    /// Certificate of the timestamp authority, obtained independently of the receipt.
    #[arg(long)]
    pub(super) tsa_ca: Option<PathBuf>,
    /// Intermediate certificates the token does not carry.
    #[arg(long, requires = "tsa_ca")]
    pub(super) tsa_untrusted: Option<PathBuf>,
    /// Voided predecessor records, in the record's `supersedes` order.
    #[arg(long)]
    pub(super) superseded: Vec<PathBuf>,
    /// The `openssl` executable that verifies the token.
    #[arg(long, default_value = "openssl")]
    pub(super) openssl: PathBuf,
}
#[derive(Debug, Args)]
pub struct BuildArgs {
    #[arg(long, value_parser = ["v6_lite", "v6_deep"])]
    tier: String,
    #[arg(long)]
    precommit: PathBuf,
    #[arg(long)]
    precommit_sha256: String,
    /// Required when, and only when, the record is a rehearsal.
    #[arg(long)]
    rehearsal: bool,
    #[command(flatten)]
    publication: PublicationArgs,
    /// Build re-runs the pinned generator twice itself and seals only its own output.
    #[command(flatten)]
    draw: DrawArgs,
    #[arg(long)]
    source_manifest: PathBuf,
    /// `build-receipt.json` written by `seal materialize`; it must list exactly the
    /// files build draws again.
    #[arg(long)]
    build_receipt: PathBuf,
    /// Private writable custody directory for the redraw when the materialization is read-only.
    /// Defaults to the directory containing the materialization receipt.
    #[arg(long)]
    redraw_scratch_dir: Option<PathBuf>,
    /// This tier's precommitted ID-free plan.
    #[arg(long)]
    plan: PathBuf,
    /// Output of `v6 audit-pack --mode replay` on the materialized pack.
    #[arg(long)]
    audit_dir: PathBuf,
    #[arg(long)]
    audit_summary_sha256: String,
    /// `coverage-matrix.json` written by `v6 coverage` for this pack from the receipts
    /// below. Build recomputes it and accepts only those exact bytes. A rehearsal-mode
    /// build without it and the proof-panel evidence binds the ranked replay summary alone.
    #[arg(long)]
    coverage_matrix: Option<PathBuf>,
    #[command(flatten)]
    receipts: CoverageReceipts,
    /// Historical or rehearsal private-tier audit comparison. Omit for a public-only seal.
    #[arg(long)]
    clean_room_attestation: Option<PathBuf>,
    /// Owner-only operator signing seed outside the repository. Rehearsal builds remain unsigned.
    #[arg(long)]
    private_key_file: Option<PathBuf>,
    /// New file for the aggregate seal coverage record.
    #[arg(long)]
    coverage_out: PathBuf,
    /// New file for the signed seal, or for the unsigned rehearsal seal.
    #[arg(long)]
    out: PathBuf,
    /// Companies verified and re-executed concurrently (audit slots and proof-panel
    /// evidence); the seal and coverage record are byte-identical for every value.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=super::proof_panel::MAX_COMPANY_JOBS_ARG))]
    pub(super) jobs: u8,
}

/// Reads the time of a timestamp token after verifying it against the digest it covers.
pub(super) trait TimeWitness {
    fn token_time(&self, token: &[u8], digest_hex: &str) -> Result<u64>;
}
/// `openssl ts -verify` against an independently supplied authority certificate.
pub(super) struct OpensslTs {
    pub(super) openssl: PathBuf,
    pub(super) ca: PathBuf,
    pub(super) untrusted: Option<PathBuf>,
}
/// `Time stamp:` as `openssl ts -reply -text` prints it: `Dec  3 23:04:12 2026 GMT`.
/// A fraction of a second is dropped, which can only make the token look earlier
/// by less than the one-second granularity of a round time.
fn parse_openssl_time(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let month = 1 + [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|name| Some(*name) == parts.clone().next())?;
    let (_, day, clock, year) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next() != Some("GMT") || parts.next().is_some() {
        return None;
    }
    let number = |text: &str| {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    let days = super::material::civil_days(&format!(
        "{:04}-{month:02}-{:02}",
        number(year)?,
        number(day)?
    ))?;
    let clock = clock.split_once('.').map_or(clock, |(whole, _)| whole);
    let mut seconds = 0;
    let mut fields = 0;
    for (field, limit) in clock.split(':').zip([24, 60, 61]) {
        let value = number(field).filter(|value| field.len() == 2 && *value < limit)?;
        seconds = seconds * 60 + value;
        fields += 1;
    }
    (fields == 3 && clock.split(':').count() == 3)
        .then(|| u64::try_from(days).ok())
        .flatten()
        .map(|days| days * 86_400 + seconds)
}
impl TimeWitness for OpensslTs {
    fn token_time(&self, token: &[u8], digest_hex: &str) -> Result<u64> {
        let dir = tempfile::tempdir().context("timestamp workspace unavailable")?;
        let file = dir.path().join("token.tsr");
        fs::write(&file, token)?;
        let run = |args: &[&std::ffi::OsStr]| {
            Command::new(&self.openssl)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .map_err(|_| anyhow!("openssl could not be run to verify the timestamp token"))
        };
        let mut verify: Vec<&std::ffi::OsStr> = vec![
            "ts".as_ref(),
            "-verify".as_ref(),
            "-digest".as_ref(),
            digest_hex.as_ref(),
            "-in".as_ref(),
            file.as_ref(),
            "-CAfile".as_ref(),
            self.ca.as_ref(),
        ];
        if let Some(untrusted) = &self.untrusted {
            verify.extend(["-untrusted".as_ref(), untrusted.as_os_str()]);
        }
        let verified = run(&verify)?;
        ensure!(
            verified.status.success()
                && String::from_utf8_lossy(&verified.stdout).contains("Verification: OK"),
            "the timestamp token does not verify for this precommit and authority"
        );
        let text = run(&[
            "ts".as_ref(),
            "-reply".as_ref(),
            "-in".as_ref(),
            file.as_ref(),
            "-text".as_ref(),
        ])?;
        ensure!(text.status.success(), "the timestamp token is unreadable");
        let text = String::from_utf8_lossy(&text.stdout);
        let mut times = text
            .lines()
            .filter_map(|line| line.strip_prefix("Time stamp: "));
        times
            .next()
            .filter(|_| times.next().is_none())
            .and_then(parse_openssl_time)
            .context("the timestamp token's time is unreadable")
    }
}
impl PublicationArgs {
    pub(super) fn witness(&self, root: &Path) -> Option<OpensslTs> {
        self.tsa_ca.as_ref().map(|ca| OpensslTs {
            openssl: self.openssl.clone(),
            ca: resolve(root, ca),
            untrusted: self.tsa_untrusted.as_ref().map(|path| resolve(root, path)),
        })
    }
    fn is_empty(&self) -> bool {
        self.ledger.is_none()
            && self.receipt.is_none()
            && self.tsa_ca.is_none()
            && self.superseded.is_empty()
    }
}

fn read(path: &Path, what: &str) -> Result<Vec<u8>> {
    fs::read(path).map_err(|_| anyhow!("{what} is unavailable"))
}
fn read_json<T: DeserializeOwned>(path: &Path, what: &str) -> Result<T> {
    serde_json::from_slice(&read(path, what)?).map_err(|_| anyhow!("{what} is not valid"))
}
/// Reads a signed seal. An unsigned rehearsal seal is named as such rather than called invalid.
fn read_signed_seal(path: &Path) -> Result<SignedSeal> {
    let bytes = read(path, "signed seal")?;
    serde_json::from_slice(&bytes).map_err(|_| {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) if value["schema"] == REHEARSAL_SEAL_SCHEMA => anyhow!(
                "this is an unsigned rehearsal seal; it carries no signature, so there is nothing to verify"
            ),
            _ => anyhow!("signed seal is not valid"),
        }
    })
}
fn text(error: String) -> anyhow::Error {
    anyhow!(error)
}
fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn write_new(path: &Path, bytes: &[u8], private: bool) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    ensure!(
        !private,
        "owner-only output is unsupported on this platform"
    );
    let mut file = options
        .open(path)
        .map_err(|_| anyhow!("output file already exists or cannot be created"))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| anyhow!("output file write failed"))
}
fn pretty(value: &impl serde::Serialize) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}
/// An owner-only regular file outside the repository.
fn private_input(root: &Path, path: &Path, what: &str) -> Result<PathBuf> {
    let path = resolve(root, path);
    super::attest::safe_private_path(root, &path)
        .map_err(|_| anyhow!("{what} must exist outside the repository"))?;
    let metadata = fs::symlink_metadata(&path).map_err(|_| anyhow!("{what} is unavailable"))?;
    #[cfg(unix)]
    ensure!(
        metadata.file_type().is_file() && metadata.permissions().mode() & 0o077 == 0,
        "{what} must be an owner-only regular file"
    );
    #[cfg(not(unix))]
    ensure!(
        metadata.file_type().is_file(),
        "{what} must be a regular file"
    );
    Ok(path)
}
fn read_precommit(path: &Path, pin: &str) -> Result<PrecommitRecord> {
    PrecommitRecord::parse(&custody::pinned(path, pin).context("precommit record")?).map_err(text)
}
/// `--rehearsal` must say what the record says, so no command mistakes one for the other.
fn mode(record: &PrecommitRecord, rehearsal: bool) -> Result<()> {
    ensure!(
        record.sealing || rehearsal,
        "this precommit is a rehearsal (sealing: false); pass --rehearsal"
    );
    ensure!(
        !record.sealing || !rehearsal,
        "this precommit is a sealing record; --rehearsal does not apply"
    );
    ensure!(
        !record.sealing
            || (matches!(
                record.schema.as_str(),
                PRECOMMIT_SCHEMA_V5 | PRECOMMIT_SCHEMA_V6
            ) && record.direct_obligations.is_some()),
        "a historical schema-v2, v3 or v4 sealing precommit cannot be used to create a new seal"
    );
    Ok(())
}
fn validate_direct_input_presence(
    rehearsal: bool,
    private_certified: bool,
    supplied: [bool; 6],
) -> Result<()> {
    if private_certified {
        ensure!(
            supplied[..2].iter().all(|present| *present)
                && !supplied[2..].iter().any(|present| *present),
            "an owner-certified private evidence precommit needs the Dev direct evidence with its \
             SHA-256 pin and takes no private-tier proof-panel evidence"
        );
        return Ok(());
    }
    let all = supplied.into_iter().all(|present| present);
    let any = supplied.into_iter().any(|present| present);
    ensure!(
        rehearsal || all,
        "a sealing precommit needs Dev, Lite and Deep direct-obligation evidence with SHA-256 pins"
    );
    ensure!(
        !rehearsal || !any,
        "direct-obligation evidence applies only to sealing precommits"
    );
    Ok(())
}
fn public_direct_status(
    schema: &str,
    expected_contract_sha256: Option<&str>,
    coverage: &Value,
) -> Result<&'static str> {
    if matches!(schema, PRECOMMIT_SCHEMA_V5 | PRECOMMIT_SCHEMA_V6) {
        let coverage_schema = if schema == PRECOMMIT_SCHEMA_V6 {
            SEAL_COVERAGE_SCHEMA_V3
        } else {
            SEAL_COVERAGE_SCHEMA
        };
        let expected_contract_sha256 = expected_contract_sha256
            .context("prospective precommit has no direct target-contract binding")?;
        let direct = &coverage["independent_targeting"];
        let disclosed = &coverage["direct_obligations"];
        let panel = &coverage["obligation_panel"];
        ensure!(
            coverage["schema"] == coverage_schema
                && direct["scope"] == DIRECT_DISCLOSURE_SCOPE
                && direct["evidence_current"] == true
                && direct["target_contract_sha256"] == expected_contract_sha256
                && disclosed["scope"] == DIRECT_DISCLOSURE_SCOPE
                && disclosed["dev"]["scope"] == "hard_gate"
                && disclosed["dev"]["target_contract_sha256"] == expected_contract_sha256
                && ["expected", "covered", "missing"]
                    .into_iter()
                    .all(|field| disclosed[field].is_u64())
                && disclosed["expected"] == direct["expected"]
                && disclosed["covered"] == direct["covered"]
                && disclosed["missing"] == direct["missing_count"]
                && panel["complete"] == true
                && panel["expected"] == direct["expected"],
            "prospective seal coverage does not bind a current direct disclosure, the Dev gate and a complete obligation panel"
        );
        Ok("dev_passed_private_disclosed")
    } else if schema == PRECOMMIT_SCHEMA_V4 {
        let expected_contract_sha256 = expected_contract_sha256
            .context("schema-v4 precommit has no direct target-contract binding")?;
        ensure!(
            coverage["independent_targeting"]["evidence_current"] == true
                && coverage["independent_targeting"]["passed"] == true
                && coverage["independent_targeting"]["target_contract_sha256"]
                    == expected_contract_sha256,
            "schema-v4 seal coverage is not current, passed and bound to the committed target contract"
        );
        Ok("current_and_passed")
    } else {
        // Older public seals predate the strict direct-obligation binding. They remain
        // verifiable, but their evidence is not retroactively upgraded by this verifier.
        Ok("historical_unassessed")
    }
}
fn public_build_binding(schema: &str, driver: &str, source: &str, coverage: &Value) -> Result<()> {
    if matches!(
        schema,
        PRECOMMIT_SCHEMA_V4 | PRECOMMIT_SCHEMA_V5 | PRECOMMIT_SCHEMA_V6
    ) {
        ensure!(
            coverage["driver_sha256"] == driver && coverage["source_manifest_sha256"] == source,
            "seal coverage build identity differs from the committed driver or source manifest"
        );
    }
    Ok(())
}

/// Relative path to digest and length of every regular file in a tree.
type Files = BTreeMap<String, (String, u64)>;
/// Every regular file under `dir` by relative path, with digest and length. Links
/// and special files are refused so the listing is exactly the bytes on disk.
fn tree(dir: &Path) -> Result<Files> {
    fn walk(base: &Path, dir: &Path, out: &mut Files) -> Result<()> {
        for entry in fs::read_dir(dir).map_err(|_| anyhow!("directory is unavailable"))? {
            let entry = entry?;
            let (kind, path) = (entry.file_type()?, entry.path());
            if kind.is_dir() {
                walk(base, &path, out)?;
            } else if kind.is_file() {
                let name = path
                    .strip_prefix(base)?
                    .to_str()
                    .context("file names must be UTF-8")?
                    .to_owned();
                let bytes = fs::read(&path)?;
                out.insert(name, (protocol::digest(&bytes), bytes.len() as u64));
            } else {
                bail!("links and special files are not allowed");
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}
/// Length-framed path and raw digest of each entry, in path order, under a domain label.
fn framed_digest<'a>(
    domain: &str,
    entries: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<String> {
    let mut bytes = domain.as_bytes().to_vec();
    for (path, sha256) in entries {
        bytes.extend((path.len() as u64).to_be_bytes());
        bytes.extend(path.as_bytes());
        bytes.extend(hex::decode(sha256)?);
    }
    Ok(protocol::digest(bytes))
}
fn bundle_digest(files: &Files) -> Result<String> {
    ensure!(!files.is_empty(), "generator bundle is empty");
    framed_digest(
        "identitybench/v6/generator-bundle/v1",
        files
            .iter()
            .map(|(path, (sha256, _))| (path.as_str(), sha256.as_str())),
    )
}
/// Path and digest of every file a verified source snapshot manifest pins.
fn manifest_rows(path: &Path, pin: &str) -> Result<BTreeMap<String, String>> {
    custody::verify_source(path, pin)?;
    let manifest: Value = serde_json::from_slice(&custody::pinned(path, pin)?)?;
    manifest["files"]
        .as_array()
        .context("source manifest files missing")?
        .iter()
        .map(|row| {
            Some((
                row["path"].as_str()?.to_owned(),
                row["sha256"].as_str()?.to_owned(),
            ))
        })
        .collect::<Option<_>>()
        .context("source manifest row invalid")
}
fn schema_digest(rows: &BTreeMap<String, String>) -> Result<String> {
    let pinned = PACK_SCHEMA_SOURCES
        .iter()
        .map(|path| Some((*path, rows.get(*path)?.as_str())))
        .collect::<Option<Vec<_>>>()
        .context("source manifest does not pin every pack schema source")?;
    framed_digest("identitybench/v6/pack-schema/v1", pinned.into_iter())
}
fn load_ledger(path: &Path) -> Result<PrecommitLedger> {
    let ledger: PrecommitLedger = read_json(path, "precommit ledger")?;
    ledger.validate().map_err(text)?;
    Ok(ledger)
}
/// The ledger with one more entry, validated but not yet written.
fn extended_ledger(path: &Path, entry: LedgerEntry) -> Result<PrecommitLedger> {
    let mut ledger = if path.exists() {
        load_ledger(path)?
    } else {
        PrecommitLedger {
            schema: PRECOMMIT_LEDGER_SCHEMA.into(),
            entries: Vec::new(),
        }
    };
    ledger.entries.push(entry);
    ledger.validate().map_err(text)?;
    Ok(ledger)
}
fn store_ledger(path: &Path, ledger: &PrecommitLedger) -> Result<()> {
    let staged = path.with_extension("json.new");
    write_new(&staged, &pretty(ledger)?, false)?;
    fs::rename(&staged, path).map_err(|_| anyhow!("precommit ledger could not be replaced"))
}
fn superseded_records(root: &Path, paths: &[PathBuf]) -> Result<Vec<PrecommitRecord>> {
    paths
        .iter()
        .map(|path| {
            PrecommitRecord::parse(&read(&resolve(root, path), "superseded precommit record")?)
                .map_err(text)
        })
        .collect()
}

type DirectObligationsVerifier = fn(
    root: &Path,
    exe: &Path,
    args: &PrecommitArgs,
    source_manifest: &Path,
    driver_sha256: &str,
    lite_pack_sha256: &str,
    deep_pack_sha256: &str,
) -> Result<DirectObligations>;

/// The private-tier gate of one pre-beacon audit corpus under precommit schema v5
/// (operator ruling 2026-12-05): its coverage matrix, recomputed exactly as `v6 coverage`
/// does for an audit corpus (pinned replay slots, re-executed proof-panel evidence,
/// production manifest and index under schema-v3 custody), must have no gap. That means no
/// zero witness arm, a complete broad obligation panel and a current direct disclosure.
/// Incomplete direct counts are bound as a disclosure, never refused or passed.
struct AuditTierInputs<'a> {
    label: &'a str,
    pack: PathBuf,
    pack_sha256: &'a str,
    summary: PathBuf,
    evidence: PathBuf,
    evidence_sha256: &'a str,
    productions: PathBuf,
    custody: PathBuf,
    custody_sha256: &'a str,
    /// Operator-local re-execution receipt of `v6 coverage` on this corpus, and its pin.
    reexecution_receipt: Option<(PathBuf, String)>,
}

fn verify_audit_tier(
    exe: &Path,
    source_manifest: &Path,
    tier: &AuditTierInputs<'_>,
    jobs: usize,
) -> Result<DirectAuditCommitment> {
    super::proof_panel::require_target_source(source_manifest)?;
    let summary_sha256 = protocol::digest(read(&tier.summary, "audit summary")?);
    let productions_sha256 = protocol::digest(read(&tier.productions, "production manifest")?);
    let computed = matrix::compute(
        &matrix::MatrixInputs {
            exe,
            pack: &tier.pack,
            pack_sha256: tier.pack_sha256,
            audit_dir: tier.summary.parent().context("audit summary directory")?,
            summary_sha256: &summary_sha256,
            source_manifest,
            production_index: None,
            jobs,
        },
        &CoverageReceipts {
            proof_panel_evidence: Some(tier.evidence.clone()),
            proof_panel_evidence_sha256: Some(tier.evidence_sha256.to_owned()),
            productions: Some(tier.productions.clone()),
            productions_sha256: Some(productions_sha256),
            custody: Some(tier.custody.clone()),
            custody_sha256: Some(tier.custody_sha256.to_owned()),
            reexecution_receipt: tier
                .reexecution_receipt
                .as_ref()
                .map(|(path, _)| path.clone()),
            reexecution_receipt_sha256: tier
                .reexecution_receipt
                .as_ref()
                .map(|(_, pin)| pin.clone()),
        },
        super::proof_panel::reexecute_for_coverage,
    )?;
    let mut commitment = audit_tier_commitment(
        tier.label,
        &computed.matrix,
        &computed.gaps,
        tier.evidence_sha256,
    )?;
    commitment.reexecution = Some(reexecution_path(&computed.reexecution)?);
    Ok(commitment)
}

/// The typed re-execution path of a recomputed matrix, as a precommit tier binds it.
fn reexecution_path(reexecution: &Value) -> Result<ReexecutionPath> {
    let path: ReexecutionPath =
        serde_json::from_value(reexecution.clone()).context("re-execution path is malformed")?;
    path.validate().map_err(text)?;
    Ok(path)
}

/// Decide one private audit tier from its recomputed coverage matrix. Refuses a gap (a zero
/// witness arm, an incomplete broad panel, an absent or stale direct disclosure, unbound
/// productions); accepts incomplete direct counts and binds them as a disclosure.
fn audit_tier_commitment(
    tier: &str,
    matrix: &Value,
    gaps: &[coverage::Gap],
    evidence_sha256: &str,
) -> Result<DirectAuditCommitment> {
    let direct = &matrix["independent_targeting"];
    let panel = &matrix["obligation_panel"];
    ensure!(
        direct["scope"] == DIRECT_DISCLOSURE_SCOPE
            && direct["evidence_current"] == true
            && direct["detail_sha256"].as_str().is_some_and(valid_sha256),
        "{tier} direct obligation disclosure is absent or stale"
    );
    ensure!(
        panel["complete"] == true,
        "{tier} broad obligation panel is incomplete: every candidate obligation of an active domain needs a validated re-executed flip"
    );
    if !gaps.is_empty() {
        let rows: Vec<String> = gaps
            .iter()
            .map(|gap| format!("{}/{}: {}", gap.witness, gap.arm, gap.reason))
            .collect();
        bail!(
            "{tier} audit corpus coverage has {} gap(s): {}",
            rows.len(),
            rows.join("; ")
        );
    }
    let target_contract_sha256 = direct["target_contract_sha256"]
        .as_str()
        .context("direct target-contract digest is missing")?;
    ensure!(
        valid_sha256(target_contract_sha256),
        "direct target-contract digest is invalid"
    );
    let count = |value: &Value, field: &str| {
        value[field]
            .as_u64()
            .with_context(|| format!("{tier} coverage {field} count missing"))
    };
    Ok(DirectAuditCommitment {
        proof_manifest_sha256: evidence_sha256.to_owned(),
        target_contract_sha256: target_contract_sha256.to_owned(),
        tier_gate: Some(PrivateTierGate {
            coverage_matrix_sha256: protocol::digest(matrix::matrix_bytes(matrix)?),
            broad_expected: count(panel, "expected")?,
            broad_covered: count(panel, "covered")?,
            broad_operator: count(panel, "broad_operator")?,
        }),
        direct_disclosure: Some(DirectDisclosure {
            scope: DIRECT_DISCLOSURE_SCOPE.into(),
            expected: count(direct, "expected")?,
            covered: count(direct, "covered")?,
            missing: count(direct, "missing_count")?,
            detail_sha256: direct["detail_sha256"]
                .as_str()
                .context("direct detail digest missing")?
                .to_owned(),
        }),
        reexecution: None,
    })
}

fn verify_direct_obligations(
    root: &Path,
    exe: &Path,
    args: &PrecommitArgs,
    source_manifest: &Path,
    driver_sha256: &str,
    lite_pack_sha256: &str,
    deep_pack_sha256: &str,
) -> Result<DirectObligations> {
    let (dev_evidence, dev_pin) = args
        .dev_direct_evidence
        .as_ref()
        .zip(args.dev_direct_evidence_sha256.as_deref())
        .context("Dev direct evidence and its SHA-256 pin are required")?;
    let lite_input = args
        .lite_proof_panel_evidence
        .as_ref()
        .zip(args.lite_proof_panel_evidence_sha256.as_deref());
    let deep_input = args
        .deep_proof_panel_evidence
        .as_ref()
        .zip(args.deep_proof_panel_evidence_sha256.as_deref());
    // Under an owner private evidence certification neither private tier's evidence is
    // supplied; otherwise both are.
    let private_tiers = match (lite_input, deep_input) {
        (None, None) => None,
        (Some(lite), Some(deep)) => Some((lite, deep)),
        (None, _) => bail!("Lite proof-panel evidence and its SHA-256 pin are required"),
        (_, None) => bail!("Deep proof-panel evidence and its SHA-256 pin are required"),
    };
    let (dev_evidence_sha256, dev_target_contract_sha256) = direct_dev::verify(
        exe,
        &resolve(root, dev_evidence),
        dev_pin,
        source_manifest,
        &args.source_manifest_sha256,
        driver_sha256,
        args.jobs,
    )?;
    let dev = DirectDevCommitment {
        evidence_sha256: dev_evidence_sha256,
        target_contract_sha256: dev_target_contract_sha256,
    };
    let Some(((lite_evidence, lite_pin), (deep_evidence, deep_pin))) = private_tiers else {
        return Ok(DirectObligations {
            dev,
            v6_lite: None,
            v6_deep: None,
        });
    };
    // Dev above is the hard direct gate (all of its obligations). Each private audit tier
    // is gated on its coverage matrix and discloses its direct counts.
    let (custody_path, custody_sha256) = args
        .custody
        .as_ref()
        .zip(args.custody_sha256.as_deref())
        .context("private-tier proof-panel evidence is checked against the custody record")?;
    let custody_path = resolve(root, custody_path);
    let lite = verify_audit_tier(
        exe,
        source_manifest,
        &AuditTierInputs {
            label: "Lite",
            pack: resolve(root, &args.lite_audit_pack),
            pack_sha256: lite_pack_sha256,
            summary: resolve(root, &args.lite_audit_summary),
            evidence: resolve(root, lite_evidence),
            evidence_sha256: lite_pin,
            productions: resolve(root, &args.lite_productions),
            custody: custody_path.clone(),
            custody_sha256,
            reexecution_receipt: args
                .lite_reexecution_receipt
                .as_ref()
                .map(|path| resolve(root, path))
                .zip(args.lite_reexecution_receipt_sha256.clone()),
        },
        usize::from(args.jobs),
    )?;
    let deep = verify_audit_tier(
        exe,
        source_manifest,
        &AuditTierInputs {
            label: "Deep",
            pack: resolve(root, &args.deep_audit_pack),
            pack_sha256: deep_pack_sha256,
            summary: resolve(root, &args.deep_audit_summary),
            evidence: resolve(root, deep_evidence),
            evidence_sha256: deep_pin,
            productions: resolve(root, &args.deep_productions),
            custody: custody_path,
            custody_sha256,
            reexecution_receipt: args
                .deep_reexecution_receipt
                .as_ref()
                .map(|path| resolve(root, path))
                .zip(args.deep_reexecution_receipt_sha256.clone()),
        },
        usize::from(args.jobs),
    )?;
    Ok(DirectObligations {
        dev,
        v6_lite: Some(lite),
        v6_deep: Some(deep),
    })
}

fn precommit(
    root: &Path,
    exe: &Path,
    args: PrecommitArgs,
    now: u64,
    audit: Option<&VerifiedProspectiveAudit>,
) -> Result<(Value, u8)> {
    ensure!(
        args.rehearsal || audit.is_some(),
        "independent conditional audit release verification is required"
    );
    precommit_with_direct(
        root,
        exe,
        args,
        now,
        verify_direct_obligations,
        super::calibration_panel::verify_release_calibration,
        audit,
    )
}

fn precommit_with_direct(
    root: &Path,
    exe: &Path,
    args: PrecommitArgs,
    now: u64,
    verify_direct: DirectObligationsVerifier,
    verify_calibration: fn(&Path, &Path, &Path) -> Result<String>,
    audit: Option<&VerifiedProspectiveAudit>,
) -> Result<(Value, u8)> {
    let round_unix_time = beacon::round_time(args.round).context("invalid quicknet round")?;
    ensure!(
        args.rehearsal || round_unix_time > now,
        "a sealing precommit needs a round that has not been emitted yet; any other round requires --rehearsal"
    );
    ensure!(
        args.rehearsal || args.ledger.is_some(),
        "a sealing precommit must be listed in the public precommit ledger"
    );
    ensure!(
        args.rehearsal
            || ((args.release_calibration_input.is_some()
                || args.owner_calibration_certification.is_some())
                && args.release_review.is_some()),
        "a sealing precommit requires --release-calibration-input and --release-review"
    );
    let certified_private = audit.and_then(|audit| audit.private_evidence.as_ref());
    ensure!(
        certified_private.is_none()
            || (args.lite_reexecution_receipt.is_none() && args.deep_reexecution_receipt.is_none()),
        "an owner-certified private evidence precommit takes no private-tier re-execution receipts"
    );
    validate_direct_input_presence(
        args.rehearsal,
        certified_private.is_some(),
        [
            args.dev_direct_evidence.is_some(),
            args.dev_direct_evidence_sha256.is_some(),
            args.lite_proof_panel_evidence.is_some(),
            args.lite_proof_panel_evidence_sha256.is_some(),
            args.deep_proof_panel_evidence.is_some(),
            args.deep_proof_panel_evidence_sha256.is_some(),
        ],
    )?;
    let source_manifest = resolve(root, &args.source_manifest);
    let rows = manifest_rows(&source_manifest, &args.source_manifest_sha256)?;
    let spec_sha256 = rows
        .get(SPEC_PATH)
        .context("source manifest does not pin SPEC-v6.md")?
        .clone();
    let schema_sha256 = schema_digest(&rows)?;
    // The operator table, the half-classifiers and the observations they read are fixed
    // before the beacon only if the snapshot pins every source the proof panel runs with.
    ensure!(
        super::proof_panel::REQUIRED_SOURCES
            .iter()
            .all(|path| rows.contains_key(*path)),
        "source manifest does not pin every proof-panel source"
    );
    let bundle = tree(&resolve(root, &args.generator_bundle)).context("generator bundle")?;
    let generator_binary_sha256 = protocol::digest(read(
        &resolve(root, &args.generator_binary),
        "generator binary",
    )?);
    let holds = |sha256: &str| bundle.values().any(|(held, _)| held == sha256);
    ensure!(
        holds(&args.source_manifest_sha256),
        "generator bundle does not hold the source snapshot manifest it is built from"
    );
    ensure!(
        holds(&generator_binary_sha256),
        "generator bundle does not hold the built generator binary"
    );
    let mut key = read(
        &private_input(root, &args.key_file, "stream key")?,
        "stream key",
    )?;
    let key_commitment = pack::key_commitment(&key).map(hex::encode).map_err(text);
    key.zeroize();
    let driver_sha256 = protocol::digest(read(exe, "driver executable")?);
    let custody = match (certified_private, audit) {
        (Some(certified), Some(audit)) => {
            ensure!(
                args.custody.is_none() && args.custody_sha256.is_none(),
                "an owner-certified private evidence precommit binds no custody record"
            );
            custody::CustodyPins {
                source_manifest_sha256: args.source_manifest_sha256.clone(),
                driver_sha256: driver_sha256.clone(),
                audit_session_registry_head: audit.head.clone(),
                tiers: [&certified.v6_lite, &certified.v6_deep].map(certified_tier_pins),
            }
        }
        _ => {
            let (path, pin) = args
                .custody
                .as_ref()
                .zip(args.custody_sha256.as_deref())
                .context("a precommit needs --custody and --custody-sha256")?;
            custody::custody_pins(&resolve(root, path), pin).context("custody record")?
        }
    };
    ensure!(
        custody.source_manifest_sha256 == args.source_manifest_sha256
            && custody.driver_sha256 == driver_sha256,
        "custody record names another source snapshot or driver"
    );
    let public_only = audit.is_some();
    if public_only {
        ensure!(
            args.dev_clean_room_comparison.is_some()
                && args.lite_clean_room_comparison.is_none()
                && args.deep_clean_room_comparison.is_none()
                && args.prior_audit_evidence.is_empty(),
            "a prospective precommit uses a public Dev comparison and no private audit comparisons"
        );
    } else {
        ensure!(
            args.rehearsal
                || (args.lite_clean_room_comparison.is_some()
                    && args.deep_clean_room_comparison.is_some()
                    && args.dev_clean_room_comparison.is_some()),
            "a legacy sealing precommit needs Lite, Deep and whole-public-Dev clean-room comparisons"
        );
    }
    let compared = args.lite_clean_room_comparison.is_some()
        || args.deep_clean_room_comparison.is_some()
        || args.dev_clean_room_comparison.is_some();
    ensure!(
        !compared || args.audit_session_registry.is_some(),
        "a clean-room comparison is checked against the audit session registry; pass --audit-session-registry"
    );
    let dev_roster = company_digests(&companies::load_dev_companies()?)?;
    let mut corpora = BTreeMap::from([(ib_v6::audit::DEV_CORPUS.to_owned(), dev_roster.clone())]);
    let mut current_pack_by_tier = BTreeMap::new();
    for (index, name, path) in [
        (0usize, "v6_lite", &args.lite_audit_pack),
        (1usize, "v6_deep", &args.deep_audit_pack),
    ] {
        let bytes = read(&resolve(root, path), "audit pack")?;
        let sha256 = protocol::digest(&bytes);
        ensure!(
            custody.tiers[index].pack_sha256 == sha256,
            "custody record lists another audit corpus for {name}"
        );
        let pack: audit_pack::Pack = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow!("audit pack is not a valid operator pack"))?;
        let core_count = audit_pack::core_company_count(name)
            .context("audit pack has an unknown ranked tier")?;
        ensure!(
            pack.tier == name
                && pack.companies.len() >= core_count
                && audit_pack::structural(&pack),
            "audit pack is not a structurally valid {name} pack"
        );
        current_pack_by_tier.insert(name.to_owned(), sha256.clone());
        corpora.insert(sha256, company_digests(&pack.companies)?);
    }
    let mut require_complete = BTreeSet::new();
    if args.lite_clean_room_comparison.is_some() {
        require_complete.insert(custody.tiers[0].pack_sha256.clone());
    }
    if args.deep_clean_room_comparison.is_some() {
        require_complete.insert(custody.tiers[1].pack_sha256.clone());
    }
    // Under owner certification the final registry is bound as recorded and need not reach every
    // public Dev company. Each registration still resolves to the current company bytes.
    if args.dev_clean_room_comparison.is_some()
        && audit.is_none_or(|audit| audit.certification.is_none())
    {
        require_complete.insert(ib_v6::audit::DEV_CORPUS.to_owned());
    }
    let registry_bytes = args
        .audit_session_registry
        .as_ref()
        .map(|path| read(&resolve(root, path), "audit session registry"))
        .transpose()?;
    ensure!(
        args.prior_audit_evidence.is_empty() || registry_bytes.is_some(),
        "prior audit evidence requires --audit-session-registry"
    );
    let registry = registry_bytes
        .as_deref()
        .map(ib_v6::audit::Registry::parse)
        .transpose()?;
    if let Some(registry) = &registry {
        ensure!(
            registry.head() == custody.audit_session_registry_head,
            "audit session registry head differs from the custody record"
        );
    }
    let mut prior_audits = Vec::new();
    let mut prior_registry_entries = BTreeMap::new();
    for path in &args.prior_audit_evidence {
        let evidence = verify_prior_audit_evidence(
            root,
            path,
            registry_bytes
                .as_deref()
                .context("audit session registry")?,
            registry.as_ref().context("audit session registry")?,
        )?;
        let tier_current = current_pack_by_tier
            .get(&evidence.projection.tier)
            .context("prior audit evidence names an unknown tier")?;
        ensure!(
            evidence.projection.pack_sha256 != *tier_current
                && evidence.projection.replaced_by_pack_sha256 != evidence.projection.pack_sha256,
            "prior audit evidence must name a distinct pack and successor"
        );
        ensure!(
            !corpora.contains_key(&evidence.projection.pack_sha256),
            "prior audit corpus repeats a current or earlier pack digest"
        );
        corpora.insert(evidence.projection.pack_sha256.clone(), evidence.roster);
        prior_registry_entries.insert(
            evidence.projection.pack_sha256.clone(),
            evidence.registry_entries,
        );
        prior_audits.push(evidence.projection);
    }
    prior_audits.sort_by(|left, right| {
        let tier = |name: &str| if name == "v6_lite" { 0 } else { 1 };
        (tier(&left.tier), &left.pack_sha256).cmp(&(tier(&right.tier), &right.pack_sha256))
    });
    if let Some(registry) = &registry {
        for prior in &prior_audits {
            let successor_entries =
                if current_pack_by_tier.get(&prior.tier) == Some(&prior.replaced_by_pack_sha256) {
                    registry.len()
                } else {
                    *prior_registry_entries
                        .get(&prior.replaced_by_pack_sha256)
                        .context("prior audit successor evidence is missing")?
                };
            ensure!(
                prior_registry_entries[&prior.pack_sha256] < successor_entries,
                "prior audit comparison does not precede its successor registry prefix"
            );
            let successor_registration = registry
                .first_registration_position(&prior.replaced_by_pack_sha256)
                .with_context(|| {
                    format!(
                        "prior audit successor {} has no registration in the audit session registry",
                        prior.replaced_by_pack_sha256
                    )
                })?;
            ensure!(
                successor_registration >= prior_registry_entries[&prior.pack_sha256],
                "successor corpus was registered before the prior comparison prefix"
            );
        }
        if let Some(audit) = audit {
            ensure!(
                audit.custody_sha256 == args.custody_sha256
                    && audit.head == registry.head()
                    && audit
                        .source_manifest_sha256
                        .as_ref()
                        .is_none_or(|source| *source == args.source_manifest_sha256)
                    && spec_sha256 == protocol::digest(include_bytes!("../../../../SPEC-v6.md"))
                    && audit.driver_sha256 == driver_sha256,
                "reexecuted audit differs from precommit custody or driver"
            );
            validate_corpus_rosters(registry, &corpora, &require_complete)?;
        } else {
            validate_registered_corpora(registry, &corpora, &require_complete)?;
        }
    }
    let tier = |name: &str,
                count: usize,
                plan: &Path,
                audit_pack: &Path,
                summary: &Path,
                productions: &Path,
                comparison: Option<&PathBuf>| {
        let plan_bytes = read(&resolve(root, plan), "tier plan")?;
        let parsed: PublicTierPlan =
            serde_json::from_slice(&plan_bytes).map_err(|_| anyhow!("tier plan is not valid"))?;
        ensure!(
            parsed.tier == name && validate_plan(&parsed).status == gates::GateStatus::Passed,
            "tier plan fails the composition and design gate"
        );
        if let Some(certified) = certified_private {
            ensure!(
                certified_tier(certified, name).plan_sha256 == protocol::digest(&plan_bytes),
                "{name} plan is not the one the owner private evidence certification names"
            );
        }
        let audit_pack_path = resolve(root, audit_pack);
        let audit_pack_bytes = read(&audit_pack_path, "audit pack")?;
        let audit_pack_sha256 = protocol::digest(&audit_pack_bytes);
        let corpus: audit_pack::Pack = serde_json::from_slice(&audit_pack_bytes)
            .map_err(|_| anyhow!("audit pack is not a valid operator pack"))?;
        let core_company_count = audit_pack::core_company_count(name)
            .context("audit pack has an unknown ranked tier")?;
        ensure!(
            core_company_count == count
                && corpus.tier == name
                && corpus.companies.len() >= core_company_count
                && audit_pack::structural(&corpus),
            "audit pack is not a {name} pack with its required core company count"
        );
        let audit_company_count = corpus.audit_company_count();
        let summary_bytes = read(&resolve(root, summary), "audit summary")?;
        // An owner-certified lane's summaries are the ones its own driver and source wrote.
        let (summary_source, summary_driver) = certified_private.map_or(
            (args.source_manifest_sha256.as_str(), driver_sha256.as_str()),
            |certified| {
                (
                    certified.lane_source_manifest_sha256.as_str(),
                    certified.lane_driver_sha256.as_str(),
                )
            },
        );
        custody::verify_summary(
            &serde_json::from_slice(&summary_bytes)?,
            name,
            audit_company_count,
            &audit_pack_sha256,
            summary_source,
            summary_driver,
        )?;
        let audit_summary_sha256 = protocol::digest(&summary_bytes);
        let pins = &custody.tiers[usize::from(name == "v6_deep")];
        ensure!(
            pins.pack_sha256 == audit_pack_sha256 && pins.summary_sha256 == audit_summary_sha256,
            "custody record lists another audit corpus or summary for {name}"
        );
        // The audit corpus must reach exactly its committed productions, by the
        // generator-attested index beside it; both files are the ones custody pins.
        let manifest = read(&resolve(root, productions), "production manifest")?;
        ensure!(
            protocol::digest(&manifest) == pins.productions_sha256,
            "production manifest is not the one custody pins for {name}"
        );
        let index_path = audit_pack_path
            .parent()
            .context("audit pack directory")?
            .join(matrix::production_index_name(name));
        let index = read(&index_path, "audit corpus production index")?;
        ensure!(
            protocol::digest(&index) == pins.audit_production_index_sha256,
            "the production index beside the {name} audit corpus is not the one custody pins"
        );
        let productions =
            matrix::audit_corpus_productions(&manifest, &index, &corpus, &audit_pack_sha256)?;
        let clean_room_comparison_sha256 = match comparison {
            Some(comparison) => {
                let comparison = read(&resolve(root, comparison), "clean-room comparison")?;
                clean_room(
                    &comparison,
                    "audit_pack",
                    Some(&audit_pack_sha256),
                    &custody.audit_session_registry_head,
                    &driver_sha256,
                )?;
                if !args.rehearsal {
                    require_passing_clean_room(&comparison)?;
                }
                covers_registered_sessions(
                    &comparison,
                    registry.as_ref().context("audit session registry")?,
                    &audit_pack_sha256,
                    corpora
                        .get(&audit_pack_sha256)
                        .context("audit pack is missing its registered company roster")?,
                )?;
                Some(protocol::digest(&comparison))
            }
            None if public_only => None,
            None => Some(REHEARSAL_NO_CLEAN_ROOM.to_owned()),
        };
        Ok((
            TierCommitment {
                plan_sha256: protocol::digest(&plan_bytes),
                pack_commitment_sha256: String::new(),
                audit_pack_sha256,
                audit_summary_sha256,
                productions_sha256: pins.productions_sha256.clone(),
                audit_production_index_sha256: pins.audit_production_index_sha256.clone(),
                clean_room_comparison_sha256,
            },
            productions,
        ))
    };
    let (v6_lite, lite_productions) = tier(
        "v6_lite",
        24,
        &args.lite_plan,
        &args.lite_audit_pack,
        &args.lite_audit_summary,
        &args.lite_productions,
        args.lite_clean_room_comparison.as_ref(),
    )?;
    let (v6_deep, deep_productions) = tier(
        "v6_deep",
        72,
        &args.deep_plan,
        &args.deep_audit_pack,
        &args.deep_audit_summary,
        &args.deep_productions,
        args.deep_clean_room_comparison.as_ref(),
    )?;
    let dev_clean_room_comparison_sha256 = match &args.dev_clean_room_comparison {
        Some(path) => {
            let comparison = read(&resolve(root, path), "Dev clean-room comparison")?;
            clean_room(
                &comparison,
                ib_v6::audit::DEV_CORPUS,
                None,
                &custody.audit_session_registry_head,
                audit.map_or(&driver_sha256, |audit| &audit.comparison_driver_sha256),
            )?;
            if let Some(audit) = audit {
                audit.require_comparison(&comparison)?;
            } else {
                if !args.rehearsal {
                    require_passing_clean_room(&comparison)?;
                }
                covers_registered_sessions(
                    &comparison,
                    registry.as_ref().context("audit session registry")?,
                    ib_v6::audit::DEV_CORPUS,
                    &dev_roster,
                )?;
            }
            protocol::digest(&comparison)
        }
        None => REHEARSAL_NO_CLEAN_ROOM.to_owned(),
    };
    let direct_obligations = if args.rehearsal {
        None
    } else {
        Some(verify_direct(
            root,
            exe,
            &args,
            &source_manifest,
            &driver_sha256,
            &custody.tiers[0].pack_sha256,
            &custody.tiers[1].pack_sha256,
        )?)
    };
    let (release_calibration_sha256, release_review_sha256, calibration_certification) = match (
        &args.release_calibration_input,
        &args.owner_calibration_certification,
        &args.release_review,
    ) {
        (None, None, None) => (None, None, None),
        (None, Some(certification), Some(review)) => {
            ensure!(
                !args.rehearsal && public_only,
                "an owner calibration certification applies only to a prospective sealing precommit"
            );
            let certification = verify_owner_calibration_certification(root, certification)?;
            let review_bytes = read(&resolve(root, review), "release review receipt")?;
            check_release_review(
                &review_bytes,
                &driver_sha256,
                &args.source_manifest_sha256,
                &certification.certification_sha256,
            )?;
            (
                Some(certification.certification_sha256.clone()),
                Some(protocol::digest(&review_bytes)),
                Some(certification),
            )
        }
        (input, None, review) => match (input, review) {
            (Some(input), Some(review)) => {
                ensure!(
                    !args.rehearsal,
                    "release commitments require a sealing precommit"
                );
                let calibration = verify_calibration(root, exe, &resolve(root, input))?;
                let review_bytes = read(&resolve(root, review), "release review receipt")?;
                check_release_review(
                    &review_bytes,
                    &driver_sha256,
                    &args.source_manifest_sha256,
                    &calibration,
                )?;
                (
                    Some(calibration),
                    Some(protocol::digest(&review_bytes)),
                    None,
                )
            }
            _ => anyhow::bail!(
                "release calibration input and review receipt must be supplied together"
            ),
        },
        _ => {
            anyhow::bail!("release calibration input and review receipt must be supplied together")
        }
    };
    let superseded = superseded_records(root, &args.supersedes)?;
    let mut record = PrecommitRecord {
        schema: if public_only {
            PRECOMMIT_SCHEMA_V6.into()
        } else if direct_obligations.is_some() {
            PRECOMMIT_SCHEMA_V5.into()
        } else {
            PRECOMMIT_SCHEMA.into()
        },
        version: pack::STREAM_VERSION.into(),
        sealing: !args.rehearsal,
        supersedes: superseded
            .iter()
            .map(PrecommitRecord::sha256)
            .collect::<Result<_, _>>()
            .map_err(text)?,
        chain_hash: beacon::QUICKNET.chain_hash.into(),
        round: args.round,
        round_unix_time,
        public_kernel_revision: args.public_kernel_revision.clone(),
        generator_revision: args.generator_revision.clone(),
        replay_revision: args.replay_revision.clone(),
        reference_tool_revision: args.reference_tool_revision.clone(),
        scoring_revision: args.scoring_revision.clone(),
        source_manifest_sha256: args.source_manifest_sha256.clone(),
        driver_sha256: driver_sha256.clone(),
        spec_sha256,
        schema_sha256,
        generator_bundle_sha256: bundle_digest(&bundle)?,
        generator_binary_sha256,
        key_commitment: key_commitment?,
        audit_session_registry_head: custody.audit_session_registry_head.clone(),
        dev_clean_room_comparison_sha256: Some(dev_clean_room_comparison_sha256),
        prior_audits: (!prior_audits.is_empty()).then_some(prior_audits),
        direct_obligations,
        release_calibration_sha256,
        release_review_sha256,
        public_audit: audit.and_then(|audit| audit.certification.clone()),
        calibration: calibration_certification,
        private_evidence: certified_private.cloned(),
        tiers: PrecommitTiers { v6_lite, v6_deep },
    };
    record.tiers.v6_lite.pack_commitment_sha256 =
        record.pack_commitment("v6_lite").map_err(text)?;
    record.tiers.v6_deep.pack_commitment_sha256 =
        record.pack_commitment("v6_deep").map_err(text)?;
    let bytes = record.canonical_bytes().map_err(text)?;
    let precommit_sha256 = protocol::digest(&bytes);
    // The ledger is checked in full before anything is written.
    let ledger = match &args.ledger {
        Some(path) => {
            let path = resolve(root, path);
            let entry = LedgerEntry::Precommit(LedgerPrecommit::of(&record).map_err(text)?);
            let ledger = extended_ledger(&path, entry)?;
            if record.sealing {
                ledger.admit(&record, &superseded).map_err(text)?;
            }
            Some((path, ledger))
        }
        None => None,
    };
    write_new(&resolve(root, &args.out), &bytes, false)?;
    if let Some((path, ledger)) = &ledger {
        store_ledger(path, ledger)?;
    }
    let mut report = json!({"artifact":"precommit","sealing":record.sealing,"rehearsal":!record.sealing,
            "precommit_sha256":precommit_sha256,"round":record.round,"round_unix_time":round_unix_time,
            "supersedes":record.supersedes.len(),"ledger_updated":ledger.is_some(),
            "clean_room":{"v6_lite":clean_room_state(&record.tiers.v6_lite),"v6_deep":clean_room_state(&record.tiers.v6_deep),
                "v6_dev":dev_clean_room_state(record.dev_clean_room_comparison_sha256.as_deref())},
            "audit_corpus_productions":{"v6_lite":lite_productions,"v6_deep":deep_productions},
            "production_index":matrix::PRODUCTION_INDEX_BASIS,
            "published":false,"sealed":false,"ranked":false});
    if let Some(prior) = &record.prior_audits {
        report["prior_audits"] = json!(prior);
    }
    if let Some(certification) = &record.public_audit {
        report["public_audit"] = json!(certification);
    }
    if let Some(certification) = &record.calibration {
        report["calibration"] = json!(certification);
    }
    if let Some(certification) = &record.private_evidence {
        report["private_evidence"] = json!(certification);
    }
    Ok((report, 0))
}

/// The tier of an owner private evidence certification by name.
fn certified_tier<'a>(
    certified: &'a PrivateEvidenceCertification,
    name: &str,
) -> &'a CertifiedPrivateTier {
    if name == "v6_deep" {
        &certified.v6_deep
    } else {
        &certified.v6_lite
    }
}
/// What a custody record would pin for a tier, taken from the owner private evidence
/// certification instead.
fn certified_tier_pins(tier: &CertifiedPrivateTier) -> custody::TierPins {
    custody::TierPins {
        pack_sha256: tier.audit_pack_sha256.clone(),
        summary_sha256: tier.audit_summary_sha256.clone(),
        productions_sha256: tier.productions_sha256.clone(),
        audit_production_index_sha256: tier.audit_production_index_sha256.clone(),
    }
}

/// `performed`, or `not_performed` for a rehearsal tier that pins [`REHEARSAL_NO_CLEAN_ROOM`].
fn clean_room_state(tier: &TierCommitment) -> &'static str {
    match tier.clean_room_comparison_sha256.as_deref() {
        None => "public_dev_only",
        Some(REHEARSAL_NO_CLEAN_ROOM) => "not_performed",
        Some(_) => "performed",
    }
}

fn dev_clean_room_state(comparison_sha256: Option<&str>) -> &'static str {
    if comparison_sha256 == Some(REHEARSAL_NO_CLEAN_ROOM) {
        "not_performed"
    } else {
        "performed"
    }
}

fn void(root: &Path, args: VoidArgs) -> Result<(Value, u8)> {
    let record = read_precommit(&resolve(root, &args.precommit), &args.precommit_sha256)?;
    ensure!(
        record.sealing,
        "a rehearsal precommit is never sealed and has nothing to void"
    );
    let void = VoidRecord {
        schema: PRECOMMIT_VOID_SCHEMA.into(),
        precommit_sha256: args.precommit_sha256.clone(),
        round: record.round,
        failing_receipt_sha256: protocol::digest(read(
            &resolve(root, &args.failing_receipt),
            "failing receipt",
        )?),
    };
    void.validate().map_err(text)?;
    let path = resolve(root, &args.ledger);
    ensure!(path.exists(), "precommit ledger is unavailable");
    let ledger = extended_ledger(&path, LedgerEntry::Void(void.clone()))?;
    write_new(&resolve(root, &args.out), &pretty(&void)?, false)?;
    store_ledger(&path, &ledger)?;
    Ok((
        json!({"artifact":"precommit_void","precommit_sha256":void.precommit_sha256,"round":void.round,
            "failing_receipt_sha256":void.failing_receipt_sha256,"ledger_updated":true,"published":false}),
        0,
    ))
}

fn verified_beacon(path: &Path, record: &PrecommitRecord) -> Result<Randomness> {
    let round: BeaconRecord = read_json(path, "beacon record")?;
    beacon::verify(&round, record.round)
}

/// Runs the pinned generator twice into `out` (fresh, owner-only, outside the checkout)
/// and keeps `out/pack` only when both runs are byte-identical and hold exactly the
/// [`GENERATOR_OUTPUTS`]. Returns the beacon randomness and every output file.
fn draw(
    root: &Path,
    record: &PrecommitRecord,
    precommit_path: &Path,
    args: &DrawArgs,
    out: &Path,
) -> Result<(Randomness, Files)> {
    let beacon_path = resolve(root, &args.beacon_record);
    let randomness = verified_beacon(&beacon_path, record)?;
    let generator = read(&resolve(root, &args.generator), "generator binary")?;
    ensure!(
        protocol::digest(&generator) == record.generator_binary_sha256,
        "generator binary differs from the precommit"
    );
    let key_path = private_input(root, &args.key_file, "stream key")?;
    let mut key = read(&key_path, "stream key")?;
    let committed = pack::key_commitment(&key).map(hex::encode);
    key.zeroize();
    ensure!(
        committed.map_err(text)? == record.key_commitment,
        "stream key differs from the precommit"
    );
    audit_pack::fresh_private(root, out)?;
    // Run a private copy, so the bytes executed are the bytes whose digest was checked.
    let binary = out.join("generator");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o700);
    options
        .open(&binary)
        .and_then(|mut file| file.write_all(&generator).and_then(|()| file.sync_all()))
        .map_err(|_| anyhow!("generator copy failed"))?;
    let run = |run: &str| -> Result<()> {
        let log = |name: &str| -> Result<Stdio> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(0o600);
            Ok(options.open(out.join(format!("{run}.{name}.log")))?.into())
        };
        // The generator creates its own output directory and every file in it.
        let status = Command::new(&binary)
            .arg("ranked")
            .args([&key_path, precommit_path, &beacon_path, &out.join(run)])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(log("stdout")?)
            .stderr(log("stderr")?)
            .status()
            .map_err(|_| anyhow!("generator could not be run"))?;
        ensure!(
            status.success(),
            "generator run failed ({status}); no pack is materialized and the precommit is void"
        );
        Ok(())
    };
    let runs = run("run-1").and_then(|()| run("run-2"));
    fs::remove_file(&binary)?;
    runs?;
    let (first, second) = (
        tree(&out.join("run-1")).context("generator output")?,
        tree(&out.join("run-2")).context("generator output")?,
    );
    ensure!(
        !first.is_empty() && first == second,
        "the two generator runs differ; nothing is materialized"
    );
    ensure!(
        first.keys().map(String::as_str).eq(GENERATOR_OUTPUTS),
        "generator output must be exactly {GENERATOR_OUTPUTS:?}; nothing is materialized"
    );
    // The generator is permitted to emit audit-only v2 packs in `audit` mode, but the
    // ranked draw is always exactly the typed v1 core. Reject an accidental audit pack
    // before materialization writes a receipt or exposes the output as a ranked draw.
    for name in ["v6_lite", "v6_deep"] {
        let expected = audit_pack::core_company_count(name)
            .context("generator emitted an unknown ranked tier")?;
        let pack_bytes = read(
            &out.join("run-1").join(format!("{name}.json")),
            "ranked pack",
        )?;
        let pack: audit_pack::Pack = serde_json::from_slice(&pack_bytes)
            .map_err(|_| anyhow!("generator output is not a typed ranked pack"))?;
        ensure!(
            pack.tier == name
                && pack.audit_company_count() == expected
                && audit_pack::ranked_structural(&pack),
            "generator output is not a strict core-only ranked {name} pack"
        );
    }
    fs::remove_dir_all(out.join("run-2"))?;
    fs::rename(out.join("run-1"), out.join("pack"))?;
    Ok((randomness, first))
}
fn receipt_files(files: &Files) -> Vec<Value> {
    files
        .iter()
        .map(|(path, (sha256, bytes))| json!({"path":path,"sha256":sha256,"bytes":bytes}))
        .collect()
}

fn materialize(
    root: &Path,
    args: MaterializeArgs,
    witness: Option<&dyn TimeWitness>,
) -> Result<(Value, u8)> {
    let precommit_path = resolve(root, &args.precommit);
    let record = read_precommit(&precommit_path, &args.precommit_sha256)?;
    mode(&record, args.rehearsal)?;
    // A sealing record that the ledger does not admit, or whose timestamp is not
    // earlier than its round, is never drawn.
    if record.sealing {
        publication(root, &record, &args.publication, witness)?;
    } else {
        ensure!(
            args.publication.is_empty(),
            "a rehearsal has no publication evidence"
        );
    }
    let out = resolve(root, &args.out);
    let (randomness, files) = draw(root, &record, &precommit_path, &args.draw, &out)?;
    let files = receipt_files(&files);
    let receipt = json!({"schema":BUILD_RECEIPT_SCHEMA,"sealing":record.sealing,"rehearsal":!record.sealing,
        "precommit_sha256":args.precommit_sha256,"round":record.round,"beacon_sha256":hex::encode(randomness.as_bytes()),
        "generator_binary_sha256":record.generator_binary_sha256,"key_commitment":record.key_commitment,
        "runs":2,"identical":true,"files":files});
    let receipt_bytes = pretty(&receipt)?;
    write_new(&out.join("build-receipt.json"), &receipt_bytes, true)?;
    Ok((
        json!({"artifact":"materialization","sealing":record.sealing,"rehearsal":!record.sealing,
            "precommit_sha256":args.precommit_sha256,"round":record.round,"files":files.len(),
            "build_receipt_sha256":protocol::digest(&receipt_bytes),"sealed":false,"ranked":false}),
        0,
    ))
}

pub(super) struct Publication {
    pub(super) voided: u32,
    pub(super) receipt_sha256: String,
    pub(super) timestamp_unix_time: u64,
}
/// A sealing precommit counts as published only when the public ledger admits it and
/// a verified timestamp token over its digest is earlier than its round.
pub(super) fn publication(
    root: &Path,
    record: &PrecommitRecord,
    args: &PublicationArgs,
    witness: Option<&dyn TimeWitness>,
) -> Result<Publication> {
    let ledger = load_ledger(&resolve(
        root,
        args.ledger
            .as_ref()
            .context("the public precommit ledger is required")?,
    ))?;
    let voided = ledger
        .admit(record, &superseded_records(root, &args.superseded)?)
        .map_err(text)?;
    let receipt_bytes = read(
        &resolve(
            root,
            args.receipt
                .as_ref()
                .context("the precommit publication receipt is required")?,
        ),
        "precommit receipt",
    )?;
    let receipt: PrecommitReceipt = serde_json::from_slice(&receipt_bytes)
        .map_err(|_| anyhow!("precommit receipt is not valid"))?;
    receipt.validate(record).map_err(text)?;
    let timestamp_unix_time = witness
        .context("the timestamp authority certificate is required")?
        .token_time(
            &receipt.token_der().map_err(text)?,
            &record.sha256().map_err(text)?,
        )?;
    ensure!(
        timestamp_unix_time < record.round_unix_time,
        "the timestamp token is not earlier than the beacon round"
    );
    Ok(Publication {
        voided,
        receipt_sha256: protocol::digest(&receipt_bytes),
        timestamp_unix_time,
    })
}

/// The seal's name for a verified round and the randomness it binds. The
/// randomness is SHA-256 of the round signature, as the relay publishes it.
fn beacon_identity(record: &PrecommitRecord, randomness: &Randomness) -> (String, String) {
    (
        format!("{}:{}", beacon::QUICKNET.beacon_id, record.round),
        hex::encode(randomness.as_bytes()),
    )
}
/// A clean-room attestation is the `comparison.json` that `v6 audit compare` writes over
/// this tier's audit corpus, under the session registry head and driver the precommit
/// carries. `seal precommit` checks it and pins its bytes, and `seal build` accepts only the
/// pinned file. Rehearsals retain the verdict as a disclosure; new sealing records also
/// require the strict passing checks below.
fn clean_room(
    bytes: &[u8],
    corpus: &str,
    audit_pack_sha256: Option<&str>,
    registry_head: &str,
    driver_sha256: &str,
) -> Result<()> {
    let comparison: Value = serde_json::from_slice(bytes)
        .map_err(|_| anyhow!("clean-room attestation is not valid"))?;
    ensure!(
        comparison["kind"] == "audit_comparison"
            && comparison["corpus"] == corpus
            && comparison["passed"].is_boolean()
            && comparison["ranked"] == false
            && match audit_pack_sha256 {
                Some(pin) => comparison["pack_sha256"] == pin,
                None => comparison["pack_sha256"].is_null(),
            }
            && comparison["registry_head"] == registry_head
            && comparison["driver_sha256"] == driver_sha256,
        "clean-room attestation is not a comparison with a boolean verdict over the required \
         corpus, session registry and driver"
    );
    Ok(())
}

/// A new sealing record requires a truthful passing comparison. Historical rehearsal
/// records remain readable and their failed comparisons remain disclosed.
fn require_passing_clean_room(bytes: &[u8]) -> Result<()> {
    let comparison: Value = serde_json::from_slice(bytes)
        .map_err(|_| anyhow!("clean-room attestation is not valid"))?;
    let n = |field: &str| comparison[field].as_u64();
    if comparison.get("conditional_pins").is_some() {
        let pins: ib_v6::audit::ConditionalPins =
            serde_json::from_value(comparison["conditional_pins"].clone())?;
        ensure!(
            pins.protocol == "conditional-v3" && comparison["driver_sha256"] == pins.binary_sha256,
            "invalid conditional release comparison framing"
        );
        let count = |field| {
            n(field)
                .and_then(|v| usize::try_from(v).ok())
                .context("invalid audit comparison counts")
        };
        return require_independent_comparison(
            &comparison,
            count("companies")?,
            count("sessions")?,
            count("locks_reproduced_from_session_journals")?,
            comparison["corpus"] == "audit_pack",
        );
    }
    ensure!(
        comparison["passed"] == true
            && n("companies_without_an_outright_boundary_match") == Some(0)
            && n("findings_blocking") == Some(0)
            && n("sessions_matching_outright")
                .zip(n("companies"))
                .zip(n("boundary_sessions_verified_from_process_receipts"))
                .is_some_and(|((matches, companies), verified)| matches >= companies
                    && verified >= companies),
        "clean-room attestation must pass with no blocking findings and an outright boundary match for every company"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseReview {
    schema: String,
    driver_sha256: String,
    source_manifest_sha256: String,
    release_calibration_sha256: String,
    reviews: ReleaseReviews,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseReviews {
    rules: ReleaseReviewLane,
    security: ReleaseReviewLane,
    oracle: ReleaseReviewLane,
    scoring: ReleaseReviewLane,
    practitioner: ReleaseReviewLane,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseReviewLane {
    verdict: String,
    evidence_sha256: String,
}
fn check_release_review(bytes: &[u8], driver: &str, source: &str, calibration: &str) -> Result<()> {
    let review: ReleaseReview =
        serde_json::from_slice(bytes).context("invalid release review receipt")?;
    ensure!(
        review.schema == "identitybench.v6.release-review.v1"
            && review.driver_sha256 == driver
            && review.source_manifest_sha256 == source
            && review.release_calibration_sha256 == calibration,
        "release review receipt does not bind the candidate driver, source and calibration"
    );
    for lane in [
        &review.reviews.rules,
        &review.reviews.security,
        &review.reviews.oracle,
        &review.reviews.scoring,
        &review.reviews.practitioner,
    ] {
        ensure!(
            lane.verdict == "PASS" && valid_sha256(&lane.evidence_sha256),
            "every release review lane requires a PASS and an evidence SHA-256"
        );
    }
    Ok(())
}
pub(super) fn verify_ranked_release_review(
    root: &Path,
    precommit: &Path,
    pin: &str,
    review: &Path,
) -> Result<()> {
    let record = read_precommit(precommit, pin)?;
    let calibration = record
        .release_calibration_sha256
        .as_deref()
        .context("precommit lacks verified release calibration")?;
    let expected = record
        .release_review_sha256
        .as_deref()
        .context("precommit lacks release review commitment")?;
    let bytes = read(&resolve(root, review), "release review receipt")?;
    ensure!(
        protocol::digest(&bytes) == expected,
        "release review receipt differs from precommit pin"
    );
    check_release_review(
        &bytes,
        &record.driver_sha256,
        &record.source_manifest_sha256,
        calibration,
    )
}

/// A schema-v6 record admits ranked execution on its public Dev comparison alone,
/// so that comparison must be the conditional-v3 report for this exact spec and
/// driver over the whole compiled public Dev roster. There is no legacy fallback.
fn require_current_dev_conditional_comparison(
    bytes: &[u8],
    spec_sha256: &str,
    driver_sha256: &str,
) -> Result<()> {
    let comparison: Value = serde_json::from_slice(bytes)
        .map_err(|_| anyhow!("clean-room attestation is not valid"))?;
    let pins: ib_v6::audit::ConditionalPins = comparison
        .get("conditional_pins")
        .cloned()
        .context("a schema-v6 Dev comparison requires conditional-v3 framing")
        .and_then(|pins| {
            serde_json::from_value(pins)
                .context("a schema-v6 Dev comparison requires conditional-v3 framing")
        })?;
    let roster = companies::load_dev_companies()?.len();
    ensure!(
        pins.protocol == "conditional-v3"
            && pins.spec_sha256 == spec_sha256
            && pins.binary_sha256 == driver_sha256
            && roster > 0
            && comparison["companies"].as_u64() == u64::try_from(roster).ok(),
        "schema-v6 Dev comparison must be conditional-v3 for the precommitted spec and driver \
         over every compiled public Dev company"
    );
    require_corroborated_derivation(&comparison)
}

/// The public Dev verdict under the corroborated derivation rule, rechecked from the
/// comparison's own aggregate counts: every company matched outright by a verified session,
/// no finding left blocking, none of the never-clearable kinds, and every cleared finding
/// accounted to an adjudication and to a same- or different-model corroborator.
fn require_corroborated_derivation(comparison: &Value) -> Result<()> {
    let n = |field: &str| comparison[field].as_u64();
    let classes = comparison["findings_by_class"]
        .as_object()
        .context("Dev comparison omits its findings by class")?;
    let mut cleared = 0u64;
    let mut blocking = 0u64;
    ensure!(
        classes.len() == ib_v6::audit::FINDING_CLASSES.len(),
        "Dev comparison findings by class are incomplete"
    );
    for class in ib_v6::audit::FINDING_CLASSES {
        let counts = classes
            .get(class)
            .and_then(Value::as_object)
            .filter(|counts| counts.len() == 2)
            .context("Dev comparison findings by class are incomplete")?;
        let count = |name: &str| {
            counts
                .get(name)
                .and_then(Value::as_u64)
                .context("Dev comparison findings by class are incomplete")
        };
        cleared += count("cleared")?;
        blocking += count("blocking")?;
        if ib_v6::audit::INTEGRITY_FINDING_CLASSES.contains(&class) {
            ensure!(
                count("cleared")? == 0,
                "an integrity finding is reported cleared"
            );
        }
    }
    // Every registration without a lock is one finding: `no_lock` when its journal returned
    // no expectations, `envelope_unlocked` (never cleared) when it did.
    let unlocked = ["no_lock", ib_v6::audit::ENVELOPE_UNLOCKED]
        .iter()
        .flat_map(|class| ["cleared", "blocking"].map(|name| classes[*class][name].as_u64()))
        .try_fold(0u64, |total, count| {
            count.and_then(|count| total.checked_add(count))
        });
    let field = |name: &str| n(name).with_context(|| format!("Dev comparison omits {name}"));
    let companies = field("companies")?;
    let sessions = field("sessions")?;
    let resolved = field("findings_resolved_as_auditor_error")?;
    let different = field("findings_resolved_by_different_model_match")?;
    let adjudications = field("adjudications")?;
    let most = field("sessions_per_company_max")?;
    ensure!(
        comparison["passed"] == true
            && field("findings_blocking")? == 0
            && blocking == 0
            && field("findings_never_clearable")? == 0
            && field("findings_corroborated_disagreement")? == 0
            && field("companies_without_an_outright_boundary_match")? == 0
            && field("keys_mismatched_alike_in_two_or_more_companies").is_ok()
            && field("companies_matched_on_first_registered_session")?
                .checked_add(field("companies_matched_only_after_additional_sessions")?)
                == Some(companies)
            && resolved == cleared
            && different.checked_add(field("findings_resolved_by_same_model_match")?)
                == Some(resolved)
            && field("findings_resolved_on_requested_model_only")? <= different
            && unlocked.is_some()
            && unlocked == n("sessions_without_lock")
            && most >= 1
            && sessions >= companies
            && most <= sessions
            && most
                .checked_mul(companies)
                .is_some_and(|ceiling| ceiling >= sessions)
            && adjudications >= resolved
            && match &comparison["adjudication_sha256"] {
                Value::Null => adjudications == 0,
                Value::String(pin) => valid_sha256(pin),
                _ => false,
            },
        "Dev comparison does not pass the corroborated derivation rule: every company needs a \
         verified outright match and every other finding a corroborated auditor-error ruling"
    );
    Ok(())
}

/// Recheck the published comparison pins under the record's audit scope.
pub(super) fn verify_ranked_clean_rooms(
    root: &Path,
    precommit: &Path,
    precommit_sha256: &str,
    dev: &Path,
    lite: Option<&Path>,
    deep: Option<&Path>,
) -> Result<()> {
    let record = read_precommit(precommit, precommit_sha256)?;
    ensure!(
        record.sealing
            && matches!(
                record.schema.as_str(),
                PRECOMMIT_SCHEMA_V5 | PRECOMMIT_SCHEMA_V6
            ),
        "ranked clean-room evidence requires a prospective sealing precommit"
    );
    if let Some(certification) = &record.public_audit {
        // Amendment 2026-12-10: owner certification is the seal condition. The comparison must
        // still be the pinned, correctly framed conditional-v3 report, and its verdict and counts
        // must be exactly the ones the record discloses.
        ensure!(
            lite.is_none() && deep.is_none(),
            "a schema-v6 precommit uses only a public Dev comparison"
        );
        let bytes = read(&resolve(root, dev), "ranked clean-room comparison")?;
        ensure!(
            record.dev_clean_room_comparison_sha256.as_deref()
                == Some(protocol::digest(&bytes).as_str()),
            "ranked clean-room comparison differs from precommit pin"
        );
        clean_room(
            &bytes,
            ib_v6::audit::DEV_CORPUS,
            None,
            &record.audit_session_registry_head,
            &certification.comparison_driver_sha256,
        )?;
        let report: Value = serde_json::from_slice(&bytes)?;
        let pins = certified_comparison_pins(&report)?;
        let verdict = certified_verdict(&report)?;
        ensure!(
            pins.spec_sha256 == record.spec_sha256
                && pins.binary_sha256 == certification.comparison_driver_sha256
                && verdict
                    == (
                        certification.comparison_passed,
                        certification.companies,
                        certification.companies_outright,
                        certification.sessions,
                        certification.sessions_locked,
                        certification.findings_blocking,
                    )
                && u64::try_from(companies::load_dev_companies()?.len()).ok()
                    == Some(certification.companies),
            "certified Dev comparison differs from the verdict and framing the precommit discloses"
        );
        return Ok(());
    }
    let check = |corpus: &str, path: &Path, pin: &str, pack: Option<&str>| -> Result<Vec<u8>> {
        let bytes = read(&resolve(root, path), "ranked clean-room comparison")?;
        ensure!(
            protocol::digest(&bytes) == pin,
            "ranked clean-room comparison differs from precommit pin"
        );
        clean_room(
            &bytes,
            corpus,
            pack,
            &record.audit_session_registry_head,
            &record.driver_sha256,
        )?;
        require_passing_clean_room(&bytes)?;
        Ok(bytes)
    };
    let dev_bytes = check(
        ib_v6::audit::DEV_CORPUS,
        dev,
        record
            .dev_clean_room_comparison_sha256
            .as_deref()
            .context("Dev comparison pin missing")?,
        None,
    )?;
    if record.schema == PRECOMMIT_SCHEMA_V6 {
        ensure!(
            lite.is_none() && deep.is_none(),
            "a schema-v6 precommit uses only a public Dev comparison"
        );
        require_current_dev_conditional_comparison(
            &dev_bytes,
            &record.spec_sha256,
            &record.driver_sha256,
        )?;
    } else {
        for (path, tier) in [(lite, &record.tiers.v6_lite), (deep, &record.tiers.v6_deep)] {
            check(
                "audit_pack",
                path.context("a historical schema-v5 precommit requires both private comparisons")?,
                tier.clean_room_comparison_sha256
                    .as_deref()
                    .context("private comparison pin missing")?,
                Some(&tier.audit_pack_sha256),
            )?;
        }
    }
    Ok(())
}

/// The clean-room verdict and counts copied from a checked comparison, as a disclosure.
fn clean_room_disclosure(bytes: &[u8]) -> Value {
    let comparison: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    let mut disclosure = json!({"scope":"disclosure"});
    for field in [
        "passed",
        "companies",
        "sessions",
        "sessions_locked",
        "sessions_matching_outright",
        "companies_without_an_outright_boundary_match",
        "keys_compared",
        "keys_matched",
        "keys_mismatched",
        "keys_missing",
        "findings_blocking",
        "adjudications",
        "sessions_without_lock",
        "sessions_malformed",
    ] {
        disclosure[field] = comparison[field].clone();
    }
    // Disclosed when the comparison applied the corroborated derivation rule.
    for field in [
        "companies_matched_on_first_registered_session",
        "companies_matched_only_after_additional_sessions",
        "sessions_per_company_max",
        "findings_resolved_as_auditor_error",
        "findings_resolved_by_same_model_match",
        "findings_resolved_by_different_model_match",
        "findings_resolved_on_requested_model_only",
        "findings_never_clearable",
        "findings_corroborated_disagreement",
        "keys_mismatched_alike_in_two_or_more_companies",
        "findings_by_class",
        "adjudication_sha256",
    ] {
        if comparison.get("findings_by_class").is_some() {
            disclosure[field] = comparison[field].clone();
        }
    }
    disclosure
}

struct VerifiedPriorAudit {
    projection: PriorAuditProjection,
    roster: BTreeMap<String, String>,
    registry_entries: usize,
}

/// Verify an earlier private corpus as history only. Its own custody, source snapshot,
/// driver, summary, production index, comparison and registry prefix must all agree;
/// none of its comparison outcome is used for the successor roster.
fn verify_prior_audit_evidence(
    root: &Path,
    evidence_path: &Path,
    registry_bytes: &[u8],
    registry: &ib_v6::audit::Registry,
) -> Result<VerifiedPriorAudit> {
    let evidence_path = private_input(root, evidence_path, "prior audit evidence")?;
    let evidence_bytes = read(&evidence_path, "prior audit evidence")?;
    let evidence: PriorAuditEvidenceInput =
        serde_json::from_slice(&evidence_bytes).context("prior audit evidence is not valid")?;
    ensure!(
        evidence.schema == PRIOR_AUDIT_EVIDENCE_SCHEMA,
        "unsupported prior audit evidence schema"
    );

    let pack_path = resolve(root, &evidence.pack);
    let pack_bytes = read(&pack_path, "prior audit pack")?;
    let pack_sha256 = protocol::digest(&pack_bytes);
    let pack: audit_pack::Pack = serde_json::from_slice(&pack_bytes)
        .map_err(|_| anyhow!("prior audit pack is not valid"))?;
    ensure!(
        audit_pack::structural(&pack),
        "prior audit pack is not structurally valid"
    );

    let custody_path = resolve(root, &evidence.custody);
    let prior = custody::audit_corpus(&custody_path, &evidence.custody_sha256, &pack_sha256)
        .context("prior audit custody")?;
    ensure!(
        prior.pack_sha256 == pack_sha256
            && pack.tier == prior.tier
            && prior.productions_sha256.is_some()
            && prior.audit_production_index_sha256.is_some()
            && prior.audit_session_registry_head.is_some(),
        "prior custody does not bind a schema-v3 corpus, manifest, index and registry head"
    );
    custody::verify_source(
        &resolve(root, &prior.source_manifest),
        &prior.source_manifest_sha256,
    )?;
    let summary_bytes = read(
        &resolve(root, &prior.audit_dir.join("summary.json")),
        "prior audit summary",
    )?;
    ensure!(
        protocol::digest(&summary_bytes) == prior.summary_sha256,
        "prior audit summary differs from its custody pin"
    );
    // History only: a prior corpus may predate the unchanged-starter gate.
    custody::verify_historical_summary(
        &serde_json::from_slice(&summary_bytes)?,
        prior.tier,
        pack.audit_company_count(),
        &pack_sha256,
        &prior.source_manifest_sha256,
        &prior.driver_sha256,
    )?;

    let productions = read(
        &resolve(root, &evidence.productions),
        "prior production manifest",
    )?;
    ensure!(
        Some(protocol::digest(&productions)) == prior.productions_sha256,
        "prior production manifest differs from its custody pin"
    );
    let index_path = pack_path
        .parent()
        .context("prior audit pack directory")?
        .join(matrix::production_index_name(prior.tier));
    let index = read(&index_path, "prior audit production index")?;
    ensure!(
        Some(protocol::digest(&index)) == prior.audit_production_index_sha256,
        "prior audit production index differs from its custody pin"
    );
    matrix::audit_corpus_productions(&productions, &index, &pack, &pack_sha256)?;

    let comparison_bytes = read(
        &resolve(root, &evidence.comparison),
        "prior clean-room comparison",
    )?;
    ensure!(
        protocol::digest(&comparison_bytes) == evidence.comparison_sha256,
        "prior clean-room comparison differs from its independent digest pin"
    );
    let comparison: Value = serde_json::from_slice(&comparison_bytes)
        .context("prior clean-room comparison is invalid")?;
    let registry_head = prior
        .audit_session_registry_head
        .as_deref()
        .context("prior custody has no registry head")?;
    ensure!(
        comparison["kind"] == "audit_comparison"
            && comparison["corpus"] == "audit_pack"
            && comparison["pack_sha256"] == pack_sha256
            && comparison["ranked"] == false
            && comparison["registry_head"] == registry_head
            && comparison["driver_sha256"] == prior.driver_sha256
            && comparison["custody_registry_head_bound"] == true
            && comparison["passed"].is_boolean(),
        "prior comparison does not bind its corpus, custody head and driver"
    );
    ensure!(
        audit_pack::denominator_counts_match(
            &comparison,
            prior.tier,
            pack.audit_company_count(),
            true,
        ),
        "prior comparison has incomplete or incorrect audit-roster denominators"
    );
    let adjudication_sha256 = match (&evidence.adjudication, &comparison["adjudication_sha256"]) {
        (Some(path), Value::String(expected)) => {
            let bytes = read(&resolve(root, path), "prior audit adjudication")?;
            let actual = protocol::digest(&bytes);
            ensure!(
                &actual == expected,
                "prior adjudication differs from the comparison pin"
            );
            let parsed = ib_v6::audit::parse_adjudications(&bytes)?;
            ensure!(
                comparison["adjudications"] == parsed.len(),
                "prior comparison adjudication count differs from its file"
            );
            Some(actual)
        }
        (None, Value::Null) => {
            ensure!(
                comparison["adjudications"] == 0,
                "prior comparison reports adjudications without a pinned file"
            );
            None
        }
        _ => anyhow::bail!("prior adjudication input does not match the comparison"),
    };

    let prefix = registry_prefix_at_head(registry_bytes, registry_head)?;
    let registry_entries = prefix.len();
    let prefix_sessions = prefix.sessions();
    let prior_prefix: Vec<_> = prefix_sessions
        .iter()
        .filter(|session| session.corpus == pack_sha256)
        .cloned()
        .collect();
    let prior_final: Vec<_> = registry
        .sessions()
        .into_iter()
        .filter(|session| session.corpus == pack_sha256)
        .collect();
    ensure!(
        prior_final == prior_prefix,
        "prior comparison prefix does not account for every registration and lock of its corpus"
    );
    let roster = company_digests(&pack.companies)?;
    for session in &prior_prefix {
        ensure!(
            roster.get(&session.company) == Some(&session.company_sha256),
            "prior registry contains a company outside the prior pack or with different bytes"
        );
    }
    let numbers = |field: &str| {
        comparison[field]
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
    };
    let scripted = prior_prefix
        .iter()
        .filter(|session| session.transport == "scripted")
        .count();
    let boundary = prior_prefix
        .iter()
        .filter(|session| session.transport == "process_boundary" && session.lock_sha256.is_some())
        .count();
    let locked = prior_prefix
        .iter()
        .filter(|session| session.lock_sha256.is_some())
        .count();
    let without_lock = prior_prefix
        .iter()
        .filter(|session| session.lock_sha256.is_none())
        .count();
    let unmatched = numbers("companies_without_an_outright_boundary_match")
        .context("prior comparison omits its unmatched company count")?;
    let blocking = numbers("findings_blocking")
        .context("prior comparison omits its blocking finding count")?;
    // Unlocked registrations are each a finding: blocking, or (under the corroborated
    // derivation rule) cleared by a ruling. Earlier comparisons report no cleared ones.
    let cleared_without_lock = match comparison.get("findings_by_class") {
        None => Some(0),
        Some(classes) => classes["no_lock"]["cleared"]
            .as_u64()
            .and_then(|value| usize::try_from(value).ok()),
    }
    .context("prior comparison has an invalid cleared unlocked-session count")?;
    let registered_companies: BTreeSet<&str> = prior_prefix
        .iter()
        .map(|session| session.company.as_str())
        .collect();
    let missing_companies = roster
        .keys()
        .filter(|company| !registered_companies.contains(company.as_str()))
        .count();
    ensure!(
        numbers("companies") == Some(pack.audit_company_count())
            && unmatched <= pack.audit_company_count()
            && unmatched >= missing_companies
            && numbers("sessions") == Some(prior_prefix.len())
            && numbers("registry_entries") == Some(prefix.len())
            && numbers("sessions_of_other_corpora")
                == Some(prefix_sessions.len() - prior_prefix.len())
            && comparison["scripted_sessions"]["count"] == scripted
            && numbers("sessions_without_lock") == Some(without_lock)
            && blocking.checked_add(cleared_without_lock) >= Some(without_lock)
            && (!comparison["passed"].as_bool().unwrap_or(false)
                || registered_companies == roster.keys().map(String::as_str).collect()),
        "prior comparison counts differ from its registered prefix and roster"
    );
    ensure!(
        comparison["scripted_sessions"]["count"] == scripted
            && numbers("boundary_sessions_verified_from_process_receipts") == Some(boundary)
            && numbers("locks_reproduced_from_session_journals") == Some(locked)
            && comparison["passed"] == (unmatched == 0 && blocking == 0),
        "prior comparison outcome does not match its verified session counts"
    );

    Ok(VerifiedPriorAudit {
        projection: PriorAuditProjection {
            tier: prior.tier.to_owned(),
            pack_sha256: pack_sha256.clone(),
            custody_sha256: evidence.custody_sha256,
            comparison_sha256: evidence.comparison_sha256,
            adjudication_sha256,
            registry_head: registry_head.to_owned(),
            source_manifest_sha256: prior.source_manifest_sha256,
            driver_sha256: prior.driver_sha256,
            company_count: pack.audit_company_count(),
            session_count: prior_prefix.len(),
            comparison_passed: comparison["passed"].as_bool().unwrap_or(false),
            replaced_by_pack_sha256: evidence.replaced_by_pack_sha256,
        },
        roster,
        registry_entries,
    })
}

/// Parse the exact registry prefix named by a previous custody record. The complete current
/// registry is parsed separately, so this only selects and verifies a historical boundary.
fn registry_prefix_at_head(bytes: &[u8], expected_head: &str) -> Result<ib_v6::audit::Registry> {
    if expected_head == ib_v6::audit::REGISTRY_GENESIS {
        return ib_v6::audit::Registry::parse(b"");
    }
    let mut prefix = Vec::new();
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        let content = line.strip_suffix(b"\n").unwrap_or(line);
        prefix.extend_from_slice(line);
        if protocol::digest(content) == expected_head {
            return ib_v6::audit::Registry::parse(&prefix);
        }
    }
    anyhow::bail!("prior custody registry head is not a prefix of the append-only registry")
}

/// Map the exact public company IDs to the digests used by `audit derive` registration.
fn company_digests(companies: &[companies::DevCompany]) -> Result<BTreeMap<String, String>> {
    let mut roster = BTreeMap::new();
    for company in companies {
        let digest = protocol::digest(serde_json::to_vec(company)?);
        ensure!(
            roster.insert(company.id.clone(), digest).is_none(),
            "an audit corpus repeats a company ID"
        );
    }
    Ok(roster)
}

/// Every registration must belong to a known corpus and resolve to that corpus's actual
/// current company bytes. Multiple registrations for a company remain valid retries.
fn validate_registered_corpora(
    registry: &ib_v6::audit::Registry,
    corpora: &BTreeMap<String, BTreeMap<String, String>>,
    require_complete: &BTreeSet<String>,
) -> Result<()> {
    let sessions = registry.sessions();
    ensure!(
        sessions.iter().all(|s| s.conditional_pins.is_none()),
        "experimental conditional audit sessions cannot be used as release evidence"
    );
    validate_corpus_rosters(registry, corpora, require_complete)
}

fn validate_corpus_rosters(
    registry: &ib_v6::audit::Registry,
    corpora: &BTreeMap<String, BTreeMap<String, String>>,
    require_complete: &BTreeSet<String>,
) -> Result<()> {
    let sessions = registry.sessions();
    let mut present: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for session in &sessions {
        let roster = corpora.get(&session.corpus).context(
            "audit registry contains an unknown corpus; precommit accepts only public Dev, the two current packs, and evidence-linked prior private packs",
        )?;
        let expected = roster
            .get(&session.company)
            .context("audit registry contains a company outside its registered corpus")?;
        ensure!(
            expected == &session.company_sha256,
            "audit registry company digest differs from the current registered corpus"
        );
        present
            .entry(session.corpus.clone())
            .or_default()
            .insert(session.company.clone());
    }
    for corpus in require_complete {
        let roster = corpora
            .get(corpus)
            .context("comparison names an unknown audit corpus")?;
        let actual = present.get(corpus).cloned().unwrap_or_default();
        let expected: BTreeSet<String> = roster.keys().cloned().collect();
        ensure!(
            actual == expected,
            "audit registry does not contain exactly every company in the compared corpus"
        );
    }
    Ok(())
}

/// A clean-room comparison covers its audit corpus: it compared every session the pinned
/// registry holds for that corpus, counted the rest as other corpora, reproduced every
/// registered lock from its journal and verified every locked process-boundary session from
/// its process receipts, and every expected company has such a session. How
/// many companies matched outright, and how many sessions were abandoned unlocked or locked
/// malformed, is disclosed, not gated (owner ruling 2026-12-06).
/// Checked at precommit, where the registry and current corpus roster are supplied.
fn covers_registered_sessions(
    bytes: &[u8],
    registry: &ib_v6::audit::Registry,
    corpus_id: &str,
    expected: &BTreeMap<String, String>,
) -> Result<()> {
    let comparison: Value = serde_json::from_slice(bytes)
        .map_err(|_| anyhow!("clean-room attestation is not valid"))?;
    let registered = registry.sessions();
    ensure!(
        registered.iter().all(|s| s.conditional_pins.is_none()),
        "experimental conditional audit sessions cannot be used as release evidence"
    );
    let corpus: Vec<_> = registered
        .iter()
        .filter(|session| session.corpus == corpus_id)
        .collect();
    let companies: BTreeSet<&str> = corpus
        .iter()
        .map(|session| session.company.as_str())
        .collect();
    let scripted = corpus
        .iter()
        .filter(|session| session.transport == "scripted")
        .count();
    let number = |value: &Value| value.as_u64().and_then(|n| usize::try_from(n).ok());
    let expected_companies: BTreeSet<&str> = expected.keys().map(String::as_str).collect();
    ensure!(
        number(&comparison["sessions"]) == Some(corpus.len())
            && number(&comparison["registry_entries"]) == Some(registry.len())
            && number(&comparison["sessions_of_other_corpora"])
                == Some(registered.len() - corpus.len())
            && number(&comparison["scripted_sessions"]["count"]) == Some(scripted)
            && number(&comparison["companies"]) == Some(expected.len())
            && number(&comparison["companies_without_an_outright_boundary_match"])
                .is_some_and(|unmatched| unmatched <= expected.len())
            && companies == expected_companies,
        "clean-room comparison does not cover every session the audit registry holds for \
         this corpus and every expected company of the corpus"
    );
    // A scripted session is never determinacy evidence: every company needs a locked
    // process-boundary session, and the comparison must have verified each one. A session
    // registered but never locked (an abandoned derive) and a locked envelope compare
    // could not parse (malformed) are disclosed counts, not gates (owner ruling 2026-12-06).
    let locked = corpus
        .iter()
        .filter(|session| session.lock_sha256.is_some())
        .count();
    let mut boundary_by_company: BTreeMap<&str, usize> = BTreeMap::new();
    for session in &corpus {
        if session.transport == ib_v6::audit::BOUNDARY_TRANSPORT && session.lock_sha256.is_some() {
            *boundary_by_company
                .entry(session.company.as_str())
                .or_default() += 1;
        }
    }
    let boundary_companies: BTreeSet<&str> = boundary_by_company.keys().copied().collect();
    // Compare counts a registered lock as either parsed (`sessions_locked`) or malformed.
    // A malformed lock still counts as the company's locked session; the count is published
    // and the per-company detail is in the comparison's detail file.
    ensure!(
        number(&comparison["locks_reproduced_from_session_journals"]) == Some(locked)
            && number(&comparison["sessions_locked"])
                .zip(number(&comparison["sessions_malformed"]))
                .is_some_and(|(parsed, malformed)| parsed + malformed == locked)
            && number(&comparison["sessions_without_lock"]) == Some(corpus.len() - locked)
            && number(&comparison["boundary_sessions_verified_from_process_receipts"])
                == Some(boundary_by_company.values().sum())
            && boundary_companies == expected_companies,
        "clean-room comparison lock counts differ from the registry, or a company has no \
         locked process-boundary session verified from its process receipts"
    );
    Ok(())
}

/// The spec line each coverage gap answers to.
/// The coverage gaps a seal reports as unmet. Under an owner private evidence certification
/// (amendment 2026-12-10) the custody gap alone is closed: no custody record exists, and the
/// production manifest checked is the one the precommit binds by the certification's digest.
fn unmet_rows(gaps: &[coverage::Gap], certified_private: bool) -> Vec<Value> {
    gaps.iter()
        .filter(|gap| {
            !(certified_private
                && gap.witness == "productions"
                && gap.reason == UNBOUND_PRODUCTIONS_GAP)
        })
        .map(unmet_row)
        .collect()
}
/// The reason `v6 coverage` gives when no custody record binds the production manifest.
const UNBOUND_PRODUCTIONS_GAP: &str =
    "the production manifest is not bound to a schema-v2 custody record";
fn unmet_row(gap: &coverage::Gap) -> Value {
    let line = match gap.witness.as_str() {
        "productions" => "L381",
        "industry" => "L200",
        matrix::OBLIGATION_GAP_WITNESS => "L377",
        id => coverage::witness_map()
            .witnesses
            .iter()
            .find(|witness| witness.id == id)
            .map_or("unmapped", |witness| witness.spec_line.as_str()),
    };
    json!({"spec_line":line,"witness":gap.witness,"arm":gap.arm,"reason":gap.reason})
}
fn counts(pack: &audit_pack::Pack) -> Result<CoverageCounts> {
    let mut counts = CoverageCounts {
        companies: u32::try_from(pack.companies.len())?,
        posture_counts: [0; 3],
        active_domain_counts: [0; 8],
        active_domain_cardinality_counts: [0; 9],
        industry_pattern_cells: 0,
    };
    let mut cells = BTreeSet::new();
    for company in &pack.companies {
        let posture = ["greenfield", "replatform", "incident_repair"]
            .iter()
            .position(|posture| *posture == company.posture)
            .context("unknown posture")?;
        counts.posture_counts[posture] += 1;
        let domains: BTreeSet<_> = company.active_domains.iter().collect();
        ensure!(
            domains.len() == company.active_domains.len(),
            "repeated active domain"
        );
        for domain in &domains {
            *counts
                .active_domain_counts
                .get_mut(usize::from(**domain).wrapping_sub(1))
                .context("unknown active domain")? += 1;
        }
        *counts
            .active_domain_cardinality_counts
            .get_mut(domains.len())
            .context("too many active domains")? += 1;
        cells.insert((&company.industry, &company.operating_pattern));
    }
    counts.industry_pattern_cells = u32::try_from(cells.len())?;
    Ok(counts)
}
/// The precommitted plan carries no company IDs, so it is compared with the pack's
/// own inventory position by position with every ID rewritten to its ordinal.
fn plan_matches(plan: &PublicTierPlan, pack: &audit_pack::Pack) -> Result<bool> {
    let ordinal = |entries: &[gates::InventoryEntry]| -> Result<Value> {
        let mut rows = serde_json::to_value(entries)?;
        for (index, row) in rows.as_array_mut().into_iter().flatten().enumerate() {
            row["id"] = json!(index);
        }
        Ok(rows)
    };
    Ok(plan.tier == pack.tier
        && ordinal(&plan.companies)? == ordinal(&gates::company_inventory(&pack.companies))?)
}

/// `(exe, tier, name, expected core count, source pin, driver pin, jobs)`.
pub(super) type TierVerifier =
    fn(&Path, &Tier, &str, usize, &str, &str, usize) -> Result<TierEvidence>;

/// Create the kernel's redraw workspace inside operator custody.
fn redraw_workspace(root: &Path, parent: &Path) -> Result<tempfile::TempDir> {
    let parent = parent
        .canonicalize()
        .context("draw workspace parent unavailable")?;
    ensure!(
        parent.is_dir() && !parent.starts_with(root.canonicalize()?),
        "draw workspace needs a custody directory outside the checkout"
    );
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        ensure!(
            fs::metadata(&parent)?.permissions().mode() & 0o077 == 0,
            "draw workspace parent must be owner-only"
        );
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder
        .prefix("v6-draw-")
        .tempdir_in(parent)
        .context("draw workspace unavailable")
}

#[cfg(all(test, unix))]
#[test]
fn redraw_workspace_stays_in_private_custody() {
    let checkout = tempfile::tempdir().unwrap();
    let custody = tempfile::tempdir().unwrap();
    fs::set_permissions(custody.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let workspace = redraw_workspace(checkout.path(), custody.path()).unwrap();
    let path = workspace.path().canonicalize().unwrap();
    assert_eq!(
        path.parent().unwrap(),
        custody.path().canonicalize().unwrap()
    );
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    drop(workspace);
    assert!(!path.exists());
    assert!(redraw_workspace(checkout.path(), checkout.path()).is_err());
    fs::set_permissions(custody.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(redraw_workspace(checkout.path(), custody.path()).is_err());
    assert!(redraw_workspace(checkout.path(), &custody.path().join("missing")).is_err());
}

fn build(
    root: &Path,
    exe: &Path,
    args: BuildArgs,
    witness: Option<&dyn TimeWitness>,
    verify: TierVerifier,
    panel_runner: matrix::PanelRunner,
) -> Result<(Value, u8)> {
    let tier = args.tier.as_str();
    let count = if tier == "v6_lite" { 24 } else { 72 };
    let precommit_path = resolve(root, &args.precommit);
    let record = read_precommit(&precommit_path, &args.precommit_sha256)?;
    mode(&record, args.rehearsal)?;
    ensure!(
        !record.sealing
            || (record.release_calibration_sha256.is_some()
                && record.release_review_sha256.is_some()),
        "a sealing build requires committed release calibration and review evidence"
    );
    ensure!(
        record.version == pack::STREAM_VERSION,
        "precommit names a stream version this kernel does not seal"
    );
    let committed = record.tier(tier).map_err(text)?;
    let published = if record.sealing {
        Some(publication(root, &record, &args.publication, witness)?)
    } else {
        ensure!(
            args.publication.is_empty(),
            "a rehearsal-mode record has no publication evidence"
        );
        None
    };
    custody::verify_source(
        &resolve(root, &args.source_manifest),
        &record.source_manifest_sha256,
    )?;
    ensure!(
        protocol::digest(read(exe, "driver executable")?) == record.driver_sha256,
        "this executable is not the precommitted driver"
    );
    // The materialization is never taken on the receipt's word: build draws again with
    // the pinned generator, key and verified round, twice, and seals only its own bytes.
    let receipt_path = resolve(root, &args.build_receipt);
    let scratch_parent = args
        .redraw_scratch_dir
        .as_ref()
        .map(|path| resolve(root, path));
    let scratch = redraw_workspace(
        root,
        scratch_parent.as_deref().unwrap_or(
            receipt_path
                .parent()
                .context("build receipt directory missing")?,
        ),
    )?;
    let redraw = scratch.path().join("draw");
    let (randomness, files) = draw(root, &record, &precommit_path, &args.draw, &redraw)?;
    let (beacon_id, beacon_sha256) = beacon_identity(&record, &randomness);
    let receipt_bytes = read(&receipt_path, "build receipt")?;
    let receipt: Value = serde_json::from_slice(&receipt_bytes)
        .map_err(|_| anyhow!("build receipt is not valid"))?;
    ensure!(
        receipt["schema"] == BUILD_RECEIPT_SCHEMA
            && receipt["sealing"] == record.sealing
            && receipt["precommit_sha256"] == args.precommit_sha256
            && receipt["round"] == record.round
            && receipt["beacon_sha256"] == beacon_sha256
            && receipt["generator_binary_sha256"] == record.generator_binary_sha256
            && receipt["key_commitment"] == record.key_commitment
            && receipt["runs"] == 2
            && receipt["identical"] == true
            && receipt["files"] == json!(receipt_files(&files)),
        "build receipt is not the materialization of this precommit and beacon"
    );
    let pack_path = redraw.join("pack").join(format!("{tier}.json"));
    let pack_bytes = read(&pack_path, "ranked pack")?;
    let draw_ledger = read(&redraw.join("pack").join(DRAW_LEDGER), "draw ledger")?;
    let pack_sha256 = attestation::sealed_pack_digest(&pack_bytes);
    // Every gate receipt of the drawn pack is recomputed, never read as a claim.
    let evidence = verify(
        exe,
        &Tier {
            pack: pack_path.clone(),
            pack_sha256: pack_sha256.clone(),
            audit_dir: resolve(root, &args.audit_dir),
            summary_sha256: args.audit_summary_sha256.clone(),
            productions_sha256: None,
            audit_production_index_sha256: None,
        },
        tier,
        count,
        &record.source_manifest_sha256,
        &record.driver_sha256,
        usize::from(args.jobs),
    )?;
    ensure!(
        evidence.pack.companies.len() == count
            && [
                evidence.worlds.len(),
                evidence.reachability.len(),
                evidence.oracle.len()
            ] == [count; 3],
        "audit evidence does not cover every company"
    );
    let plan_bytes = read(&resolve(root, &args.plan), "tier plan")?;
    ensure!(
        protocol::digest(&plan_bytes) == committed.plan_sha256
            && plan_matches(&serde_json::from_slice(&plan_bytes)?, &evidence.pack)?,
        "materialized pack does not follow the precommitted tier plan"
    );
    let episodes = evidence
        .pack
        .companies
        .iter()
        .map(|company| {
            let backend = PublicWorkbench::new(exe, company);
            Ok(protocol::digest(serde_json::to_vec(&(
                backend.opening(),
                backend.discovery(),
                companies::starter_program(company),
            ))?))
        })
        .collect::<Result<Vec<_>>>()?;
    let episode_sha256 = protocol::digest(serde_json::to_vec(
        &json!({"domain":"identitybench/v6/episodes/v1","companies":episodes}),
    )?);
    let oracle_sha256 = protocol::digest(serde_json::to_vec(
        &json!({"domain":"identitybench/v6/oracles/v1","companies":evidence.oracle}),
    )?);
    let counts = counts(&evidence.pack)?;

    // The matrix `v6 coverage` wrote is accepted only as the exact bytes recomputed here
    // from the drawn pack, its audit and the pinned proof-panel, production and custody
    // receipts; no field of it is read as a claim.
    // The production index is read from build's own redraw, pinned by that draw's digest,
    // and the proof-panel evidence is re-executed: neither is taken on the operator's word.
    let receipts = args.receipts.resolved(root);
    let index_name = matrix::production_index_name(tier);
    let index_path = redraw.join("pack").join(&index_name);
    let index_sha256 = &files
        .get(&index_name)
        .context("the draw holds no production index for this tier")?
        .0;
    // A rehearsal-mode record may be built from the ranked replay summary alone: without
    // proof-panel evidence and a coverage matrix, nothing of either is bound.
    let replay_only = receipts.proof_panel_evidence.is_none() && args.coverage_matrix.is_none();
    ensure!(
        !replay_only || !record.sealing,
        "a sealing build needs the coverage matrix and proof-panel evidence"
    );
    // Amendment 2026-12-10: an owner-certified private evidence record has no custody record.
    // The drawn pack's coverage is computed as for every seal, against the production manifest
    // the precommit binds by the certification's digest instead of a custody listing.
    let certified_private = record.private_evidence.as_ref();
    ensure!(
        certified_private.is_none()
            || (receipts.productions.is_some() && receipts.custody.is_none()),
        "an owner-certified private evidence seal checks the drawn pack against the precommitted \
         production manifest and takes no custody receipt"
    );
    let computed = if replay_only {
        matrix::Computed {
            matrix: json!({}),
            detail: Value::Null,
            gaps: Vec::new(),
            audit_pack_sha256: None,
            custody: None,
            reexecution: Value::Null,
            reexecution_receipt: None,
        }
    } else {
        matrix::compute(
            &matrix::MatrixInputs {
                exe,
                pack: &pack_path,
                pack_sha256: &pack_sha256,
                audit_dir: &resolve(root, &args.audit_dir),
                summary_sha256: &args.audit_summary_sha256,
                source_manifest: &resolve(root, &args.source_manifest),
                production_index: Some((&index_path, index_sha256)),
                jobs: usize::from(args.jobs),
            },
            &receipts,
            panel_runner,
        )?
    };
    ensure!(
        !record.sealing || computed.matrix["independent_targeting"]["evidence_current"] == true,
        "new real seals require current independently targeted evidence and source contract pins"
    );
    let direct_precommit = serde_json::to_value(&record)?["direct_obligations"].clone();
    ensure!(
        !record.sealing
            || computed.matrix["independent_targeting"]["target_contract_sha256"]
                == direct_precommit["dev"]["target_contract_sha256"],
        "strict matrix contract differs from the precommitted direct obligation proof"
    );
    // Operator ruling 2026-12-05: the drawn tier's direct counts are stated as a disclosure,
    // never as a pass; the Dev direct gate and the precommitted projection sit beside them.
    let disclosed = &computed.matrix["independent_targeting"];
    let direct_obligations = if replay_only {
        Value::Null
    } else {
        json!({"scope":DIRECT_DISCLOSURE_SCOPE,
        "basis":"operator ruling 2026-12-05: SPEC-v6 §9 step 2 direct evidence is the public Dev gate; §9 step 4 gates private tiers",
        "expected":disclosed["expected"],"covered":disclosed["covered"],"missing":disclosed["missing_count"],
        "detail_sha256":disclosed["detail_sha256"],"evidence_current":disclosed["evidence_current"],
        "target_contract_sha256":disclosed["target_contract_sha256"],
        "dev":{"scope":"hard_gate","status":if record.sealing {"passed"} else {"not_assessed"},
            "evidence_sha256":direct_precommit["dev"]["evidence_sha256"],
            "target_contract_sha256":direct_precommit["dev"]["target_contract_sha256"]},
        "precommit":direct_precommit})
    };
    let coverage_matrix_sha256 = match &args.coverage_matrix {
        Some(path) => {
            let matrix_bytes = read(&resolve(root, path), "coverage matrix")?;
            ensure!(
                !replay_only && matrix_bytes == matrix::matrix_bytes(&computed.matrix)?,
                "coverage matrix is not the one `v6 coverage` computes from these receipts"
            );
            Some(protocol::digest(&matrix_bytes))
        }
        None => {
            ensure!(
                replay_only,
                "proof-panel evidence needs its coverage matrix"
            );
            None
        }
    };
    // A manifest or custody record that is checked must be the precommitted one.
    ensure!(
        receipts
            .productions_sha256
            .as_ref()
            .is_none_or(|manifest| *manifest == committed.productions_sha256)
            && computed
                .audit_pack_sha256
                .as_ref()
                .is_none_or(|corpus| *corpus == committed.audit_pack_sha256)
            && computed.custody.as_ref().is_none_or(|custody| {
                custody.tier == tier
                    && custody.productions_sha256.as_ref() == Some(&committed.productions_sha256)
                    && custody.audit_session_registry_head.as_ref()
                        == Some(&record.audit_session_registry_head)
            }),
        "coverage receipts name another audit corpus, production manifest or session registry"
    );
    let mut unmet = unmet_rows(&computed.gaps, certified_private.is_some());
    let public_only = record.schema == PRECOMMIT_SCHEMA_V6;
    let clean_room_bytes = match (
        committed.clean_room_comparison_sha256.as_deref(),
        &args.clean_room_attestation,
    ) {
        (None, None) if public_only => None,
        (None, _) => bail!("a public Dev audit supplies no private clean-room attestation"),
        (Some(REHEARSAL_NO_CLEAN_ROOM), Some(_)) => bail!(
            "this rehearsal precommit records that no clean-room comparison was performed for {tier}; no attestation can be supplied"
        ),
        (Some(REHEARSAL_NO_CLEAN_ROOM), None) => {
            unmet.push(
                json!({"spec_line":"L381","witness":"clean_room_audit","arm":"row",
                "reason":"rehearsal: no clean-room comparison was performed"}),
            );
            None
        }
        (Some(pin), Some(path)) => {
            let bytes = read(&resolve(root, path), "clean-room attestation")?;
            ensure!(
                protocol::digest(&bytes) == pin,
                "clean-room attestation is not the comparison the precommit pins for this tier"
            );
            clean_room(
                &bytes,
                "audit_pack",
                Some(&committed.audit_pack_sha256),
                &record.audit_session_registry_head,
                &record.driver_sha256,
            )?;
            if record.sealing {
                require_passing_clean_room(&bytes)?;
            }
            Some(bytes)
        }
        (Some(_), None) => {
            unmet.push(
                json!({"spec_line":"L381","witness":"clean_room_audit","arm":"row",
                "reason":"no clean-room audit attestation was supplied"}),
            );
            None
        }
    };
    // Preserve the comparison verdict and counts in the coverage disclosure.
    let clean_room_disclosure = clean_room_bytes.as_deref().map(clean_room_disclosure);
    let clean_room_sha256 = clean_room_bytes.as_deref().map(protocol::digest);
    let sum = |field: &str| -> Option<u64> {
        evidence
            .reachability
            .iter()
            .map(|slot| slot[field].as_u64())
            .sum()
    };
    let rows: Vec<Value> = match computed.matrix["witnesses"].as_array() {
        Some(rows) => rows.as_slice(),
        None if replay_only => &[],
        None => anyhow::bail!("coverage matrix witnesses missing"),
    }
    .iter()
    .map(
        |row| json!({"witness":row["witness"],"positive":row["positive"],"adverse":row["adverse"]}),
    )
    .collect();
    let summary = &evidence.summary;
    let coverage_schema = if public_only {
        SEAL_COVERAGE_SCHEMA_V3
    } else {
        SEAL_COVERAGE_SCHEMA
    };
    let mut coverage = json!({"schema":coverage_schema,"tier":tier,"sealing":record.sealing,"rehearsal":!record.sealing,
        "precommit_sha256":args.precommit_sha256,"pack_sha256":pack_sha256,"counts":counts,
        "posture_domain_coverage":summary["posture_domain_coverage"],
        "world_size":{"discovery_limit_bytes":gates::DISCOVERY_LIMIT,"starter_limit_bytes":gates::STARTER_LIMIT,
            "max_discovery_bytes":evidence.worlds.iter().map(|world| world.discovery_bytes).max(),
            "max_starter_bytes":evidence.worlds.iter().map(|world| world.starter_bytes).max()},
        "reachability":{"companies":count,"max_reference_turns":summary["max_reference_turns"],
            "max_reference_request_bytes":summary["max_reference_request_bytes"],
            "max_reference_results_bytes":summary["max_reference_results_bytes"],
            "evidence_pages":sum("evidence_pages"),"projected_rows":sum("projected_rows")},
        "audit_summary_sha256":args.audit_summary_sha256,"build_receipt_sha256":protocol::digest(&receipt_bytes),
        "draw_ledger_sha256":protocol::digest(&draw_ledger),
        "voided_precommits":published.as_ref().map_or(0, |published| published.voided),
        "audit_pack_sha256":committed.audit_pack_sha256,"productions_sha256":committed.productions_sha256,
        "audit_session_registry_head":record.audit_session_registry_head,
        "custody_sha256":receipts.custody_sha256,
        "proof_panel_evidence_sha256":receipts.proof_panel_evidence_sha256,
        "proof_panel_reexecuted_sha256":computed.matrix["proof_panel_reexecuted_sha256"],
        "production_index_sha256":index_sha256,
        "witness_map_sha256":protocol::digest(coverage::WITNESS_MAP_JSON),
        "coverage_matrix_sha256":coverage_matrix_sha256,"witness_rows":rows,
        "audit_production_index_sha256":committed.audit_production_index_sha256,
        "production_index":matrix::PRODUCTION_INDEX_BASIS,
        "coverage_disclosures":computed.matrix["disclosures"],
        "independent_targeting":computed.matrix["independent_targeting"],
        "precommit_schema":record.schema,
        "driver_sha256":record.driver_sha256,"source_manifest_sha256":record.source_manifest_sha256,
        "direct_obligations":direct_obligations,
        "reexecution":computed.reexecution,
        "obligation_panel":computed.matrix["obligation_panel"],
        "partial_waivers":coverage::V6_0_PARTIAL_WAIVERS,
        "not_exercised":coverage::NOT_EXERCISED,"clean_room_attestation_sha256":clean_room_sha256,
        "clean_room":clean_room_state(committed),"clean_room_disclosure":clean_room_disclosure,
        "unmet":unmet});
    if public_only {
        coverage["dev_clean_room_comparison_sha256"] =
            json!(record.dev_clean_room_comparison_sha256);
        if let Some(certification) = &record.public_audit {
            coverage["public_audit"] = json!(certification);
        }
        if let Some(certification) = &record.calibration {
            coverage["calibration"] = json!(certification);
        }
        if let Some(certification) = &record.private_evidence {
            coverage["private_evidence"] = json!(certification);
        }
    }
    let coverage_bytes = pretty(&coverage)?;
    let payload = SealPayload {
        tier: tier.into(),
        scoring_revision: record.scoring_revision.clone(),
        beacon_id,
        beacon_sha256,
        precommit_sha256: args.precommit_sha256.clone(),
        precommit_receipt_sha256: published.as_ref().map_or_else(
            || "0".repeat(64),
            |published| published.receipt_sha256.clone(),
        ),
        plan_sha256: committed.plan_sha256.clone(),
        pack_commitment_sha256: committed.pack_commitment_sha256.clone(),
        materialization_sha256: pack_sha256,
        episode_sha256,
        oracle_sha256,
        spec_sha256: record.spec_sha256.clone(),
        schema_sha256: record.schema_sha256.clone(),
        public_kernel_revision: record.public_kernel_revision.clone(),
        generator_revision: record.generator_revision.clone(),
        replay_revision: record.replay_revision.clone(),
        reference_tool_revision: record.reference_tool_revision.clone(),
        coverage_sha256: protocol::digest(&coverage_bytes),
        counts,
    };
    let payload_sha256 =
        attestation::payload_sha256(&attestation::canonical_seal(&payload).map_err(text)?);
    let Some(published) = published else {
        // A rehearsal names no receipt and carries no signature, so it is not a seal.
        let mut fields = serde_json::to_value(&payload)?;
        fields["precommit_receipt_sha256"] = Value::Null;
        let rehearsal = json!({"schema":REHEARSAL_SEAL_SCHEMA,"sealing":false,"rehearsal":true,"signed":false,
            "signature_hex":null,"sealed":false,"ranked":false,"clean_room":clean_room_state(committed),
            "payload":fields,"unmet":unmet});
        write_new(&resolve(root, &args.coverage_out), &coverage_bytes, false)?;
        write_new(&resolve(root, &args.out), &pretty(&rehearsal)?, false)?;
        return Ok((
            json!({"artifact":"rehearsal_seal","sealing":false,"rehearsal":true,"signed":false,"sealed":false,
                "ranked":false,"tier":tier,"coverage_sha256":payload.coverage_sha256,"unmet":unmet.len(),
                "clean_room":clean_room_state(committed),"production_index":matrix::PRODUCTION_INDEX_BASIS,
                "publication_eligible":false}),
            0,
        ));
    };
    if !unmet.is_empty() {
        return Ok((
            json!({"artifact":"seal","sealing":true,"sealed":false,"signed":false,"tier":tier,
                "refused":"the coverage record has unmet rows","unmet":unmet,"publication_eligible":false}),
            1,
        ));
    }
    let key = private_input(
        root,
        args.private_key_file
            .as_ref()
            .context("a sealing build needs the operator signing key")?,
        "operator key",
    )?;
    let signed = attestation::sign_seal(payload, &key).map_err(text)?;
    write_new(&resolve(root, &args.coverage_out), &coverage_bytes, false)?;
    write_new(&resolve(root, &args.out), &pretty(&signed)?, false)?;
    Ok((
        json!({"artifact":"signed_seal","sealing":true,"rehearsal":false,"signed":true,"tier":tier,
            "payload_sha256":payload_sha256,"precommit_sha256":args.precommit_sha256,
            "coverage_sha256":signed.payload.coverage_sha256,"voided_precommits":published.voided,
            "timestamp_unix_time":published.timestamp_unix_time,"publication_eligible":false}),
        0,
    ))
}

/// Public inputs of `attest verify-seal`: everything a third party holds.
pub(super) struct PublicSeal<'a> {
    pub(super) seal: &'a Path,
    pub(super) public_key: &'a [u8; 32],
    pub(super) tier: &'a str,
    pub(super) payload_sha256: &'a str,
    pub(super) precommit: &'a Path,
    pub(super) precommit_sha256: &'a str,
    pub(super) beacon_record: &'a Path,
    pub(super) coverage: &'a Path,
    pub(super) publication: &'a PublicationArgs,
}
/// Checks a signed seal against the published precommit, ledger, receipt, timestamp,
/// beacon round and coverage record, then against the pinned key and payload digest.
/// Episode and oracle digests are private-pack claims and stay bound by signature only.
pub(super) fn verify_public(
    root: &Path,
    input: &PublicSeal<'_>,
    witness: Option<&dyn TimeWitness>,
) -> Result<Value> {
    let seal = read_signed_seal(input.seal)?;
    let payload = &seal.payload;
    let record = read_precommit(input.precommit, input.precommit_sha256)?;
    let committed = record.tier(input.tier).map_err(text)?;
    // A rehearsal-mode record carries no publication evidence.
    let published = if record.sealing {
        Some(publication(root, &record, input.publication, witness)?)
    } else {
        ensure!(
            input.publication.is_empty(),
            "a rehearsal-mode record has no publication evidence"
        );
        None
    };
    let receipt_sha256 = published.as_ref().map_or_else(
        || "0".repeat(64),
        |published| published.receipt_sha256.clone(),
    );
    let voided = published.as_ref().map_or(0, |published| published.voided);
    let randomness = verified_beacon(input.beacon_record, &record)?;
    let (beacon_id, beacon_sha256) = beacon_identity(&record, &randomness);
    ensure!(
        payload.beacon_id == beacon_id
            && payload.precommit_receipt_sha256 == receipt_sha256
            && payload.plan_sha256 == committed.plan_sha256
            && payload.pack_commitment_sha256 == committed.pack_commitment_sha256
            && payload.spec_sha256 == record.spec_sha256
            && payload.schema_sha256 == record.schema_sha256
            && payload.public_kernel_revision == record.public_kernel_revision
            && payload.generator_revision == record.generator_revision
            && payload.replay_revision == record.replay_revision
            && payload.reference_tool_revision == record.reference_tool_revision,
        "seal differs from its published precommit, receipt or beacon round"
    );
    let coverage_bytes = read(input.coverage, "seal coverage record")?;
    let coverage: Value = serde_json::from_slice(&coverage_bytes)
        .map_err(|_| anyhow!("seal coverage record is not valid"))?;
    let public_only = record.schema == PRECOMMIT_SCHEMA_V6;
    let coverage_schema = if public_only {
        SEAL_COVERAGE_SCHEMA_V3
    } else if record.schema == PRECOMMIT_SCHEMA_V5 || !record.sealing {
        SEAL_COVERAGE_SCHEMA
    } else {
        SEAL_COVERAGE_SCHEMA_V1
    };
    ensure!(
        !matches!(
            record.schema.as_str(),
            PRECOMMIT_SCHEMA_V5 | PRECOMMIT_SCHEMA_V6
        ) || coverage["direct_obligations"]["precommit"]
            == serde_json::to_value(&record.direct_obligations)?,
        "seal coverage direct disclosure is not bound to the published precommit"
    );
    ensure!(
        protocol::digest(&coverage_bytes) == payload.coverage_sha256
            && coverage["schema"] == coverage_schema
            && coverage["tier"] == input.tier
            && coverage["sealing"] == record.sealing
            && coverage["precommit_sha256"] == input.precommit_sha256
            && coverage["pack_sha256"] == payload.materialization_sha256
            && coverage["counts"] == serde_json::to_value(&payload.counts)?
            && coverage["voided_precommits"] == voided
            && coverage["audit_pack_sha256"] == committed.audit_pack_sha256.as_str()
            && coverage["productions_sha256"] == committed.productions_sha256.as_str()
            && coverage["audit_session_registry_head"]
                == record.audit_session_registry_head.as_str()
            && coverage["partial_waivers"] == json!(coverage::V6_0_PARTIAL_WAIVERS)
            && coverage["clean_room_attestation_sha256"]
                == json!(
                    committed
                        .clean_room_comparison_sha256
                        .as_deref()
                        .filter(|pin| *pin != REHEARSAL_NO_CLEAN_ROOM)
                )
            && (!public_only
                || (coverage["precommit_schema"] == PRECOMMIT_SCHEMA_V6
                    && coverage["clean_room"] == "public_dev_only"
                    && coverage.get("clean_room_attestation_sha256") == Some(&Value::Null)
                    && coverage.get("clean_room_disclosure") == Some(&Value::Null)
                    && coverage["dev_clean_room_comparison_sha256"]
                        == json!(record.dev_clean_room_comparison_sha256)))
            && coverage["unmet"]
                .as_array()
                .is_some_and(|unmet| unmet.is_empty() || !record.sealing),
        "seal coverage record is not the one the seal binds, or it has unmet rows"
    );
    ensure!(
        coverage.get("public_audit")
            == record
                .public_audit
                .as_ref()
                .map(serde_json::to_value)
                .transpose()?
                .as_ref(),
        "seal coverage public audit disclosure differs from the published precommit"
    );
    ensure!(
        coverage.get("calibration")
            == record
                .calibration
                .as_ref()
                .map(serde_json::to_value)
                .transpose()?
                .as_ref()
            && coverage.get("private_evidence")
                == record
                    .private_evidence
                    .as_ref()
                    .map(serde_json::to_value)
                    .transpose()?
                    .as_ref(),
        "seal coverage owner certifications differ from the published precommit"
    );
    ensure!(
        record.sealing
            || (coverage["driver_sha256"] == record.driver_sha256.as_str()
                && coverage["source_manifest_sha256"] == record.source_manifest_sha256.as_str()),
        "seal coverage build identity differs from the committed driver or source manifest"
    );
    public_build_binding(
        &record.schema,
        &record.driver_sha256,
        &record.source_manifest_sha256,
        &coverage,
    )?;
    let direct_status = if !record.sealing {
        "not_assessed"
    } else {
        public_direct_status(
            &record.schema,
            record
                .direct_obligations
                .as_ref()
                .map(|direct| direct.dev.target_contract_sha256.as_str()),
            &coverage,
        )?
    };
    let verified = attestation::verify_seal(
        &seal,
        input.public_key,
        &SealExpectations {
            tier: input.tier.to_owned(),
            scoring_revision: record.scoring_revision.clone(),
            payload_sha256: input.payload_sha256.to_owned(),
            precommit_sha256: input.precommit_sha256.to_owned(),
            beacon_sha256,
        },
    )
    .map_err(text)?;
    let mut report = serde_json::to_value(verified)?;
    report["pin_source"] = json!("published_precommit");
    report["sealing"] = json!(record.sealing);
    report["round"] = json!(record.round);
    report["voided_precommits"] = json!(voided);
    report["timestamp_unix_time"] = json!(published.map(|published| published.timestamp_unix_time));
    report["direct_obligations"] = if direct_status == "dev_passed_private_disclosed" {
        let disclosed = &coverage["direct_obligations"];
        json!({"status":direct_status,"dev":"hard_gate_passed",
            "tier":{"scope":DIRECT_DISCLOSURE_SCOPE,"expected":disclosed["expected"],
                "covered":disclosed["covered"],"missing":disclosed["missing"]}})
    } else {
        json!({"status":direct_status})
    };
    if let Some(certification) = &record.public_audit {
        report["public_audit"] = json!(certification);
    }
    if let Some(certification) = &record.calibration {
        report["calibration"] = json!(certification);
    }
    if let Some(certification) = &record.private_evidence {
        report["private_evidence"] = json!(certification);
    }
    Ok(report)
}

// All input paths are relative to the private manifest's parent, or absolute.
// The trusted public key is independently supplied on the command line.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProspectiveAuditInputs {
    schema: String,
    registry: PathBuf,
    /// Omitted only under an owner private evidence certification.
    #[serde(default)]
    custody: Option<PathBuf>,
    #[serde(default)]
    custody_sha256: Option<String>,
    dev: AuditReplayCorpus,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditReplayCorpus {
    sessions: PathBuf,
    locks: PathBuf,
    comparison: PathBuf,
    adjudication: Option<PathBuf>,
}

struct VerifiedProspectiveAudit {
    head: String,
    driver_sha256: String,
    /// The custody record's source and digest; `None` under an owner private evidence
    /// certification, which binds no custody record.
    source_manifest_sha256: Option<String>,
    custody_sha256: Option<String>,
    tiers: [custody::TierPins; 2],
    dev_comparison_sha256: String,
    /// The driver that produced the Dev comparison: the sealing driver unless owner-certified.
    comparison_driver_sha256: String,
    certification: Option<PublicAuditCertification>,
    private_evidence: Option<PrivateEvidenceCertification>,
}

impl VerifiedProspectiveAudit {
    fn require_comparison(&self, bytes: &[u8]) -> Result<()> {
        ensure!(
            self.dev_comparison_sha256 == protocol::digest(bytes),
            "clean-room comparison differs from the freshly reexecuted corpus"
        );
        Ok(())
    }

    fn require_record(&self, record: &PrecommitRecord) -> Result<()> {
        ensure!(
            record.sealing
                && record.schema == PRECOMMIT_SCHEMA_V6
                && record.release_calibration_sha256.is_some()
                && record.release_review_sha256.is_some()
                && record.spec_sha256 == protocol::digest(include_bytes!("../../../../SPEC-v6.md"))
                && record.audit_session_registry_head == self.head
                && record.driver_sha256 == self.driver_sha256
                && self
                    .source_manifest_sha256
                    .as_ref()
                    .is_none_or(|source| *source == record.source_manifest_sha256)
                && record.dev_clean_room_comparison_sha256.as_deref()
                    == Some(self.dev_comparison_sha256.as_str())
                && record.public_audit == self.certification
                && record.private_evidence == self.private_evidence
                && [&record.tiers.v6_lite, &record.tiers.v6_deep]
                    .into_iter()
                    .zip(&self.tiers)
                    .all(
                        |(tier, custody)| tier.audit_pack_sha256 == custody.pack_sha256
                            && tier.audit_summary_sha256 == custody.summary_sha256
                            && tier.productions_sha256 == custody.productions_sha256
                            && tier.audit_production_index_sha256
                                == custody.audit_production_index_sha256
                            && tier.clean_room_comparison_sha256.is_none()
                    ),
            "precommit does not bind the current driver, public audit and private offline custody"
        );
        Ok(())
    }
}

// This is only a preliminary scope gate. The comparator independently verifies the
// signed authorization, exact served model, probe, wire receipts and actual matches.
fn prospective_audit_transport_admitted(
    session: &ib_v6::audit::RegisteredSession,
    public_dev: bool,
) -> bool {
    use ib_v6::audit::*;
    match session.transport.as_str() {
        OFFICIAL_ENDPOINT_TRANSPORT => session.admission_sha256.is_some(),
        OFFICIAL_CURSOR_TRANSPORT => session.cursor_adapter_sha256.is_some(),
        OFFICIAL_COPILOT_TRANSPORT => session.copilot_adapter_sha256.is_some(),
        SYNTHETIC_ENDPOINT_TRANSPORT => {
            public_dev
                && session.corpus == DEV_CORPUS
                && session.admission_sha256.is_some()
                && session.auditor.cli == "synthetic_chat_completions"
                && session.auditor.effort == "high"
                && protocol::synthetic_audit_model(&session.auditor.model)
                    .is_some_and(|model| session.auditor.vendor == model.vendor)
        }
        _ => false,
    }
}

fn audit_transport_requires_operator_key(transport: &str) -> bool {
    matches!(
        transport,
        ib_v6::audit::OFFICIAL_ENDPOINT_TRANSPORT | ib_v6::audit::SYNTHETIC_ENDPOINT_TRANSPORT
    )
}

fn reexecute_prospective_audit(
    root: &Path,
    exe: &Path,
    manifest: &Path,
    key: Option<&Path>,
) -> Result<VerifiedProspectiveAudit> {
    use ib_v6::audit::{DEV_CORPUS, Registry};
    let manifest = private_input(root, manifest, "audit replay manifest")?;
    let base = manifest
        .parent()
        .context("audit replay manifest directory missing")?;
    let inputs: ProspectiveAuditInputs =
        serde_json::from_slice(&read(&manifest, "audit replay manifest")?)
            .context("invalid audit replay manifest")?;
    ensure!(
        inputs.schema == "identitybench.v6.prospective-audit-replay.v2",
        "unknown audit replay schema"
    );
    let scratch = tempfile::Builder::new()
        .prefix("v6-audit-compare-")
        .tempdir_in(base)?;
    let frozen_key = if let Some(key) = key {
        let public_key = read(
            &resolve(root, key),
            "independent audit admission public key",
        )?;
        ensure!(
            public_key.len() == 32,
            "audit admission key must contain 32 raw bytes"
        );
        let frozen_key = scratch.path().join("admission.pub");
        fs::write(&frozen_key, public_key)?;
        Some(frozen_key)
    } else {
        None
    };
    let (custody_path, custody_sha256) = inputs
        .custody
        .as_ref()
        .zip(inputs.custody_sha256.as_deref())
        .context("audit replay manifest names no custody record")?;
    let custody = custody::custody_pins(&resolve(base, custody_path), custody_sha256)?;
    let driver_sha256 = protocol::digest(read(exe, "release executable")?);
    ensure!(
        custody.driver_sha256 == driver_sha256,
        "audit custody driver mismatch"
    );
    let registry_path = resolve(base, &inputs.registry);
    let registry = Registry::parse(&read(&registry_path, "audit registry")?)?;
    let head = registry.head();
    ensure!(
        head == custody.audit_session_registry_head,
        "audit registry head differs from custody"
    );
    let sessions = registry.sessions();
    ensure!(
        frozen_key.is_some()
            || sessions
                .iter()
                .all(|s| !audit_transport_requires_operator_key(&s.transport)),
        "endpoint audit sessions require --audit-operator-public-key-file"
    );
    let input = &inputs.dev;
    let output = scratch.path().join("dev");
    let mut command = Command::new(exe);
    command
        .arg("--root")
        .arg(root)
        .args(["v6", "audit", "compare"])
        .arg("--registry")
        .arg(&registry_path)
        .arg("--registry-head")
        .arg(&head)
        .arg("--locks")
        .arg(resolve(base, &input.locks))
        .arg("--sessions")
        .arg(resolve(base, &input.sessions))
        .arg("--out")
        .arg(&output);
    if let Some(key) = &frozen_key {
        command.arg("--endpoint-operator-public-key-file").arg(key);
    }
    let roster = company_digests(&companies::load_dev_companies()?)?;
    let original = read(
        &resolve(base, &input.comparison),
        "Dev clean-room comparison",
    )?;
    let report: Value = serde_json::from_slice(&original)?;
    match (&input.adjudication, report.get("adjudication_sha256")) {
        (Some(path), Some(Value::String(pin))) => {
            command
                .arg("--adjudication")
                .arg(resolve(base, path))
                .arg("--adjudication-sha256")
                .arg(pin);
        }
        (None, Some(Value::Null)) => {}
        _ => bail!("audit adjudication differs from comparison"),
    }
    let pins: ib_v6::audit::ConditionalPins =
        serde_json::from_value(report["conditional_pins"].clone())
            .context("missing conditional-v3 audit framing")?;
    ensure!(
        pins.protocol == "conditional-v3"
            && pins.binary_sha256 == driver_sha256
            && pins.spec_sha256 == protocol::digest(include_bytes!("../../../../SPEC-v6.md"))
            && !roster.is_empty()
            && sessions.iter().all(|session| {
                session.corpus == DEV_CORPUS
                    && prospective_audit_transport_admitted(session, true)
                    && session.conditional_pins.as_ref() == Some(&pins)
                    && roster.get(&session.company) == Some(&session.company_sha256)
            }),
        "audit registry must contain only eligible, current public Dev sessions"
    );
    let locked_companies: BTreeSet<_> = sessions
        .iter()
        .filter(|session| session.lock_sha256.is_some())
        .map(|session| &session.company)
        .collect();
    ensure!(
        locked_companies == roster.keys().collect(),
        "verified independent lock missing for a public Dev company"
    );
    // The authoritative comparison reconstructs the signed and journaled evidence.
    ensure!(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success(),
        "Dev clean-room comparison failed independent reexecution"
    );
    let recomputed = read(&output.join("comparison.json"), "reexecuted comparison")?;
    ensure!(
        recomputed == original,
        "Dev comparison bytes differ after independent reexecution"
    );
    clean_room(&recomputed, DEV_CORPUS, None, &head, &driver_sha256)?;
    require_independent_comparison(
        &report,
        roster.len(),
        sessions.len(),
        sessions
            .iter()
            .filter(|session| session.lock_sha256.is_some())
            .count(),
        false,
    )?;
    require_corroborated_derivation(&report)?;
    Ok(VerifiedProspectiveAudit {
        head,
        comparison_driver_sha256: driver_sha256.clone(),
        driver_sha256,
        source_manifest_sha256: Some(custody.source_manifest_sha256),
        custody_sha256: inputs.custody_sha256,
        tiers: custody.tiers,
        dev_comparison_sha256: protocol::digest(&recomputed),
        certification: None,
        private_evidence: None,
    })
}

/// The owner's certification of the public Dev references (amendment 2026-12-10).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerAuditCertificationInput {
    schema: String,
    replaces_condition: String,
    comparison_sha256: String,
    comparison_driver_sha256: String,
    registry_head: String,
    date_utc: String,
    statement: String,
}

/// The owner's certification of the release calibration evidence (amendment 2026-12-10).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerCalibrationCertificationInput {
    schema: String,
    replaces_condition: String,
    date_utc: String,
    statement: String,
    panels: Vec<CertifiedCalibrationPanel>,
}

/// Reads and validates an owner calibration certification. Its digest becomes the record's
/// release calibration commitment, which the release review receipt must name.
fn verify_owner_calibration_certification(
    root: &Path,
    path: &Path,
) -> Result<CalibrationCertification> {
    let bytes = read(&resolve(root, path), "owner calibration certification")?;
    let owner: OwnerCalibrationCertificationInput =
        serde_json::from_slice(&bytes).context("invalid owner calibration certification")?;
    ensure!(
        owner.schema == OWNER_CALIBRATION_CERTIFICATION_SCHEMA
            && !owner.statement.trim().is_empty()
            && owner.statement.len() <= 4096,
        "owner calibration certification must use schema {OWNER_CALIBRATION_CERTIFICATION_SCHEMA} \
         and carry a statement"
    );
    let certification = CalibrationCertification {
        status: CALIBRATION_OWNER_CERTIFIED.into(),
        replaces_condition: owner.replaces_condition,
        certification_sha256: protocol::digest(&bytes),
        date_utc: owner.date_utc,
        panels: owner.panels,
    };
    certification.validate().map_err(text)?;
    Ok(certification)
}

/// The owner's certification of the private-tier pre-draw evidence (amendment 2026-12-10).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerPrivateEvidenceCertificationInput {
    schema: String,
    replaces_condition: String,
    date_utc: String,
    statement: String,
    lane: String,
    lane_driver_sha256: String,
    lane_source_manifest_sha256: String,
    audit_draw_ledger_sha256: String,
    v6_lite: CertifiedPrivateTier,
    v6_deep: CertifiedPrivateTier,
    prior_lanes: Vec<CertifiedPriorPrivateLane>,
}

/// Reads and validates an owner private evidence certification. The corpora it names are
/// checked against the precommit's files, and the generator re-derives them from the stream
/// key at the draw.
fn verify_owner_private_evidence_certification(
    root: &Path,
    path: &Path,
) -> Result<PrivateEvidenceCertification> {
    let bytes = read(&resolve(root, path), "owner private evidence certification")?;
    let owner: OwnerPrivateEvidenceCertificationInput =
        serde_json::from_slice(&bytes).context("invalid owner private evidence certification")?;
    ensure!(
        owner.schema == OWNER_PRIVATE_EVIDENCE_CERTIFICATION_SCHEMA
            && !owner.statement.trim().is_empty()
            && owner.statement.len() <= 4096,
        "owner private evidence certification must use schema \
         {OWNER_PRIVATE_EVIDENCE_CERTIFICATION_SCHEMA} and carry a statement"
    );
    let certification = PrivateEvidenceCertification {
        status: PRIVATE_EVIDENCE_OWNER_CERTIFIED.into(),
        replaces_condition: owner.replaces_condition,
        certification_sha256: protocol::digest(&bytes),
        date_utc: owner.date_utc,
        lane: owner.lane,
        lane_driver_sha256: owner.lane_driver_sha256,
        lane_source_manifest_sha256: owner.lane_source_manifest_sha256,
        audit_draw_ledger_sha256: owner.audit_draw_ledger_sha256,
        v6_lite: owner.v6_lite,
        v6_deep: owner.v6_deep,
        prior_lanes: owner.prior_lanes,
    };
    certification.validate().map_err(text)?;
    Ok(certification)
}

/// Conditional-v3 framing of a certified Dev comparison: the spec, vocabulary, reference page
/// and derive system text the auditors saw must be the current ones. The binary and the
/// framing-source pins name the driver that produced the comparison and are disclosed.
fn certified_comparison_pins(report: &Value) -> Result<ib_v6::audit::ConditionalPins> {
    let pins: ib_v6::audit::ConditionalPins = report
        .get("conditional_pins")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .context("a certified Dev comparison requires conditional-v3 framing")?;
    ensure!(
        pins.protocol == "conditional-v3"
            && report["driver_sha256"] == pins.binary_sha256.as_str()
            && pins.spec_sha256 == protocol::digest(include_bytes!("../../../../SPEC-v6.md"))
            && pins.vocabulary_sha256
                == protocol::digest(ib_v6::audit::CONDITIONAL_V3_VOCABULARY_JSON)
            && pins.reference_sha256
                == protocol::digest(
                    ib_v6::audit::conditional_lock::conditional_v3_vocabulary_doc(),
                )
            && pins.system_sha256
                == protocol::digest(ib_v6::audit::derive_system("conditional-v3")),
        "certified Dev comparison is not conditional-v3 framing of the current spec, vocabulary, \
         reference page and derive system text"
    );
    Ok(pins)
}

/// Verdict and counts a certification discloses: (passed, companies, companies matched outright,
/// sessions, sessions locked, blocking findings).
fn certified_verdict(report: &Value) -> Result<(bool, u64, u64, u64, u64, u64)> {
    let n = |field: &str| {
        report[field]
            .as_u64()
            .with_context(|| format!("certified Dev comparison omits {field}"))
    };
    let companies = n("companies")?;
    let outright = companies
        .checked_sub(n("companies_without_an_outright_boundary_match")?)
        .context("certified Dev comparison counts are inconsistent")?;
    Ok((
        report["passed"]
            .as_bool()
            .context("certified Dev comparison has no verdict")?,
        companies,
        outright,
        n("sessions")?,
        n("locks_reproduced_from_session_journals")?,
        n("findings_blocking")?,
    ))
}

/// The prospective audit under owner certification of the public Dev references. The final
/// comparison and its registry are bound by digest and published unchanged; they are not
/// re-executed, may come from an earlier driver (named in the certification), and need no new
/// audit session. The comparison must still be the conditional-v3 report over exactly the
/// registered public Dev sessions and their locks, under the custody of this release; owner
/// certification replaces only the per-campaign outright condition. A comparison that already
/// passes needs no certification and is refused here.
fn verify_certified_prospective_audit(
    root: &Path,
    exe: &Path,
    manifest: &Path,
    certification: &Path,
    private_evidence: Option<PrivateEvidenceCertification>,
) -> Result<VerifiedProspectiveAudit> {
    use ib_v6::audit::{DEV_CORPUS, Registry};
    let manifest = private_input(root, manifest, "audit replay manifest")?;
    let base = manifest
        .parent()
        .context("audit replay manifest directory missing")?;
    let inputs: ProspectiveAuditInputs =
        serde_json::from_slice(&read(&manifest, "audit replay manifest")?)
            .context("invalid audit replay manifest")?;
    ensure!(
        inputs.schema == "identitybench.v6.prospective-audit-replay.v2",
        "unknown audit replay schema"
    );
    let certification_bytes = read(&resolve(root, certification), "owner audit certification")?;
    let owner: OwnerAuditCertificationInput = serde_json::from_slice(&certification_bytes)
        .context("invalid owner audit certification")?;
    ensure!(
        owner.schema == OWNER_AUDIT_CERTIFICATION_SCHEMA
            && owner.replaces_condition == REPLACED_PUBLIC_DEV_CONDITION
            && utc_date_valid(&owner.date_utc)
            && [
                &owner.comparison_sha256,
                &owner.comparison_driver_sha256,
                &owner.registry_head,
            ]
            .into_iter()
            .all(|value| valid_sha256(value))
            && !owner.statement.trim().is_empty()
            && owner.statement.len() <= 4096,
        "owner audit certification must use schema {OWNER_AUDIT_CERTIFICATION_SCHEMA}, replace \
         {REPLACED_PUBLIC_DEV_CONDITION}, and state the comparison, its driver, the registry head, \
         a UTC date and a statement"
    );
    let driver_sha256 = protocol::digest(read(exe, "release executable")?);
    // Under an owner private evidence certification no custody record exists; the
    // certification names the private corpora instead.
    let custody = if private_evidence.is_some() {
        ensure!(
            inputs.custody.is_none() && inputs.custody_sha256.is_none(),
            "an owner-certified private evidence audit replay manifest names no custody record"
        );
        None
    } else {
        let (path, pin) = inputs
            .custody
            .as_ref()
            .zip(inputs.custody_sha256.as_deref())
            .context("audit replay manifest names no custody record")?;
        let custody = custody::custody_pins(&resolve(base, path), pin)?;
        ensure!(
            custody.driver_sha256 == driver_sha256,
            "audit custody driver mismatch"
        );
        Some(custody)
    };
    let registry = Registry::parse(&read(&resolve(base, &inputs.registry), "audit registry")?)?;
    let head = registry.head();
    ensure!(
        custody
            .as_ref()
            .is_none_or(|custody| head == custody.audit_session_registry_head),
        "audit registry head differs from custody"
    );
    ensure!(
        head == owner.registry_head,
        "owner audit certification names another audit registry head"
    );
    let input = &inputs.dev;
    let original = read(
        &resolve(base, &input.comparison),
        "Dev clean-room comparison",
    )?;
    ensure!(
        protocol::digest(&original) == owner.comparison_sha256,
        "owner audit certification names another Dev comparison"
    );
    let report: Value = serde_json::from_slice(&original)?;
    match (&input.adjudication, report.get("adjudication_sha256")) {
        (Some(path), Some(Value::String(pin))) => ensure!(
            protocol::digest(read(&resolve(base, path), "audit adjudication")?) == *pin,
            "audit adjudication differs from comparison"
        ),
        (None, Some(Value::Null)) => {}
        _ => bail!("audit adjudication differs from comparison"),
    }
    clean_room(
        &original,
        DEV_CORPUS,
        None,
        &head,
        &owner.comparison_driver_sha256,
    )?;
    let pins = certified_comparison_pins(&report)?;
    let roster = company_digests(&companies::load_dev_companies()?)?;
    let sessions = registry.sessions();
    ensure!(
        !roster.is_empty()
            && !sessions.is_empty()
            && sessions.iter().all(|session| {
                session.corpus == DEV_CORPUS
                    && prospective_audit_transport_admitted(session, true)
                    && session.conditional_pins.as_ref() == Some(&pins)
                    && roster.get(&session.company) == Some(&session.company_sha256)
            }),
        "audit registry must contain only eligible public Dev sessions under the comparison's framing"
    );
    let locked = sessions
        .iter()
        .filter(|session| session.lock_sha256.is_some())
        .count();
    let number = |field: &str| report[field].as_u64().and_then(|n| usize::try_from(n).ok());
    // The comparison covers every registered session and reproduced every registered lock.
    ensure!(
        number("companies") == Some(roster.len())
            && number("sessions") == Some(sessions.len())
            && number("registry_entries") == Some(registry.len())
            && number("sessions_of_other_corpora") == Some(0)
            && number("locks_reproduced_from_session_journals") == Some(locked)
            && number("sessions_locked")
                .zip(number("sessions_malformed"))
                .is_some_and(|(parsed, malformed)| parsed + malformed == locked)
            && number("sessions_without_lock") == Some(sessions.len() - locked)
            && number("sessions_matching_outright").is_some_and(|n| n <= locked)
            && number("companies_without_an_outright_boundary_match")
                .is_some_and(|n| n <= roster.len())
            && number("findings_blocking").is_some()
            && number("boundary_sessions_verified_from_process_receipts") == Some(0)
            && report["scripted_sessions"]["count"] == 0
            && report.get("custody_registry_head_bound") == Some(&Value::Null),
        "certified Dev comparison does not cover exactly the registered public Dev sessions and locks"
    );
    let (passed, companies, companies_outright, session_count, sessions_locked, blocking) =
        certified_verdict(&report)?;
    ensure!(
        !passed,
        "the Dev comparison passes on its own; it needs no owner audit certification"
    );
    let (source_manifest_sha256, tiers) = match (custody, &private_evidence) {
        (Some(custody), _) => (Some(custody.source_manifest_sha256), custody.tiers),
        (None, Some(certified)) => (
            None,
            [&certified.v6_lite, &certified.v6_deep].map(certified_tier_pins),
        ),
        (None, None) => bail!("audit replay manifest names no custody record"),
    };
    Ok(VerifiedProspectiveAudit {
        head: head.clone(),
        driver_sha256,
        source_manifest_sha256,
        custody_sha256: inputs.custody_sha256,
        tiers,
        dev_comparison_sha256: owner.comparison_sha256.clone(),
        comparison_driver_sha256: owner.comparison_driver_sha256.clone(),
        certification: Some(PublicAuditCertification {
            status: PUBLIC_AUDIT_OWNER_CERTIFIED.into(),
            replaces_condition: owner.replaces_condition,
            certification_sha256: protocol::digest(&certification_bytes),
            date_utc: owner.date_utc,
            comparison_sha256: owner.comparison_sha256,
            comparison_driver_sha256: owner.comparison_driver_sha256,
            registry_head: head,
            comparison_passed: passed,
            companies,
            companies_outright,
            sessions: session_count,
            sessions_locked,
            findings_blocking: blocking,
        }),
        private_evidence,
    })
}

fn require_independent_comparison(
    report: &Value,
    companies: usize,
    sessions: usize,
    locked: usize,
    private: bool,
) -> Result<()> {
    let n = |key: &str| report[key].as_u64();
    let copilot_verified = n("sessions_verified_copilot").unwrap_or(0);
    let copilot_matching = n("sessions_matching_copilot").unwrap_or(0);
    ensure!(
        report.get("sessions_verified_copilot").is_none()
            || n("sessions_verified_copilot").is_some(),
        "invalid Copilot verified count"
    );
    ensure!(
        report.get("sessions_matching_copilot").is_none()
            || n("sessions_matching_copilot").is_some(),
        "invalid Copilot matching count"
    );
    ensure!(
        report.get("sessions_verified_copilot").is_some()
            == report.get("sessions_matching_copilot").is_some(),
        "incomplete Copilot comparison counts"
    );
    ensure!(
        copilot_matching <= copilot_verified,
        "Copilot matching count exceeds verified count"
    );
    if (report.get("sessions_verified_cursor").is_none()
        || n("sessions_verified_cursor") == Some(0))
        && copilot_verified == 0
    {
        return require_endpoint_comparison(report, companies, sessions, locked, private);
    }
    let verified = n("sessions_verified_cursor")
        .zip(n("sessions_verified_endpoint"))
        .and_then(|(cursor, endpoint)| cursor.checked_add(endpoint))
        .and_then(|total| total.checked_add(copilot_verified));
    let matching = n("sessions_matching_cursor")
        .zip(n("sessions_matching_endpoint"))
        .and_then(|(cursor, endpoint)| cursor.checked_add(endpoint))
        .and_then(|total| total.checked_add(copilot_matching));
    ensure!(
        companies > 0
            && locked >= companies
            && locked <= sessions
            && report["passed"] == true
            && report["findings_blocking"] == 0
            && report["companies"] == companies
            && report["sessions"] == sessions
            && verified == Some(locked as u64)
            && report["locks_reproduced_from_session_journals"] == locked
            && report["companies_without_verified_independent_match"] == 0
            && report["companies_without_an_outright_boundary_match"] == 0
            && n("sessions_matching_live") == matching
            && n("sessions_matching_outright") == matching
            && matching.is_some_and(|count| count >= companies as u64 && count <= locked as u64)
            && n("sessions_matching_cursor") <= n("sessions_verified_cursor")
            && n("sessions_matching_endpoint") <= n("sessions_verified_endpoint")
            && copilot_matching <= copilot_verified
            && report["boundary_sessions_verified_from_process_receipts"] == 0
            && report["scripted_sessions"]["count"] == 0
            && if private {
                report["custody_registry_head_bound"] == true
            } else {
                report.get("custody_registry_head_bound") == Some(&Value::Null)
            },
        "audit comparison lacks verified independent conditional-v3 coverage"
    );
    Ok(())
}

/// Cross-check a freshly reproduced comparison against its independently parsed registry.
fn require_endpoint_comparison(
    report: &Value,
    companies: usize,
    sessions: usize,
    locked: usize,
    private: bool,
) -> Result<()> {
    let matches = report["sessions_matching_endpoint"].as_u64();
    ensure!(
        companies > 0
            && locked >= companies
            && locked <= sessions
            && report["passed"] == true
            && report["findings_blocking"] == 0
            && report["companies"] == companies
            && report["sessions"] == sessions
            && report["sessions_verified_endpoint"] == locked
            && report["locks_reproduced_from_session_journals"] == locked
            && report["companies_without_verified_endpoint_match"] == 0
            && report["companies_without_an_outright_boundary_match"] == 0
            && report["sessions_matching_endpoint"] == report["sessions_matching_live"]
            && report["sessions_matching_endpoint"] == report["sessions_matching_outright"]
            && matches.is_some_and(|count| count >= companies as u64 && count <= locked as u64)
            && report["boundary_sessions_verified_from_process_receipts"] == 0
            && report["scripted_sessions"]["count"] == 0
            && if private {
                report["custody_registry_head_bound"] == true
            } else {
                report.get("custody_registry_head_bound") == Some(&Value::Null)
            },
        "audit comparison lacks independent conditional-v3 endpoint coverage"
    );
    Ok(())
}

pub(super) fn execute(root: &Path, exe: &Path, args: SealArgs) -> Result<(Value, u8)> {
    let prospective = match &args.command {
        SealCommand::Precommit(a) => !a.rehearsal,
        SealCommand::Materialize(a) => !a.rehearsal,
        SealCommand::Build(a) => !a.rehearsal,
        SealCommand::Void(_) => false,
    };
    let audit = if prospective {
        let input = args.audit_replay_input.as_deref().context(
            "independent conditional audit release verification requires --audit-replay-input",
        )?;
        Some(match args.owner_audit_certification.as_deref() {
            Some(certification) => {
                ensure!(
                    args.audit_operator_public_key_file.is_none(),
                    "an owner-certified audit is bound by digest and not re-executed; omit --audit-operator-public-key-file"
                );
                let private_evidence = args
                    .owner_private_evidence_certification
                    .as_deref()
                    .map(|path| verify_owner_private_evidence_certification(root, path))
                    .transpose()?;
                verify_certified_prospective_audit(
                    root,
                    exe,
                    input,
                    certification,
                    private_evidence,
                )?
            }
            None => reexecute_prospective_audit(
                root,
                exe,
                input,
                args.audit_operator_public_key_file.as_deref(),
            )?,
        })
    } else {
        ensure!(
            args.audit_replay_input.is_none()
                && args.audit_operator_public_key_file.is_none()
                && args.owner_audit_certification.is_none()
                && args.owner_private_evidence_certification.is_none(),
            "only prospective seal operations accept audit replay inputs"
        );
        None
    };
    match args.command {
        SealCommand::Precommit(args) => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            precommit(root, exe, *args, now, audit.as_ref())
        }
        SealCommand::Void(args) => void(root, args),
        SealCommand::Materialize(args) => {
            if let Some(audit) = &audit {
                audit.require_record(&read_precommit(
                    &resolve(root, &args.precommit),
                    &args.precommit_sha256,
                )?)?;
            }
            let witness = args.publication.witness(root);
            materialize(
                root,
                args,
                witness.as_ref().map(|witness| witness as &dyn TimeWitness),
            )
        }
        SealCommand::Build(args) => {
            if let Some(audit) = &audit {
                audit.require_record(&read_precommit(
                    &resolve(root, &args.precommit),
                    &args.precommit_sha256,
                )?)?;
            }
            let witness = args.publication.witness(root);
            build(
                root,
                exe,
                *args,
                witness.as_ref().map(|witness| witness as &dyn TimeWitness),
                custody::verify_tier,
                super::proof_panel::reexecute_for_coverage,
            )
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use ib_v6::gates::operator::{PRECOMMIT_RECEIPT_SCHEMA, PRECOMMIT_SCHEMA_V2};
    use std::cell::Cell;

    #[test]
    fn an_unsigned_rehearsal_seal_is_named_rather_than_called_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seal.json");
        let rehearsal = json!({"schema": REHEARSAL_SEAL_SCHEMA, "sealing": false, "signed": false});
        fs::write(&path, serde_json::to_vec(&rehearsal).unwrap()).unwrap();
        let error = read_signed_seal(&path).unwrap_err().to_string();
        assert!(error.contains("unsigned rehearsal seal"), "{error}");
        fs::write(&path, b"{}").unwrap();
        let error = read_signed_seal(&path).unwrap_err().to_string();
        assert_eq!(error, "signed seal is not valid");
    }

    fn offline_chain_source_paths() -> BTreeSet<&'static str> {
        let mut sources: BTreeSet<&'static str> = custody::AUDIT_SOURCES.into_iter().collect();
        sources.extend(PACK_SCHEMA_SOURCES);
        sources.extend(super::super::proof_panel::REQUIRED_SOURCES);
        sources.extend(
            super::super::proof_panel::DIRECT_REQUIRED_SOURCES
                .iter()
                .copied(),
        );
        sources.insert(SPEC_PATH);
        sources
    }

    fn validate_offline_chain_sources(
        manifest: &Path,
        manifest_pin: &str,
        exe: &Path,
        driver_pin: &str,
    ) -> Result<PathBuf> {
        super::super::proof_panel::require_target_source(manifest)?;
        super::super::proof_panel::pinned_source(exe, manifest, manifest_pin, driver_pin)
    }

    #[test]
    fn offline_chain_source_inventory_contains_direct_proof_sources() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let snapshot = tempfile::tempdir().unwrap();
        let mut rows = Vec::new();
        for relative in offline_chain_source_paths() {
            let bytes = fs::read(checkout.join(relative)).unwrap();
            let target = snapshot.path().join(relative);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, &bytes).unwrap();
            rows.push(json!({"path":relative,"sha256":protocol::digest(&bytes)}));
        }
        let manifest_bytes =
            serde_json::to_vec(&json!({"scope":"public_dev_build_snapshot","files":rows})).unwrap();
        let manifest_pin = protocol::digest(&manifest_bytes);
        let manifest = snapshot.path().join("source-manifest.json");
        fs::write(&manifest, &manifest_bytes).unwrap();
        let exe = std::env::current_exe().unwrap();
        let driver_pin = protocol::digest(fs::read(&exe).unwrap());
        validate_offline_chain_sources(&manifest, &manifest_pin, &exe, &driver_pin).unwrap();
    }

    fn synthetic_direct_obligations(
        root: &Path,
        _exe: &Path,
        args: &PrecommitArgs,
        _source_manifest: &Path,
        _driver_sha256: &str,
        _lite_pack_sha256: &str,
        _deep_pack_sha256: &str,
    ) -> Result<DirectObligations> {
        let pin = |path: Option<&PathBuf>, digest: Option<&str>| -> Result<String> {
            let path = path.context("synthetic direct evidence path missing")?;
            let digest = digest.context("synthetic direct evidence pin missing")?;
            let bytes = fs::read(resolve(root, path))?;
            ensure!(
                protocol::digest(&bytes) == digest,
                "synthetic direct evidence fixture digest differs"
            );
            Ok(digest.to_owned())
        };
        let target_contract_sha256 = ib_v6::coverage::mutants::targeting::contract_sha256();
        // A synthetic schema-v5 private tier: complete broad panel, direct counts disclosed.
        let tier = |evidence: String| DirectAuditCommitment {
            proof_manifest_sha256: evidence.clone(),
            target_contract_sha256: target_contract_sha256.clone(),
            tier_gate: Some(PrivateTierGate {
                coverage_matrix_sha256: protocol::digest(format!("matrix {evidence}")),
                broad_expected: 4,
                broad_covered: 4,
                broad_operator: 1,
            }),
            direct_disclosure: Some(DirectDisclosure {
                scope: DIRECT_DISCLOSURE_SCOPE.into(),
                expected: 4,
                covered: 3,
                missing: 1,
                detail_sha256: protocol::digest(format!("detail {evidence}")),
            }),
            reexecution: None,
        };
        Ok(DirectObligations {
            dev: DirectDevCommitment {
                evidence_sha256: pin(
                    args.dev_direct_evidence.as_ref(),
                    args.dev_direct_evidence_sha256.as_deref(),
                )?,
                target_contract_sha256: target_contract_sha256.clone(),
            },
            // Under an owner private evidence certification no private-tier evidence exists.
            v6_lite: args
                .lite_proof_panel_evidence
                .is_some()
                .then(|| {
                    pin(
                        args.lite_proof_panel_evidence.as_ref(),
                        args.lite_proof_panel_evidence_sha256.as_deref(),
                    )
                    .map(tier)
                })
                .transpose()?,
            v6_deep: args
                .deep_proof_panel_evidence
                .is_some()
                .then(|| {
                    pin(
                        args.deep_proof_panel_evidence.as_ref(),
                        args.deep_proof_panel_evidence_sha256.as_deref(),
                    )
                    .map(tier)
                })
                .transpose()?,
        })
    }

    /// A recomputed audit-corpus matrix as `audit_tier_commitment` reads it.
    fn tier_matrix(broad_covered: u64, direct_covered: u64, current: bool) -> Value {
        json!({"independent_targeting":{"schema":matrix::INDEPENDENT_TARGETING_SCHEMA,
            "scope":DIRECT_DISCLOSURE_SCOPE,"evidence_current":current,
            "target_contract_sha256":ib_v6::coverage::mutants::targeting::contract_sha256(),
            "expected":10,"covered":direct_covered,"missing_count":10 - direct_covered,
            "detail_sha256":if current {json!(protocol::digest("detail"))} else {Value::Null},
            "complete":current && direct_covered == 10},
            "obligation_panel":{"expected":10,"covered":broad_covered,"missing":10 - broad_covered,
                "broad_operator":2,"complete":broad_covered == 10}})
    }

    /// The re-execution path a precommit tier binds is exactly the matrix computation's.
    #[test]
    fn a_precommit_tier_binds_its_reexecution_path() {
        let pin = protocol::digest("receipt");
        assert_eq!(
            reexecution_path(&json!({"mode":"inline","receipt_sha256":null})).unwrap(),
            ReexecutionPath {
                mode: "inline".into(),
                receipt_sha256: None
            }
        );
        assert_eq!(
            reexecution_path(&json!({"mode":"receipt","receipt_sha256":pin})).unwrap(),
            ReexecutionPath {
                mode: "receipt".into(),
                receipt_sha256: Some(pin.clone())
            }
        );
        for malformed in [
            json!({"mode":"receipt","receipt_sha256":null}),
            json!({"mode":"inline","receipt_sha256":pin}),
            json!({"mode":"cached","receipt_sha256":null}),
            json!({"mode":"inline","receipt_sha256":null,"extra":1}),
        ] {
            assert!(reexecution_path(&malformed).is_err(), "{malformed}");
        }
    }

    #[test]
    fn private_audit_tier_gate_refuses_incomplete_broad_and_zero_arms_but_discloses_direct() {
        let evidence = protocol::digest("evidence");
        // Complete broad panel, no gap, incomplete direct counts: accepted and disclosed.
        let accepted = audit_tier_commitment("Lite", &tier_matrix(10, 7, true), &[], &evidence)
            .expect("complete broad panel with disclosed direct counts");
        let disclosure = accepted.direct_disclosure.as_ref().unwrap();
        assert_eq!(disclosure.scope, DIRECT_DISCLOSURE_SCOPE);
        assert_eq!(
            (disclosure.expected, disclosure.covered, disclosure.missing),
            (10, 7, 3)
        );
        assert_eq!(disclosure.detail_sha256, protocol::digest("detail"));
        let gate = accepted.tier_gate.as_ref().unwrap();
        assert_eq!((gate.broad_expected, gate.broad_covered), (10, 10));
        assert_eq!(
            gate.coverage_matrix_sha256,
            protocol::digest(matrix::matrix_bytes(&tier_matrix(10, 7, true)).unwrap())
        );
        // The commitment it writes is a valid schema-v5 tier.
        let contract = ib_v6::coverage::mutants::targeting::contract_sha256();
        let record_tier = |tier: DirectAuditCommitment| {
            let mut record: PrecommitRecord = serde_json::from_value(json!({
                "schema":PRECOMMIT_SCHEMA_V5,"version":"v6","sealing":true,"supersedes":[],
                "chain_hash":beacon::QUICKNET.chain_hash,"round":ROUND,"round_unix_time":round_time(),
                "public_kernel_revision":"k","generator_revision":"g","replay_revision":"r",
                "reference_tool_revision":"t","scoring_revision":"s",
                "source_manifest_sha256":evidence,"driver_sha256":evidence,"spec_sha256":evidence,
                "schema_sha256":evidence,"generator_bundle_sha256":evidence,
                "generator_binary_sha256":evidence,"key_commitment":evidence,
                "audit_session_registry_head":evidence,"dev_clean_room_comparison_sha256":evidence,
                "direct_obligations":{"dev":{"evidence_sha256":evidence,"target_contract_sha256":contract},
                    "v6_lite":tier,"v6_deep":tier},
                "tiers":{"v6_lite":{"plan_sha256":evidence,"pack_commitment_sha256":evidence,
                    "audit_pack_sha256":evidence,"audit_summary_sha256":evidence,
                    "productions_sha256":evidence,"audit_production_index_sha256":evidence,
                    "clean_room_comparison_sha256":evidence},
                    "v6_deep":{"plan_sha256":evidence,"pack_commitment_sha256":evidence,
                    "audit_pack_sha256":evidence,"audit_summary_sha256":evidence,
                    "productions_sha256":evidence,"audit_production_index_sha256":evidence,
                    "clean_room_comparison_sha256":evidence}}}))
            .unwrap();
            for name in ["v6_lite", "v6_deep"] {
                let commitment = record.pack_commitment(name).unwrap();
                match name {
                    "v6_lite" => record.tiers.v6_lite.pack_commitment_sha256 = commitment,
                    _ => record.tiers.v6_deep.pack_commitment_sha256 = commitment,
                }
            }
            record.validate()
        };
        record_tier(accepted).expect("schema-v5 record binds the disclosure");

        // Incomplete broad panel: refused even with complete direct counts.
        let error = audit_tier_commitment("Lite", &tier_matrix(9, 10, true), &[], &evidence)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("broad obligation panel is incomplete"),
            "{error}"
        );
        // A zero witness arm (any coverage gap): refused.
        let zero_arm = coverage::Gap {
            witness: "drift".into(),
            arm: "adverse".into(),
            reason: "no company credits this arm".into(),
        };
        let error =
            audit_tier_commitment("Deep", &tier_matrix(10, 10, true), &[zero_arm], &evidence)
                .unwrap_err()
                .to_string();
        assert!(error.contains("drift/adverse"), "{error}");
        // A missing or stale disclosure: refused.
        let error = audit_tier_commitment("Lite", &tier_matrix(10, 7, false), &[], &evidence)
            .unwrap_err()
            .to_string();
        assert!(error.contains("absent or stale"), "{error}");
        let mut absent = tier_matrix(10, 7, true);
        absent
            .as_object_mut()
            .unwrap()
            .remove("independent_targeting");
        assert!(audit_tier_commitment("Lite", &absent, &[], &evidence).is_err());
        let mut historical = tier_matrix(10, 10, true);
        historical["independent_targeting"]
            .as_object_mut()
            .unwrap()
            .remove("scope");
        assert!(audit_tier_commitment("Lite", &historical, &[], &evidence).is_err());
    }

    #[test]
    fn public_direct_status_for_v5_states_the_dev_gate_and_the_private_disclosure() {
        let coverage = |direct_covered: u64, panel_complete: bool| {
            json!({"schema":SEAL_COVERAGE_SCHEMA,
                "independent_targeting":{"scope":"disclosure","evidence_current":true,
                    "target_contract_sha256":"contract","expected":10,"covered":direct_covered,
                    "missing_count":10 - direct_covered},
                "direct_obligations":{"scope":"disclosure","expected":10,"covered":direct_covered,
                    "missing":10 - direct_covered,
                    "dev":{"scope":"hard_gate","target_contract_sha256":"contract"}},
                "obligation_panel":{"expected":10,"complete":panel_complete}})
        };
        assert_eq!(
            public_direct_status(PRECOMMIT_SCHEMA_V5, Some("contract"), &coverage(6, true))
                .unwrap(),
            "dev_passed_private_disclosed"
        );
        assert!(
            public_direct_status(PRECOMMIT_SCHEMA_V5, Some("contract"), &coverage(10, false))
                .is_err()
        );
        let mut stale = coverage(6, true);
        stale["independent_targeting"]["evidence_current"] = json!(false);
        assert!(public_direct_status(PRECOMMIT_SCHEMA_V5, Some("contract"), &stale).is_err());
        let mut claims_pass = coverage(6, true);
        claims_pass["direct_obligations"]["scope"] = json!("passed");
        assert!(public_direct_status(PRECOMMIT_SCHEMA_V5, Some("contract"), &claims_pass).is_err());
        let mut miscounted = coverage(6, true);
        miscounted["direct_obligations"]["missing"] = json!(0);
        assert!(public_direct_status(PRECOMMIT_SCHEMA_V5, Some("contract"), &miscounted).is_err());
        let mut v1 = coverage(6, true);
        v1["schema"] = json!(SEAL_COVERAGE_SCHEMA_V1);
        assert!(public_direct_status(PRECOMMIT_SCHEMA_V5, Some("contract"), &v1).is_err());
        assert!(
            public_direct_status(PRECOMMIT_SCHEMA_V5, Some("another"), &coverage(6, true)).is_err()
        );
    }

    fn precommit_for_test(
        root: &Path,
        exe: &Path,
        args: PrecommitArgs,
        now: u64,
    ) -> Result<(Value, u8)> {
        if let (Some(calibration), Some(review)) =
            (&args.release_calibration_input, &args.release_review)
        {
            let lane = json!({"verdict":"PASS","evidence_sha256":"a".repeat(64)});
            let receipt = json!({"schema":"identitybench.v6.release-review.v1",
                "driver_sha256":protocol::digest(fs::read(exe)?),
                "source_manifest_sha256":args.source_manifest_sha256,
                "release_calibration_sha256":protocol::digest(fs::read(resolve(root, calibration))?),
                "reviews":{"rules":lane,"security":lane,"oracle":lane,"scoring":lane,"practitioner":lane}});
            fs::write(resolve(root, review), serde_json::to_vec(&receipt)?)?;
        }
        fn synthetic_calibration(_: &Path, _: &Path, path: &Path) -> Result<String> {
            Ok(protocol::digest(fs::read(path)?))
        }
        precommit_with_direct(
            root,
            exe,
            args,
            now,
            synthetic_direct_obligations,
            synthetic_calibration,
            None,
        )
    }

    // Unmodified public relay responses; both rounds were emitted long ago.
    const ROUND_1000: &str =
        include_str!("../../../ib-v6/tests/fixtures/drand/quicknet-round-1000.json");
    const ROUND_30M: &str =
        include_str!("../../../ib-v6/tests/fixtures/drand/quicknet-round-30000000.json");
    const ROUND: u64 = 1000;
    /// Standard base64 of the five bytes `30 03 02 01 00`.
    const TOKEN_BASE64: &str = "MAMCAQA=";
    const TOKEN: [u8; 5] = [0x30, 0x03, 0x02, 0x01, 0x00];

    fn round_time() -> u64 {
        beacon::round_time(ROUND).unwrap()
    }
    #[test]
    fn public_v4_coverage_requires_committed_driver_and_source_while_archives_remain_readable() {
        let current = json!({"driver_sha256":"driver-A","source_manifest_sha256":"source-A"});
        assert!(
            public_build_binding(PRECOMMIT_SCHEMA_V4, "driver-A", "source-A", &current).is_ok()
        );
        assert!(
            public_build_binding(PRECOMMIT_SCHEMA_V4, "driver-B", "source-A", &current).is_err()
        );
        assert!(
            public_build_binding(PRECOMMIT_SCHEMA_V4, "driver-A", "source-B", &current).is_err()
        );
        assert!(
            public_build_binding(PRECOMMIT_SCHEMA_V4, "driver-A", "source-A", &json!({})).is_err()
        );
        for historical in [PRECOMMIT_SCHEMA_V2, PRECOMMIT_SCHEMA] {
            assert!(public_build_binding(historical, "driver-A", "source-A", &json!({})).is_ok());
        }
    }

    #[test]
    fn public_direct_status_is_current_only_for_a_passed_v4_coverage_record() {
        let current = json!({"independent_targeting":{"evidence_current":true,"passed":true,
            "target_contract_sha256":"contract"}});
        assert_eq!(
            public_direct_status(PRECOMMIT_SCHEMA_V4, Some("contract"), &current).unwrap(),
            "current_and_passed"
        );
        let wrong_contract = json!({"independent_targeting":{"evidence_current":true,"passed":true,
            "target_contract_sha256":"another-contract"}});
        assert!(
            public_direct_status(PRECOMMIT_SCHEMA_V4, Some("contract"), &wrong_contract).is_err()
        );
        for stale in [
            json!({"independent_targeting":{"evidence_current":false,"passed":true,
                "target_contract_sha256":"contract"}}),
            json!({"independent_targeting":{"evidence_current":true,"passed":false,
                "target_contract_sha256":"contract"}}),
            json!({}),
        ] {
            assert!(public_direct_status(PRECOMMIT_SCHEMA_V4, Some("contract"), &stale).is_err());
        }
        for historical in [PRECOMMIT_SCHEMA_V2, PRECOMMIT_SCHEMA] {
            assert_eq!(
                public_direct_status(historical, None, &json!({})).unwrap(),
                "historical_unassessed"
            );
        }
    }
    #[test]
    fn direct_inputs_are_complete_only_for_sealing_precommits() {
        assert!(validate_direct_input_presence(false, false, [false; 6]).is_err());
        assert!(
            validate_direct_input_presence(false, false, [true, true, true, true, true, false])
                .is_err()
        );
        assert!(validate_direct_input_presence(false, false, [true; 6]).is_ok());
        assert!(validate_direct_input_presence(true, false, [false; 6]).is_ok());
        assert!(
            validate_direct_input_presence(true, false, [true, false, false, false, false, false])
                .is_err()
        );
    }
    /// Stands in for the timestamp authority where a test needs a token older than a
    /// round that was emitted years ago. The real verifier is tested on its own below.
    struct Stamped {
        time: u64,
        digest: String,
    }
    impl TimeWitness for Stamped {
        fn token_time(&self, token: &[u8], digest_hex: &str) -> Result<u64> {
            ensure!(
                token == TOKEN && digest_hex == self.digest,
                "token does not cover this precommit"
            );
            Ok(self.time)
        }
    }
    /// Receipts a real audit would produce, built from the pack without replaying it.
    fn receipts(
        _exe: &Path,
        tier: &Tier,
        name: &str,
        count: usize,
        source: &str,
        driver: &str,
        _jobs: usize,
    ) -> Result<TierEvidence> {
        let pack: audit_pack::Pack =
            serde_json::from_slice(&custody::pinned(&tier.pack, &tier.pack_sha256)?)?;
        ensure!(
            pack.tier == name && pack.companies.len() == count,
            "wrong tier"
        );
        let summary: Value = serde_json::from_slice(&custody::pinned(
            &tier.audit_dir.join("summary.json"),
            &tier.summary_sha256,
        )?)?;
        custody::verify_summary(&summary, name, count, &tier.pack_sha256, source, driver)?;
        Ok(TierEvidence {
            worlds: pack
                .companies
                .iter()
                .map(ib_v6::dev::company_world_size)
                .collect::<Result<_>>()?,
            reachability: (0..count)
                .map(|slot| {
                    json!({"turns":8,"largest_request_bytes":50_000 + slot,
                    "largest_results_bytes":20_000,"evidence_pages":2,"projected_rows":5})
                })
                .collect(),
            oracle: pack
                .companies
                .iter()
                .map(|company| {
                    (
                        protocol::digest(&company.id),
                        protocol::digest(&company.name),
                    )
                })
                .collect(),
            pack,
            summary,
        })
    }
    fn summary(
        name: &str,
        count: usize,
        pack_sha256: &str,
        source: &str,
        driver: &str,
        slots: &[String],
    ) -> Vec<u8> {
        let core_count = audit_pack::core_company_count(name).unwrap();
        let supplemental_count = count - core_count;
        serde_json::to_vec(&json!({"schema":audit_pack::SUMMARY_SCHEMA,
            "unchanged_starter_baseline":audit_pack::UNCHANGED_STARTER,"unchanged_starter_passed":count,
            "unchanged_starter_activated":0,"unchanged_starter_solved_slots":[],
            "kind":"operator_materialized_pack_audit","tier":name,"input_sha256":pack_sha256,
            "source_manifest_sha256":source,"driver_sha256":driver,"mode":"replay","company_count":count,
            "core_company_count":core_count,"supplemental_company_count":supplemental_count,"audit_company_count":count,
            "slots_attempted":count,"slots_completed":count,"slots_replayed":count,"diagnostic_passed":count,
            "whole_pack_preconditions_pass":true,"full_replay_coverage":true,"full_reference_feasibility_pass":true,
            "world_size_pass":true,"world_size_failed":0,"reachability_pass":true,"reachability_passed":count,
            "posture_domain_coverage":[{"posture":"greenfield","domain":1,"planned_companies":3}],
            "max_reference_turns":8,"max_reference_request_bytes":50_000 + count - 1,"max_reference_results_bytes":20_000,
            "slot_sha256":slots}))
        .unwrap()
    }
    /// The clean-room audit's session registry: one boundary session per company of public
    /// Dev and both audit packs. IDs and digests match the actual corpus bytes.
    fn audit_registry(corpora: &[Vec<u8>; 2]) -> Vec<u8> {
        use ib_v6::audit::{AuditorTuple, DESIGNER_VENDORS, Registry, RegistryEvent};
        let designers: Vec<String> = DESIGNER_VENDORS.iter().map(|v| (*v).to_owned()).collect();
        let mut bytes = Vec::new();
        let (line, _) = Registry::parse(&bytes)
            .unwrap()
            .next(RegistryEvent::Open {
                designer_vendors: designers.clone(),
            })
            .unwrap();
        bytes.extend_from_slice(line.as_bytes());
        let mut append = |event: RegistryEvent| append_locked(&mut bytes, event);
        for (index, _name) in ["v6_lite", "v6_deep"].into_iter().enumerate() {
            let pack: audit_pack::Pack = serde_json::from_slice(&corpora[index]).unwrap();
            let corpus_sha256 = protocol::digest(&corpora[index]);
            for company in &pack.companies {
                append(RegistryEvent::Register {
                    corpus: corpus_sha256.clone(),
                    company: company.id.clone(),
                    company_sha256: protocol::digest(serde_json::to_vec(company).unwrap()),
                    auditor: AuditorTuple {
                        vendor: "openai".into(),
                        cli: "codex_cli".into(),
                        model: "auditor-model".into(),
                        effort: "high".into(),
                    },
                    designer_vendors: designers.clone(),
                    transport: "process_boundary".into(),
                });
            }
        }
        for company in companies::load_dev_companies().unwrap() {
            append(RegistryEvent::Register {
                corpus: ib_v6::audit::DEV_CORPUS.into(),
                company: company.id.clone(),
                company_sha256: protocol::digest(serde_json::to_vec(&company).unwrap()),
                auditor: AuditorTuple {
                    vendor: "openai".into(),
                    cli: "codex_cli".into(),
                    model: "auditor-model".into(),
                    effort: "high".into(),
                },
                designer_vendors: designers.clone(),
                transport: "process_boundary".into(),
            });
        }
        bytes
    }
    /// Append a registration followed by its lock, as a completed session is recorded.
    fn append_locked(bytes: &mut Vec<u8>, event: ib_v6::audit::RegistryEvent) {
        use ib_v6::audit::{Registry, RegistryEvent};
        let (line, id) = Registry::parse(bytes).unwrap().next(event).unwrap();
        bytes.extend_from_slice(line.as_bytes());
        let pin = |kind: &str| protocol::digest(format!("{kind}:{id}"));
        let (line, _) = Registry::parse(bytes)
            .unwrap()
            .next(RegistryEvent::Lock {
                session: id.clone(),
                lock_sha256: pin("lock"),
                expectations_sha256: pin("expectations"),
                ledger_sha256: pin("ledger"),
                transcript_sha256: pin("transcript"),
            })
            .unwrap();
        bytes.extend_from_slice(line.as_bytes());
    }
    fn v2_supplement_pack(pack_bytes: &[u8]) -> Vec<u8> {
        let mut input: Value = serde_json::from_slice(pack_bytes).unwrap();
        let original: companies::DevCompany =
            serde_json::from_value(input["companies"][0].clone()).unwrap();
        let replacement = format!("supplement-{}", original.id);
        let encoded = serde_json::to_string(&original)
            .unwrap()
            .replace(&original.id, &replacement);
        let supplement: companies::DevCompany = serde_json::from_str(&encoded).unwrap();
        input["companies"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(&supplement).unwrap());
        input["schema"] = json!("identitybench.v6.operator-company-pack.v2");
        input["audit_supplements"] = json!([{
            "company":supplement.id,
            "company_sha256":protocol::digest(serde_json::to_vec(&supplement).unwrap()),
            "required_productions":["application/one"]
        }]);
        let pack: audit_pack::Pack = serde_json::from_value(input.clone()).unwrap();
        assert!(audit_pack::structural(&pack));
        assert!(!audit_pack::ranked_structural(&pack));
        serde_json::to_vec(&input).unwrap()
    }
    const PRODUCTIONS: [&str; 2] = ["fault/a", "handbook/b"];

    /// A repository, an operator directory outside it and every public input of a seal.
    struct Lab {
        _dir: tempfile::TempDir,
        root: PathBuf,
        private: PathBuf,
        exe: PathBuf,
        manifest: PathBuf,
        manifest_pin: String,
        packs: [Vec<u8>; 2],
        serial: Cell<u32>,
    }
    impl Lab {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (root, private) = (dir.path().join("repository"), dir.path().join("operator"));
            fs::create_dir(&root).unwrap();
            fs::create_dir(&private).unwrap();
            // Operator custody is owner-only, as the build's redraw workspace parent
            // requires, whatever the umask the tests run under.
            fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
            let mut lab = Self {
                root,
                exe: private.join("driver"),
                manifest: private.join("snapshot/source-manifest.json"),
                manifest_pin: String::new(),
                packs: [false, true].map(|deep| {
                    serde_json::to_vec(&audit_pack::tests::synthetic_pack_for_tier(deep)).unwrap()
                }),
                private,
                _dir: dir,
                serial: Cell::new(0),
            };
            lab.put("driver", b"driver executable");
            // Each tier's pre-beacon audit corpus: a structural pack of the tier, distinct
            // from the drawn one.
            let corpora = [0, 1].map(|index| {
                let mut corpus: Value = serde_json::from_slice(&lab.packs[index]).unwrap();
                corpus["companies"][0]["name"] = json!("Audit corpus company");
                serde_json::to_vec(&corpus).unwrap()
            });
            lab.put("audit-registry.jsonl", &audit_registry(&corpora));
            lab.put("v6_dev-comparison.json", &lab.dev_comparison(&|_| {}));
            let mut pinned: BTreeSet<&str> = custody::AUDIT_SOURCES.into_iter().collect();
            pinned.extend(PACK_SCHEMA_SOURCES);
            pinned.extend(super::super::proof_panel::REQUIRED_SOURCES);
            pinned.insert(SPEC_PATH);
            lab.manifest_pin = lab.snapshot(&pinned.into_iter().collect::<Vec<_>>(), "");
            for (name, bytes) in [("stream-key", [7u8; 32]), ("operator-key", [42u8; 32])] {
                let path = lab.put(name, &bytes);
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            lab.put("fixture/v6_lite.json", &lab.packs[0].clone());
            lab.put("fixture/v6_deep.json", &lab.packs[1].clone());
            lab.put("fixture/draw-ledger.json", br#"{"draws":96}"#);
            let generator = lab.generator("generator", "");
            lab.put("bundle/src/main.rs", b"fn main() {}");
            lab.put("bundle/bin/generator", &fs::read(generator).unwrap());
            lab.put(
                "bundle/source-manifest.json",
                &fs::read(&lab.manifest).unwrap(),
            );
            for (index, name) in ["v6_lite", "v6_deep"].into_iter().enumerate() {
                let pack: audit_pack::Pack = serde_json::from_slice(&lab.packs[index]).unwrap();
                let mut companies = gates::company_inventory(&pack.companies);
                for (ordinal, entry) in companies.iter_mut().enumerate() {
                    entry.id = format!("plan-{ordinal}");
                }
                let plan = PublicTierPlan {
                    schema: "identitybench.v6.public-tier-plan.v1".into(),
                    tier: name.into(),
                    companies,
                };
                lab.put(
                    &format!("{name}-plan.json"),
                    &serde_json::to_vec(&plan).unwrap(),
                );
                // Pre-beacon audit corpus and its summary, its production manifest, the
                // generator's production index beside it and the clean-room comparison.
                let corpus = lab.put(&format!("{name}-audit-pack.json"), &corpora[index]);
                let count = pack.companies.len();
                let corpus_pin = protocol::digest(fs::read(corpus).unwrap());
                lab.put(
                    &matrix::production_index_name(name),
                    &serde_json::to_vec(
                        &json!({"schema":matrix::PRODUCTION_INDEX_SCHEMA,"tier":name,
                        "pack_sha256":corpus_pin,"companies":vec![PRODUCTIONS; count]}),
                    )
                    .unwrap(),
                );
                let before = summary(
                    name,
                    count,
                    &corpus_pin,
                    &lab.manifest_pin,
                    &lab.driver(),
                    &[],
                );
                lab.put(&format!("{name}-audit-summary.json"), &before);
                lab.put(&format!("{name}-audit/summary.json"), &before);
                lab.put(
                    &format!("{name}-productions.json"),
                    &serde_json::to_vec(&json!({"schema":matrix::PRODUCTIONS_SCHEMA,"tier":name,
                        "audit_pack_sha256":corpus_pin,"productions":PRODUCTIONS}))
                    .unwrap(),
                );
                lab.put(
                    &format!("{name}-comparison.json"),
                    &lab.comparison(&corpus_pin, &|_| {}),
                );
                // The ranked pack's own audit, proof panel and production index.
                let ranked_pin = protocol::digest(&lab.packs[index]);
                let mut slots = Vec::new();
                let mut cases = Vec::new();
                for (slot, company) in pack.companies.iter().enumerate() {
                    let (receipt, flips) = matrix::tests::receipts(company);
                    let bytes = serde_json::to_vec(&receipt).unwrap();
                    lab.put(&format!("{name}-ranked-audit/slot-{slot:04}.json"), &bytes);
                    slots.push(protocol::digest(&bytes));
                    cases.extend(flips);
                }
                let after = summary(
                    name,
                    count,
                    &ranked_pin,
                    &lab.manifest_pin,
                    &lab.driver(),
                    &slots,
                );
                lab.put(&format!("{name}-ranked-audit/summary.json"), &after);
                lab.put(
                    &format!("{name}-panel.json"),
                    &lab.panel(&ranked_pin, cases),
                );
                // The generator's production index, drawn beside the pack.
                lab.put(
                    &format!("fixture/{}", matrix::production_index_name(name)),
                    &serde_json::to_vec(
                        &json!({"schema":matrix::PRODUCTION_INDEX_SCHEMA,"tier":name,
                        "pack_sha256":ranked_pin,"companies":vec![PRODUCTIONS; count]}),
                    )
                    .unwrap(),
                );
            }
            let custody = lab.custody(&|_| {});
            lab.put("custody.json", &custody);
            for name in ["v6_lite", "v6_deep"] {
                let path = lab.matrix_for(name, &lab.coverage_receipts(name));
                fs::rename(path, lab.at(&format!("{name}-matrix.json"))).unwrap();
            }
            lab.put("strict-dev-evidence.json", b"test-only Dev direct evidence");
            for (source, alias) in [
                ("v6_lite-panel.json", "lite-panel.json"),
                ("v6_deep-panel.json", "deep-panel.json"),
            ] {
                let bytes = fs::read(lab.at(source)).unwrap();
                lab.put(alias, &bytes);
            }
            lab.put("round-1000.json", ROUND_1000.as_bytes());
            lab.put("round-30m.json", ROUND_30M.as_bytes());
            lab
        }
        fn at(&self, name: &str) -> PathBuf {
            self.private.join(name)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.at(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            path
        }
        /// A name no earlier call used, for create-new outputs.
        fn fresh(&self, stem: &str) -> PathBuf {
            self.serial.set(self.serial.get() + 1);
            self.at(&format!("{stem}-{}", self.serial.get()))
        }
        fn driver(&self) -> String {
            protocol::digest(fs::read(&self.exe).unwrap())
        }
        fn registry(&self) -> ib_v6::audit::Registry {
            ib_v6::audit::Registry::parse(&fs::read(self.at("audit-registry.jsonl")).unwrap())
                .unwrap()
        }
        fn expected_corpora(&self) -> BTreeMap<String, BTreeMap<String, String>> {
            let mut corpora = BTreeMap::from([(
                ib_v6::audit::DEV_CORPUS.to_owned(),
                company_digests(&companies::load_dev_companies().unwrap()).unwrap(),
            )]);
            for name in ["v6_lite", "v6_deep"] {
                let pack: audit_pack::Pack = serde_json::from_slice(
                    &fs::read(self.at(&format!("{name}-audit-pack.json"))).unwrap(),
                )
                .unwrap();
                let sha256 = self.pin(&format!("{name}-audit-pack.json"));
                corpora.insert(sha256, company_digests(&pack.companies).unwrap());
            }
            corpora
        }
        fn pin(&self, name: &str) -> String {
            protocol::digest(fs::read(self.at(name)).unwrap())
        }
        /// What a passing `v6 proof-panel` re-execution would return for these cases.
        fn panel(&self, pack_sha256: &str, cases: Vec<Value>) -> Vec<u8> {
            self.panel_missing(pack_sha256, cases, &[])
        }
        /// The same result with `missing` candidate obligations that no case flipped.
        fn panel_missing(
            &self,
            pack_sha256: &str,
            cases: Vec<Value>,
            missing: &[Value],
        ) -> Vec<u8> {
            let covered = matrix::tests::obligation_count(&cases);
            serde_json::to_vec(&json!({"schema":super::super::proof_panel::AUDIT_SCHEMA,
                "pack_sha256":pack_sha256,"driver_sha256":self.driver(),
                "source_manifest_sha256":self.manifest_pin,"passed":missing.is_empty(),
                "expected_candidate_obligations":covered + missing.len(),
                "covered_candidate_obligations":covered,"missing":missing,
                "mutants":matrix::tests::mutants_of(&cases),"cases":cases}))
            .unwrap()
        }
        /// `comparison.json` of a passed `v6 audit compare` over one audit corpus.
        fn comparison(&self, corpus_pin: &str, edit: &dyn Fn(&mut Value)) -> Vec<u8> {
            let registry = self.registry();
            let sessions = registry.sessions();
            let covered = sessions
                .iter()
                .filter(|session| session.corpus == corpus_pin)
                .count();
            let boundary = sessions
                .iter()
                .filter(|session| {
                    session.corpus == corpus_pin
                        && session.transport == "process_boundary"
                        && session.lock_sha256.is_some()
                })
                .count();
            let locked = sessions
                .iter()
                .filter(|session| session.corpus == corpus_pin && session.lock_sha256.is_some())
                .count();
            let without_lock = sessions
                .iter()
                .filter(|session| session.corpus == corpus_pin && session.lock_sha256.is_none())
                .count();
            let mut value = json!({"kind":"audit_comparison","corpus":"audit_pack","pack_sha256":corpus_pin,
                "registry_head":registry.head(),"driver_sha256":self.driver(),"passed":true,"ranked":false,
                "companies":covered,"companies_without_an_outright_boundary_match":0,"sessions":covered,
                "sessions_matching_outright":covered,
                "registry_entries":registry.len(),"sessions_of_other_corpora":sessions.len() - covered,
                "custody_registry_head_bound":true,"findings_blocking":0,
                "boundary_sessions_verified_from_process_receipts":boundary,
                "locks_reproduced_from_session_journals":locked,
                "sessions_without_lock":without_lock,"sessions_locked":locked,"sessions_malformed":0,
                "adjudication_sha256":null,"adjudications":0,
                "scripted_sessions":{"count":0,"label":"scripted_rehearsal_not_determinacy_evidence"}});
            edit(&mut value);
            serde_json::to_vec(&value).unwrap()
        }
        /// `comparison.json` of a passed `v6 audit compare` over all public Dev companies.
        fn dev_comparison(&self, edit: &dyn Fn(&mut Value)) -> Vec<u8> {
            let registry = self.registry();
            let sessions: Vec<_> = registry
                .sessions()
                .into_iter()
                .filter(|session| session.corpus == ib_v6::audit::DEV_CORPUS)
                .collect();
            let expected = companies::load_dev_companies().unwrap().len();
            let locked = sessions
                .iter()
                .filter(|session| session.lock_sha256.is_some())
                .count();
            let boundary = sessions
                .iter()
                .filter(|session| {
                    session.transport == "process_boundary" && session.lock_sha256.is_some()
                })
                .count();
            let mut value = json!({"kind":"audit_comparison","corpus":"v6_dev","pack_sha256":null,
                "registry_head":registry.head(),"driver_sha256":self.driver(),"passed":true,"ranked":false,
                "companies":expected,"companies_without_an_outright_boundary_match":0,"sessions":sessions.len(),
                "sessions_matching_outright":expected,"findings_blocking":0,
                "registry_entries":registry.len(),"sessions_of_other_corpora":registry.sessions().len() - sessions.len(),
                "sessions_locked":locked,"locks_reproduced_from_session_journals":locked,
                "boundary_sessions_verified_from_process_receipts":boundary,
                "sessions_without_lock":sessions.len() - locked,"sessions_malformed":0,
                "scripted_sessions":{"count":0,"label":"scripted_rehearsal_not_determinacy_evidence"}});
            edit(&mut value);
            serde_json::to_vec(&value).unwrap()
        }
        /// Schema-v3 custody of both audit corpora, their production manifests and indexes,
        /// and the registry head.
        fn custody(&self, edit: &dyn Fn(&mut Value)) -> Vec<u8> {
            let tier = |name: &str| {
                json!({"pack":self.at(&format!("{name}-audit-pack.json")),
                    "pack_sha256":self.pin(&format!("{name}-audit-pack.json")),
                    "audit_dir":self.at(&format!("{name}-audit")),
                    "summary_sha256":self.pin(&format!("{name}-audit-summary.json")),
                    "productions_sha256":self.pin(&format!("{name}-productions.json")),
                    "audit_production_index_sha256":self.pin(&matrix::production_index_name(name))})
            };
            let mut value = json!({"schema":custody::SCHEMA_V3,
                "custody_kind":"operator_pre_beacon_corpus","source_manifest":self.manifest,
                "source_manifest_sha256":self.manifest_pin,"driver_sha256":self.driver(),
                "lite":tier("v6_lite"),"deep":tier("v6_deep"),
                "audit_session_registry_head":self.registry().head()});
            edit(&mut value);
            serde_json::to_vec(&value).unwrap()
        }
        fn coverage_receipts(&self, tier: &str) -> CoverageReceipts {
            CoverageReceipts {
                proof_panel_evidence: Some(self.at(&format!("{tier}-panel.json"))),
                proof_panel_evidence_sha256: Some(self.pin(&format!("{tier}-panel.json"))),
                productions: Some(self.at(&format!("{tier}-productions.json"))),
                productions_sha256: Some(self.pin(&format!("{tier}-productions.json"))),
                custody: Some(self.at("custody.json")),
                custody_sha256: Some(self.pin("custody.json")),
                reexecution_receipt: None,
                reexecution_receipt_sha256: None,
            }
        }
        /// What `v6 coverage` writes for the ranked pack of `tier` from these receipts,
        /// with the production index the generator draws beside it.
        fn matrix_for(&self, tier: &str, receipts: &CoverageReceipts) -> PathBuf {
            let index = format!("fixture/{}", matrix::production_index_name(tier));
            let computed = matrix::compute(
                &matrix::MatrixInputs {
                    exe: &self.exe,
                    pack: &self.at(&format!("fixture/{tier}.json")),
                    pack_sha256: &protocol::digest(&self.packs[usize::from(tier == "v6_deep")]),
                    audit_dir: &self.at(&format!("{tier}-ranked-audit")),
                    summary_sha256: &self.pin(&format!("{tier}-ranked-audit/summary.json")),
                    source_manifest: &self.manifest,
                    production_index: Some((&self.at(&index), &self.pin(&index))),
                    jobs: 1,
                },
                receipts,
                matrix::tests::replayed,
            )
            .unwrap();
            let path = self.fresh("matrix");
            fs::write(&path, matrix::matrix_bytes(&computed.matrix).unwrap()).unwrap();
            path
        }
        /// Writes a source snapshot of `paths` and returns its manifest digest.
        fn snapshot(&self, paths: &[&str], salt: &str) -> String {
            let files: Vec<Value> = paths
                .iter()
                .map(|path| {
                    let bytes = format!("{salt}{path}");
                    self.put(&format!("snapshot/{path}"), bytes.as_bytes());
                    json!({"path":path,"sha256":protocol::digest(&bytes)})
                })
                .collect();
            let bytes =
                serde_json::to_vec(&json!({"scope":"public_dev_build_snapshot","files":files}))
                    .unwrap();
            fs::write(&self.manifest, &bytes).unwrap();
            protocol::digest(&bytes)
        }
        /// A second synthetic source root whose bytes and driver differ from the older
        /// custody snapshot, as they may after a local engine repair.
        fn repaired_snapshot(&self) -> (PathBuf, Vec<u8>, String) {
            let mut source: Value =
                serde_json::from_slice(&fs::read(&self.manifest).unwrap()).unwrap();
            let current_root = self.at("repaired-source");
            for (index, row) in source["files"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                let relative = row["path"].as_str().unwrap().to_owned();
                let mut bytes = fs::read(self.manifest.parent().unwrap().join(&relative)).unwrap();
                if index == 0 {
                    bytes = b"synthetic repaired public source snapshot".to_vec();
                }
                row["sha256"] = json!(protocol::digest(&bytes));
                let path = current_root.join(&relative);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap();
            }
            let manifest_bytes = serde_json::to_vec(&source).unwrap();
            let manifest_path = self.put("repaired-source/source-manifest.json", &manifest_bytes);
            (
                manifest_path,
                manifest_bytes.clone(),
                protocol::digest(manifest_bytes),
            )
        }
        /// A stand-in generator: `ranked KEY PRECOMMIT BEACON_RECORD OUT` creates OUT
        /// and writes both ranked packs and a draw ledger into it.
        fn generator(&self, name: &str, extra: &str) -> PathBuf {
            let fixture = self.at("fixture");
            let script = format!(
                "#!/bin/sh\nset -eu\n[ \"$#\" = 5 ] && [ \"$1\" = ranked ] || exit 64\n\
                 [ -r \"$2\" ] && [ -r \"$3\" ] && [ -r \"$4\" ] || exit 65\n/bin/mkdir \"$5\"\n\
                 /bin/cp \"{0}/\"*.json \"$5/\"\n{extra}\n",
                fixture.display()
            );
            let path = self.put(name, script.as_bytes());
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        }
        fn precommit_args(&self, rehearsal: bool, ledger: Option<&Path>) -> PrecommitArgs {
            PrecommitArgs {
                out: self.fresh("precommit"),
                round: ROUND,
                rehearsal,
                ledger: ledger.map(Path::to_owned),
                supersedes: vec![],
                release_calibration_input: (!rehearsal).then(|| {
                    self.put(
                        "synthetic-calibration.json",
                        b"synthetic calibration fixture",
                    )
                }),
                owner_calibration_certification: None,
                release_review: (!rehearsal).then(|| self.at("synthetic-review.json")),
                source_manifest: self.manifest.clone(),
                source_manifest_sha256: self.manifest_pin.clone(),
                generator_bundle: self.at("bundle"),
                generator_binary: self.at("generator"),
                key_file: self.at("stream-key"),
                lite_plan: self.at("v6_lite-plan.json"),
                lite_audit_pack: self.at("v6_lite-audit-pack.json"),
                lite_audit_summary: self.at("v6_lite-audit-summary.json"),
                deep_plan: self.at("v6_deep-plan.json"),
                deep_audit_pack: self.at("v6_deep-audit-pack.json"),
                deep_audit_summary: self.at("v6_deep-audit-summary.json"),
                lite_productions: self.at("v6_lite-productions.json"),
                deep_productions: self.at("v6_deep-productions.json"),
                lite_clean_room_comparison: Some(self.at("v6_lite-comparison.json")),
                deep_clean_room_comparison: Some(self.at("v6_deep-comparison.json")),
                dev_clean_room_comparison: Some(self.at("v6_dev-comparison.json")),
                dev_direct_evidence: (!rehearsal).then(|| self.at("strict-dev-evidence.json")),
                dev_direct_evidence_sha256: (!rehearsal)
                    .then(|| self.pin("strict-dev-evidence.json")),
                lite_proof_panel_evidence: (!rehearsal).then(|| self.at("lite-panel.json")),
                lite_proof_panel_evidence_sha256: (!rehearsal).then(|| self.pin("lite-panel.json")),
                deep_proof_panel_evidence: (!rehearsal).then(|| self.at("deep-panel.json")),
                deep_proof_panel_evidence_sha256: (!rehearsal).then(|| self.pin("deep-panel.json")),
                audit_session_registry: Some(self.at("audit-registry.jsonl")),
                prior_audit_evidence: vec![],
                custody: Some(self.at("custody.json")),
                custody_sha256: Some(self.pin("custody.json")),
                public_kernel_revision: "kernel-1".into(),
                generator_revision: "generator-1".into(),
                replay_revision: "replay-1".into(),
                reference_tool_revision: "reference-1".into(),
                scoring_revision: "scoring-1".into(),
                jobs: 1,
                lite_reexecution_receipt: None,
                lite_reexecution_receipt_sha256: None,
                deep_reexecution_receipt: None,
                deep_reexecution_receipt_sha256: None,
            }
        }
        /// Writes a record at a time three hours before the round and returns its path and digest.
        fn precommitted(&self, args: PrecommitArgs) -> Result<(PathBuf, String)> {
            let out = args.out.clone();
            let (report, code) =
                precommit_for_test(&self.root, &self.exe, args, round_time() - 3 * 3600)?;
            assert_eq!(code, 0);
            let pin = protocol::digest(fs::read(&out).unwrap());
            assert_eq!(report["precommit_sha256"], pin);
            Ok((out, pin))
        }
        fn draw_args(&self) -> DrawArgs {
            DrawArgs {
                generator: self.at("generator"),
                key_file: self.at("stream-key"),
                beacon_record: self.at("round-1000.json"),
            }
        }
        fn no_publication() -> PublicationArgs {
            PublicationArgs {
                ledger: None,
                receipt: None,
                tsa_ca: None,
                tsa_untrusted: None,
                superseded: vec![],
                openssl: "openssl".into(),
            }
        }
        fn materialize_args(&self, record: &Path, pin: &str, rehearsal: bool) -> MaterializeArgs {
            MaterializeArgs {
                precommit: record.to_owned(),
                precommit_sha256: pin.to_owned(),
                rehearsal,
                publication: Self::no_publication(),
                draw: self.draw_args(),
                out: self.fresh("materialized"),
            }
        }
        /// A rehearsal materialization, which takes no publication evidence.
        fn materialized(&self, record: &Path, pin: &str) -> PathBuf {
            let args = self.materialize_args(record, pin, true);
            let out = args.out.clone();
            materialize(&self.root, args, None).unwrap();
            out
        }
        fn receipt(&self, pin: &str, push_unix_time: u64) -> PathBuf {
            let receipt = PrecommitReceipt {
                schema: PRECOMMIT_RECEIPT_SCHEMA.into(),
                precommit_sha256: pin.to_owned(),
                commit_id: "0123456789abcdef0123456789abcdef01234567".into(),
                push_unix_time,
                rfc3161_token_base64: TOKEN_BASE64.into(),
            };
            let path = self.fresh("receipt");
            fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
            path
        }
        fn publication(&self, ledger: &Path, receipt: &Path) -> PublicationArgs {
            PublicationArgs {
                ledger: Some(ledger.to_owned()),
                receipt: Some(receipt.to_owned()),
                ..Self::no_publication()
            }
        }
        fn build_args(
            &self,
            tier: &str,
            record: &Path,
            pin: &str,
            materialized: &Path,
        ) -> BuildArgs {
            BuildArgs {
                tier: tier.into(),
                precommit: record.to_owned(),
                precommit_sha256: pin.to_owned(),
                rehearsal: false,
                publication: Self::no_publication(),
                draw: self.draw_args(),
                source_manifest: self.manifest.clone(),
                build_receipt: materialized.join("build-receipt.json"),
                redraw_scratch_dir: None,
                plan: self.at(&format!("{tier}-plan.json")),
                audit_dir: self.at(&format!("{tier}-ranked-audit")),
                audit_summary_sha256: self.pin(&format!("{tier}-ranked-audit/summary.json")),
                coverage_matrix: Some(self.at(&format!("{tier}-matrix.json"))),
                receipts: self.coverage_receipts(tier),
                clean_room_attestation: Some(self.at(&format!("{tier}-comparison.json"))),
                private_key_file: None,
                coverage_out: self
                    .root
                    .join(format!("coverage-{}.json", self.serial.get())),
                out: self.root.join(format!("seal-{}.json", self.serial.get())),
                jobs: 1,
            }
        }
    }

    #[test]
    fn a_rehearsal_runs_offline_end_to_end_and_is_never_a_seal() {
        let lab = Lab::new();
        // A round already emitted cannot be precommitted for sealing, at any clock.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let sealing = lab.precommit_args(false, Some(&lab.at("ledger.json")));
        let error = precommit_for_test(&lab.root, &lab.exe, sealing, now)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--rehearsal"), "{error}");
        assert!(!lab.at("ledger.json").exists());

        let args = lab.precommit_args(true, None);
        let record_path = args.out.clone();
        let (report, _) = precommit_for_test(&lab.root, &lab.exe, args, now).unwrap();
        assert_eq!(report["sealing"], false);
        assert_eq!(report["rehearsal"], true);
        let pin = protocol::digest(fs::read(&record_path).unwrap());
        let record = read_precommit(&record_path, &pin).unwrap();
        assert!(!record.sealing);

        // Every later step must be told it is a rehearsal, and says so in what it writes.
        let unflagged = lab.materialize_args(&record_path, &pin, false);
        let out = unflagged.out.clone();
        let error = materialize(&lab.root, unflagged, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--rehearsal"), "{error}");
        assert!(!out.exists());
        // A rehearsal is drawn without publication evidence, and refuses any.
        let mut published = lab.materialize_args(&record_path, &pin, true);
        published.publication.ledger = Some(lab.at("ledger.json"));
        let out = published.out.clone();
        let error = materialize(&lab.root, published, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("no publication evidence"), "{error}");
        assert!(!out.exists());
        let materialized = lab.materialized(&record_path, &pin);
        let receipt: Value =
            serde_json::from_slice(&fs::read(materialized.join("build-receipt.json")).unwrap())
                .unwrap();
        assert_eq!(receipt["sealing"], false);
        assert_eq!(receipt["rehearsal"], true);

        let build_with = |edit: &dyn Fn(&mut BuildArgs)| {
            lab.fresh("build");
            let mut args = lab.build_args("v6_lite", &record_path, &pin, &materialized);
            args.rehearsal = true;
            edit(&mut args);
            let outputs = (args.out.clone(), args.coverage_out.clone());
            (
                build(
                    &lab.root,
                    &lab.exe,
                    args,
                    None,
                    receipts,
                    matrix::tests::replayed,
                ),
                outputs,
            )
        };
        let (refused, (out, coverage_out)) = build_with(&|args| args.rehearsal = false);
        assert!(refused.unwrap_err().to_string().contains("--rehearsal"));
        // A rehearsal stays unsigned even if an operator key is supplied.
        let (built, (unsigned_out, _)) =
            build_with(&|args| args.private_key_file = Some(lab.at("operator-key")));
        assert_eq!(built.unwrap().0["artifact"], "rehearsal_seal");
        let unsigned: Value = read_json(&unsigned_out, "rehearsal").unwrap();
        assert_eq!(unsigned["signed"], false);
        assert_eq!(unsigned["signature_hex"], Value::Null);
        let (refused, _) =
            build_with(&|args| args.publication.ledger = Some(lab.at("ledger.json")));
        assert!(refused.is_err());
        assert!(!out.exists() && !coverage_out.exists());

        // Unmet coverage does not stop a rehearsal; it is recorded.
        let (built, (out, coverage_out)) = build_with(&|args| args.clean_room_attestation = None);
        let (report, code) = built.unwrap();
        assert_eq!(code, 0);
        assert_eq!(report["artifact"], "rehearsal_seal");
        for key in [
            "sealing",
            "signed",
            "sealed",
            "ranked",
            "publication_eligible",
        ] {
            assert_eq!(report[key], false, "{key}");
        }
        assert_eq!(report["rehearsal"], true);
        assert_eq!(report["unmet"], 2);
        let written = fs::read(&out).unwrap();
        let seal: Value = serde_json::from_slice(&written).unwrap();
        assert_eq!(seal["schema"], REHEARSAL_SEAL_SCHEMA);
        assert_eq!(seal["sealing"], false);
        assert_eq!(seal["signed"], false);
        assert_eq!(seal["signature_hex"], Value::Null);
        assert_eq!(seal["payload"]["precommit_receipt_sha256"], Value::Null);
        assert_eq!(seal["payload"]["precommit_sha256"], pin);
        let unmet = seal["unmet"].as_array().unwrap();
        assert!(unmet.iter().any(|row| row["witness"] == "clean_room_audit"));
        assert!(
            unmet.iter().any(|row| {
                row["witness"] == "proof_panel" && row["arm"] == "direct_disclosure"
            })
        );
        // It is neither a signed seal nor a payload that could be signed.
        assert!(serde_json::from_slice::<SignedSeal>(&written).is_err());
        assert!(serde_json::from_value::<SealPayload>(seal["payload"].clone()).is_err());
        let coverage: Value = serde_json::from_slice(&fs::read(&coverage_out).unwrap()).unwrap();
        assert_eq!(coverage["sealing"], false);
        assert_eq!(coverage["rehearsal"], true);
        assert_eq!(coverage["independent_targeting"]["complete"], false);
        // Built without a re-execution receipt, the record says the evidence was
        // re-executed inline.
        assert_eq!(
            coverage["reexecution"],
            json!({"mode":"inline","receipt_sha256":null})
        );
        assert_eq!(
            seal["payload"]["coverage_sha256"],
            protocol::digest(fs::read(&coverage_out).unwrap())
        );

        // Nothing public can turn it into a seal: the ledger does not admit it, it cannot
        // be voided, and seal verification refuses the record outright.
        let ledger = lab.at("rehearsal-ledger.json");
        fs::write(
            &ledger,
            pretty(&PrecommitLedger {
                schema: PRECOMMIT_LEDGER_SCHEMA.into(),
                entries: vec![LedgerEntry::Precommit(
                    LedgerPrecommit::of(&record).unwrap(),
                )],
            })
            .unwrap(),
        )
        .unwrap();
        assert!(load_ledger(&ledger).unwrap().admit(&record, &[]).is_err());
        let voided = void(
            &lab.root,
            VoidArgs {
                precommit: record_path.clone(),
                precommit_sha256: pin.clone(),
                failing_receipt: lab.at("clean-room.json"),
                ledger: ledger.clone(),
                out: lab.fresh("void"),
            },
        );
        assert!(voided.unwrap_err().to_string().contains("rehearsal"));
        let forged = attestation::sign_seal(
            {
                let mut payload = seal["payload"].clone();
                payload["precommit_receipt_sha256"] = json!("0".repeat(64));
                serde_json::from_value(payload).unwrap()
            },
            &lab.at("operator-key"),
        )
        .unwrap();
        let forged_path = lab.put("forged-seal.json", &serde_json::to_vec(&forged).unwrap());
        let publication = lab.publication(&ledger, &lab.receipt(&pin, 1));
        let error = verify_public(
            &lab.root,
            &PublicSeal {
                seal: &forged_path,
                public_key: &attestation::operator_public_key(&lab.at("operator-key")).unwrap(),
                tier: "v6_lite",
                payload_sha256: &attestation::payload_sha256(
                    &attestation::canonical_seal(&forged.payload).unwrap(),
                ),
                precommit: &record_path,
                precommit_sha256: &pin,
                beacon_record: &lab.at("round-1000.json"),
                coverage: &coverage_out,
                publication: &publication,
            },
            Some(&Stamped {
                time: 1,
                digest: pin.clone(),
            }),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("rehearsal"), "{error}");
    }

    /// A sealing precommit listed in a fresh ledger, its receipt, and the materialized packs.
    struct Published {
        record: PathBuf,
        pin: String,
        ledger: PathBuf,
        receipt: PathBuf,
        materialized: PathBuf,
    }
    impl Published {
        fn new(lab: &Lab) -> Self {
            let ledger = lab.fresh("ledger").with_extension("json");
            let (record, pin) = lab
                .precommitted(lab.precommit_args(false, Some(&ledger)))
                .unwrap();
            Self::of(lab, record, pin, ledger, vec![])
        }
        /// A listed sealing record, its receipt and its materialization, which needs the
        /// same publication evidence a seal does.
        fn of(
            lab: &Lab,
            record: PathBuf,
            pin: String,
            ledger: PathBuf,
            superseded: Vec<PathBuf>,
        ) -> Self {
            let receipt = lab.receipt(&pin, round_time() - 7_000);
            let mut args = lab.materialize_args(&record, &pin, false);
            args.publication = lab.publication(&ledger, &receipt);
            args.publication.superseded = superseded;
            let materialized = args.out.clone();
            let witness = Stamped {
                time: round_time() - 6_900,
                digest: pin.clone(),
            };
            materialize(&lab.root, args, Some(&witness)).unwrap();
            Self {
                receipt,
                materialized,
                record,
                pin,
                ledger,
            }
        }
        fn witness(&self) -> Stamped {
            Stamped {
                time: round_time() - 6_900,
                digest: self.pin.clone(),
            }
        }
        fn build_args(&self, lab: &Lab, tier: &str) -> BuildArgs {
            lab.fresh("build");
            let mut args = lab.build_args(tier, &self.record, &self.pin, &self.materialized);
            args.publication = lab.publication(&self.ledger, &self.receipt);
            args.private_key_file = Some(lab.at("operator-key"));
            args
        }
    }

    #[test]
    fn a_synthetic_full_tier_precommit_fails_closed_without_current_direct_evidence() {
        let lab = Lab::new();
        let published = Published::new(&lab);
        let record = read_precommit(&published.record, &published.pin).unwrap();
        assert!(record.sealing);
        assert_eq!(record.version, pack::STREAM_VERSION);
        assert_eq!(record.schema, PRECOMMIT_SCHEMA_V5);
        let direct = record.direct_obligations.as_ref().unwrap();
        let target_contract = ib_v6::coverage::mutants::targeting::contract_sha256();
        assert_eq!(
            direct.dev.evidence_sha256,
            lab.pin("strict-dev-evidence.json")
        );
        assert_eq!(
            direct.v6_lite.as_ref().unwrap().proof_manifest_sha256,
            lab.pin("lite-panel.json")
        );
        assert_eq!(
            direct.v6_deep.as_ref().unwrap().proof_manifest_sha256,
            lab.pin("deep-panel.json")
        );
        assert_eq!(direct.dev.target_contract_sha256, target_contract);
        assert_eq!(
            direct.v6_lite.as_ref().unwrap().target_contract_sha256,
            target_contract
        );
        assert_eq!(
            direct.v6_deep.as_ref().unwrap().target_contract_sha256,
            target_contract
        );

        // Keep the complete broad tier and its existing receipts. The generic synthetic
        // panels carry no current strict evidence, so the drawn tier's direct disclosure
        // is stale; a stale disclosure refuses a real seal (an incomplete one would not).
        let args = published.build_args(&lab, "v6_lite");
        let (out, coverage_out) = (args.out.clone(), args.coverage_out.clone());
        let error = build(
            &lab.root,
            &lab.exe,
            args,
            Some(&published.witness()),
            receipts,
            matrix::tests::replayed,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("new real seals require current independently targeted evidence"),
            "{error}"
        );
        assert!(!out.exists() && !coverage_out.exists());
        let matrix_path = lab.matrix_for("v6_lite", &lab.coverage_receipts("v6_lite"));
        let matrix: Value = serde_json::from_slice(&fs::read(matrix_path).unwrap()).unwrap();
        let direct = &matrix["independent_targeting"];
        assert_eq!(direct["complete"], false);
        assert_eq!(direct["scope"], DIRECT_DISCLOSURE_SCOPE);
        let expected = direct["expected"].as_u64().unwrap();
        assert!(expected > 0);
        assert_eq!(direct["missing"].as_array().unwrap().len() as u64, expected);
    }

    #[test]
    fn rehearsal_payload_and_coverage_keep_full_tier_provenance() {
        let lab = Lab::new();
        let (record_path, pin) = lab.precommitted(lab.precommit_args(true, None)).unwrap();
        let record = read_precommit(&record_path, &pin).unwrap();
        let materialized = lab.materialized(&record_path, &pin);

        for (index, tier) in ["v6_lite", "v6_deep"].into_iter().enumerate() {
            lab.fresh("build");
            let mut args = lab.build_args(tier, &record_path, &pin, &materialized);
            args.rehearsal = true;
            let (out, coverage_out) = (args.out.clone(), args.coverage_out.clone());
            let (report, code) = build(
                &lab.root,
                &lab.exe,
                args,
                None,
                receipts,
                matrix::tests::replayed,
            )
            .unwrap();
            assert_eq!(code, 0, "{report}");
            assert_eq!(report["artifact"], "rehearsal_seal");
            assert_eq!(report["publication_eligible"], false);
            let seal: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
            let payload = &seal["payload"];
            let committed = record.tier(tier).unwrap();
            assert_eq!(seal["schema"], REHEARSAL_SEAL_SCHEMA);
            assert_eq!(seal["signed"], false);
            assert_eq!(seal["signature_hex"], Value::Null);
            assert_eq!(payload["tier"], tier);
            assert_eq!(payload["beacon_id"], "quicknet:1000");
            let round: BeaconRecord = serde_json::from_str(ROUND_1000).unwrap();
            assert_eq!(payload["beacon_sha256"], round.randomness);
            assert_eq!(payload["precommit_sha256"], pin);
            assert_eq!(payload["precommit_receipt_sha256"], Value::Null);
            assert_eq!(
                payload["plan_sha256"],
                lab.pin(&format!("{tier}-plan.json"))
            );
            assert_eq!(payload["plan_sha256"], committed.plan_sha256);
            assert_eq!(
                payload["pack_commitment_sha256"],
                record.pack_commitment(tier).unwrap()
            );
            assert_eq!(
                payload["materialization_sha256"],
                attestation::sealed_pack_digest(&lab.packs[index])
            );
            assert_eq!(payload["spec_sha256"], protocol::digest(SPEC_PATH));
            assert_eq!(payload["schema_sha256"], record.schema_sha256);
            assert_eq!(payload["scoring_revision"], "scoring-1");
            assert_eq!(payload["public_kernel_revision"], "kernel-1");
            assert_eq!(payload["generator_revision"], "generator-1");
            assert_eq!(payload["replay_revision"], "replay-1");
            assert_eq!(payload["reference_tool_revision"], "reference-1");
            let coverage_bytes = fs::read(&coverage_out).unwrap();
            assert_eq!(
                payload["coverage_sha256"],
                protocol::digest(&coverage_bytes)
            );
            let n = if index == 0 { 24 } else { 72 };
            assert_eq!(payload["counts"]["companies"], n);
            assert_eq!(payload["counts"]["posture_counts"], json!(vec![n / 3; 3]));
            assert_eq!(
                payload["counts"]["active_domain_counts"],
                json!(vec![n * 3 / 8; 8])
            );
            assert_eq!(payload["counts"]["industry_pattern_cells"], 24);
            let pack: audit_pack::Pack = serde_json::from_slice(&lab.packs[index]).unwrap();
            let episodes: Vec<String> = pack
                .companies
                .iter()
                .map(|company| {
                    let backend = PublicWorkbench::new(&lab.exe, company);
                    protocol::digest(
                        serde_json::to_vec(&(
                            backend.opening(),
                            backend.discovery(),
                            companies::starter_program(company),
                        ))
                        .unwrap(),
                    )
                })
                .collect();
            assert_eq!(
                episodes.iter().collect::<BTreeSet<_>>().len(),
                episodes.len()
            );
            assert_eq!(
                payload["episode_sha256"],
                protocol::digest(
                    serde_json::to_vec(
                        &json!({"domain":"identitybench/v6/episodes/v1","companies":episodes})
                    )
                    .unwrap()
                )
            );
            let oracle: Vec<_> = pack
                .companies
                .iter()
                .map(|company| {
                    (
                        protocol::digest(&company.id),
                        protocol::digest(&company.name),
                    )
                })
                .collect();
            assert_eq!(
                payload["oracle_sha256"],
                protocol::digest(
                    serde_json::to_vec(
                        &json!({"domain":"identitybench/v6/oracles/v1","companies":oracle})
                    )
                    .unwrap()
                )
            );

            let coverage: Value = serde_json::from_slice(&coverage_bytes).unwrap();
            assert_eq!(coverage["schema"], SEAL_COVERAGE_SCHEMA);
            assert_eq!(coverage["sealing"], false);
            assert_eq!(coverage["unmet"].as_array().unwrap().len(), 1);
            assert!(coverage["unmet"].as_array().unwrap().iter().any(|row| {
                row["witness"] == "proof_panel" && row["arm"] == "direct_disclosure"
            }));
            assert_eq!(coverage["voided_precommits"], 0);
            assert_eq!(coverage["not_exercised"], json!(coverage::NOT_EXERCISED));
            assert_eq!(coverage["pack_sha256"], payload["materialization_sha256"]);
            assert_eq!(
                coverage["reachability"]["max_reference_request_bytes"],
                50_000 + n - 1
            );
            assert_eq!(coverage["reachability"]["evidence_pages"], 2 * n);
            assert_eq!(coverage["world_size"]["discovery_limit_bytes"], 60_000);
            assert!(
                coverage["world_size"]["max_discovery_bytes"]
                    .as_u64()
                    .unwrap()
                    > 0
            );
            assert_eq!(
                coverage["draw_ledger_sha256"],
                protocol::digest(br#"{"draws":96}"#)
            );
            assert_eq!(
                coverage["build_receipt_sha256"],
                protocol::digest(fs::read(materialized.join("build-receipt.json")).unwrap())
            );
            assert_eq!(
                coverage["productions_sha256"],
                lab.pin(&format!("{tier}-productions.json"))
            );
            assert_eq!(coverage["productions_sha256"], committed.productions_sha256);
            assert_eq!(coverage["audit_pack_sha256"], committed.audit_pack_sha256);
            assert_eq!(
                coverage["audit_session_registry_head"],
                lab.registry().head()
            );
            assert_eq!(coverage["custody_sha256"], lab.pin("custody.json"));
            assert_eq!(
                coverage["proof_panel_evidence_sha256"],
                lab.pin(&format!("{tier}-panel.json"))
            );
            let panel = fs::read(lab.at(&format!("{tier}-panel.json"))).unwrap();
            assert_eq!(
                coverage["proof_panel_reexecuted_sha256"],
                protocol::digest(
                    serde_json::to_vec(&serde_json::from_slice::<Value>(&panel).unwrap()).unwrap()
                )
            );
            let drawn_index = format!("fixture/{}", matrix::production_index_name(tier));
            assert_eq!(coverage["production_index_sha256"], lab.pin(&drawn_index));
            assert_eq!(
                coverage["clean_room_attestation_sha256"],
                json!(committed.clean_room_comparison_sha256)
            );
            assert_eq!(coverage["clean_room_disclosure"]["scope"], "disclosure");
            assert_eq!(coverage["clean_room_disclosure"]["passed"], true);
            assert_eq!(coverage["clean_room_disclosure"]["companies"], n);
            assert_eq!(
                coverage["coverage_matrix_sha256"],
                lab.pin(&format!("{tier}-matrix.json"))
            );
            assert_eq!(
                coverage["partial_waivers"],
                json!(coverage::V6_0_PARTIAL_WAIVERS)
            );
            assert!(
                coverage["witness_rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|row| row["positive"].is_u64() && row["adverse"].is_u64())
            );
            assert_eq!(
                coverage["clean_room_attestation_sha256"],
                lab.pin(&format!("{tier}-comparison.json"))
            );
            for public in [&coverage_bytes, &fs::read(&out).unwrap()] {
                assert!(!String::from_utf8_lossy(public).contains("synthetic-"));
            }
        }
    }

    #[test]
    fn public_verifier_accepts_a_historical_synthetic_signature_and_checks_external_pins() {
        // This fixture exercises signature and public-readback binding only. Its schema-v3
        // record is explicitly historical; V4 full-tier admission is covered by the separate
        // fail-closed test above.
        let lab = Lab::new();
        let published = Published::new(&lab);
        let mut record = read_precommit(&published.record, &published.pin).unwrap();
        record.schema = PRECOMMIT_SCHEMA.into();
        record.direct_obligations = None;
        record.release_calibration_sha256 = None;
        record.release_review_sha256 = None;
        let record_bytes = record.canonical_bytes().unwrap();
        let record_path = lab.put("historical-precommit.json", &record_bytes);
        let precommit_sha256 = protocol::digest(&record_bytes);
        let ledger = PrecommitLedger {
            schema: PRECOMMIT_LEDGER_SCHEMA.into(),
            entries: vec![LedgerEntry::Precommit(
                LedgerPrecommit::of(&record).unwrap(),
            )],
        };
        let ledger_path = lab.put("historical-ledger.json", &pretty(&ledger).unwrap());
        let receipt_path = lab.receipt(&precommit_sha256, round_time() - 7_000);
        let publication = lab.publication(&ledger_path, &receipt_path);
        let witness = Stamped {
            time: round_time() - 6_900,
            digest: precommit_sha256.clone(),
        };

        let randomness = verified_beacon(&lab.at("round-1000.json"), &record).unwrap();
        let (beacon_id, beacon_sha256) = beacon_identity(&record, &randomness);
        let pack: audit_pack::Pack = serde_json::from_slice(&lab.packs[0]).unwrap();
        let materialization_sha256 = attestation::sealed_pack_digest(&lab.packs[0]);
        let coverage = json!({
            "schema":SEAL_COVERAGE_SCHEMA_V1,"tier":"v6_lite","sealing":true,
            "precommit_sha256":precommit_sha256,"pack_sha256":materialization_sha256,
            "counts":counts(&pack).unwrap(),"voided_precommits":0,
            "audit_pack_sha256":record.tier("v6_lite").unwrap().audit_pack_sha256,
            "productions_sha256":record.tier("v6_lite").unwrap().productions_sha256,
            "audit_session_registry_head":record.audit_session_registry_head,
            "partial_waivers":coverage::V6_0_PARTIAL_WAIVERS,
            "clean_room_attestation_sha256":record.tier("v6_lite").unwrap().clean_room_comparison_sha256,
            "unmet":[]
        });
        let coverage_path = lab.put("historical-coverage.json", &pretty(&coverage).unwrap());
        let coverage_sha256 = protocol::digest(fs::read(&coverage_path).unwrap());
        let payload = SealPayload {
            tier: "v6_lite".into(),
            scoring_revision: record.scoring_revision.clone(),
            beacon_id,
            beacon_sha256: beacon_sha256.clone(),
            precommit_sha256: precommit_sha256.clone(),
            precommit_receipt_sha256: protocol::digest(fs::read(&receipt_path).unwrap()),
            plan_sha256: record.tier("v6_lite").unwrap().plan_sha256.clone(),
            pack_commitment_sha256: record.pack_commitment("v6_lite").unwrap(),
            materialization_sha256,
            episode_sha256: protocol::digest(b"historical synthetic episode digest"),
            oracle_sha256: protocol::digest(b"historical synthetic oracle digest"),
            spec_sha256: record.spec_sha256.clone(),
            schema_sha256: record.schema_sha256.clone(),
            public_kernel_revision: record.public_kernel_revision.clone(),
            generator_revision: record.generator_revision.clone(),
            replay_revision: record.replay_revision.clone(),
            reference_tool_revision: record.reference_tool_revision.clone(),
            coverage_sha256,
            counts: counts(&pack).unwrap(),
        };
        let payload_sha256 =
            attestation::payload_sha256(&attestation::canonical_seal(&payload).unwrap());
        let seal_path = lab.put(
            "historical-signed-seal.json",
            &serde_json::to_vec(&attestation::sign_seal(payload, &lab.at("operator-key")).unwrap())
                .unwrap(),
        );
        let public_key = attestation::operator_public_key(&lab.at("operator-key")).unwrap();
        let beacon_record = lab.at("round-1000.json");
        let pins = || PublicSeal {
            seal: &seal_path,
            public_key: &public_key,
            tier: "v6_lite",
            payload_sha256: &payload_sha256,
            precommit: &record_path,
            precommit_sha256: &precommit_sha256,
            beacon_record: &beacon_record,
            coverage: &coverage_path,
            publication: &publication,
        };
        let verified = verify_public(&lab.root, &pins(), Some(&witness)).unwrap();
        assert_eq!(verified["signature_valid"], true);
        assert_eq!(verified["pin_source"], "published_precommit");
        assert_eq!(
            verified["direct_obligations"]["status"],
            "historical_unassessed"
        );
        assert_eq!(verified["publication_eligible"], false);
        assert_eq!(verified["timestamp_unix_time"], round_time() - 6_900);

        let other_key = [9u8; 32];
        let other_round = lab.at("round-30m.json");
        let rehearsal = lab.precommitted(lab.precommit_args(true, None)).unwrap();
        let zero = "0".repeat(64);
        let edited_coverage = lab.put("edited-historical-coverage.json", &{
            let mut value = coverage.clone();
            value["voided_precommits"] = json!(1);
            pretty(&value).unwrap()
        });
        let edited_seal = lab.put("edited-historical-seal.json", &{
            let mut value: SignedSeal =
                serde_json::from_slice(&fs::read(&seal_path).unwrap()).unwrap();
            value.payload.episode_sha256 = zero.clone();
            serde_json::to_vec(&value).unwrap()
        });
        let unlisted_ledger = lab.put(
            "historical-empty-ledger.json",
            br#"{"schema":"identitybench.v6.precommit-ledger.v1","entries":[]}"#,
        );
        let swapped_receipt = lab.receipt(&precommit_sha256, round_time() - 6_000);
        let empty_publication = lab.publication(&unlisted_ledger, &receipt_path);
        let swapped_publication = lab.publication(&ledger_path, &swapped_receipt);
        let bad = [
            (
                "public key",
                PublicSeal {
                    public_key: &other_key,
                    ..pins()
                },
            ),
            (
                "tier",
                PublicSeal {
                    tier: "v6_deep",
                    ..pins()
                },
            ),
            (
                "payload pin",
                PublicSeal {
                    payload_sha256: &zero,
                    ..pins()
                },
            ),
            (
                "precommit pin",
                PublicSeal {
                    precommit_sha256: &zero,
                    ..pins()
                },
            ),
            (
                "rehearsal precommit",
                PublicSeal {
                    precommit: &rehearsal.0,
                    precommit_sha256: &rehearsal.1,
                    ..pins()
                },
            ),
            (
                "beacon round",
                PublicSeal {
                    beacon_record: &other_round,
                    ..pins()
                },
            ),
            (
                "coverage",
                PublicSeal {
                    coverage: &edited_coverage,
                    ..pins()
                },
            ),
            (
                "seal payload",
                PublicSeal {
                    seal: &edited_seal,
                    ..pins()
                },
            ),
            (
                "ledger",
                PublicSeal {
                    publication: &empty_publication,
                    ..pins()
                },
            ),
            (
                "receipt",
                PublicSeal {
                    publication: &swapped_publication,
                    ..pins()
                },
            ),
        ];
        for (name, input) in bad {
            assert!(
                verify_public(&lab.root, &input, Some(&witness)).is_err(),
                "{name}"
            );
        }
        let late = Stamped {
            time: round_time(),
            digest: precommit_sha256.clone(),
        };
        let error = verify_public(&lab.root, &pins(), Some(&late))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("not earlier than the beacon round"),
            "{error}"
        );
        assert!(verify_public(&lab.root, &pins(), None).is_err());
    }
    #[test]
    fn build_refuses_any_input_that_is_not_the_precommitted_materialization() {
        let lab = Lab::new();
        let published = Published::new(&lab);
        let record = read_precommit(&published.record, &published.pin).unwrap();
        let witness = published.witness();
        let attempt =
            |edit: &dyn Fn(&mut BuildArgs), witness: Option<&dyn TimeWitness>, exe: &Path| {
                let mut args = published.build_args(&lab, "v6_lite");
                edit(&mut args);
                let outputs = [args.out.clone(), args.coverage_out.clone()];
                let result = build(
                    &lab.root,
                    exe,
                    args,
                    witness,
                    receipts,
                    matrix::tests::replayed,
                );
                if !matches!(&result, Ok((_, 0))) {
                    assert!(outputs.iter().all(|path| !path.exists()));
                }
                result
            };
        let refused = |edit: &dyn Fn(&mut BuildArgs)| {
            attempt(edit, Some(&witness), &lab.exe)
                .unwrap_err()
                .to_string()
        };
        // A hand-written receipt over another pack names bytes build does not draw.
        let mut receipt: Value = serde_json::from_slice(
            &fs::read(published.materialized.join("build-receipt.json")).unwrap(),
        )
        .unwrap();
        let mut pack = lab.packs[0].clone();
        *pack.last_mut().unwrap() = b' ';
        let lite = receipt["files"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|file| file["path"] == "v6_lite.json")
            .unwrap();
        lite["sha256"] = json!(protocol::digest(&pack));
        let forged = lab.put(
            "forged-build-receipt.json",
            &serde_json::to_vec(&receipt).unwrap(),
        );
        assert!(refused(&|args| args.build_receipt = forged.clone()).contains("build receipt"));
        let mut receipt: Value = serde_json::from_slice(
            &fs::read(published.materialized.join("build-receipt.json")).unwrap(),
        )
        .unwrap();
        for (key, value) in [
            ("identical", json!(false)),
            ("runs", json!(1)),
            ("sealing", json!(false)),
            ("beacon_sha256", json!("0".repeat(64))),
            ("precommit_sha256", json!("0".repeat(64))),
            ("files", json!([])),
        ] {
            let original = std::mem::replace(&mut receipt[key], value);
            let edited = lab.put(
                "edited-build-receipt.json",
                &serde_json::to_vec(&receipt).unwrap(),
            );
            assert!(
                refused(&|args| args.build_receipt = edited.clone()).contains("build receipt"),
                "{key}"
            );
            receipt[key] = original;
        }
        // The draw itself: another generator, key or round is refused before it runs.
        let other = lab.generator("other-generator", "");
        let mut bytes = fs::read(&other).unwrap();
        bytes.extend(b"# another build\n");
        fs::write(&other, bytes).unwrap();
        assert!(refused(&|args| args.draw.generator = other.clone()).contains("generator binary"));
        let other_key = lab.put("other-key", &[8u8; 32]);
        fs::set_permissions(&other_key, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            refused(&|args| args.draw.key_file = other_key.clone()).contains("stream key differs")
        );
        assert!(
            refused(&|args| args.draw.beacon_record = lab.at("round-30m.json")).contains("round")
        );
        // Build seals the drawn pack of the named tier, whose audit these Lite receipts are not.
        assert!(refused(&|args| args.tier = "v6_deep".into()).contains("audit summary"));
        assert!(refused(&|args| args.plan = lab.at("v6_deep-plan.json")).contains("tier plan"));
        assert!(refused(&|args| args.rehearsal = true).contains("sealing record"));
        assert!(
            refused(&|args| args.audit_summary_sha256 = "0".repeat(64)).contains("digest mismatch")
        );
        let inside = lab.root.join("operator-key");
        fs::copy(lab.at("operator-key"), &inside).unwrap();
        fs::set_permissions(&inside, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            private_input(&lab.root, &inside, "operator key")
                .unwrap_err()
                .to_string()
                .contains("outside the repository")
        );
        // Publication evidence: receipt, ledger and the token's time.
        let late_push = lab.receipt(&published.pin, round_time());
        assert!(
            refused(&|args| args.publication.receipt = Some(late_push.clone()))
                .contains("pushed before its round")
        );
        let foreign = lab.receipt(&"0".repeat(64), round_time() - 7_000);
        assert!(
            refused(&|args| args.publication.receipt = Some(foreign.clone()))
                .contains("another precommit")
        );
        assert!(refused(&|args| args.publication.receipt = None).contains("receipt is required"));
        let unlisted = lab.put(
            "empty-ledger.json",
            br#"{"schema":"identitybench.v6.precommit-ledger.v1","entries":[]}"#,
        );
        assert!(
            refused(&|args| args.publication.ledger = Some(unlisted.clone()))
                .contains("not in the public ledger")
        );
        assert!(refused(&|args| args.publication.ledger = None).contains("ledger is required"));
        for time in [round_time(), round_time() + 1] {
            let late = Stamped {
                time,
                digest: published.pin.clone(),
            };
            let error = attempt(&|_| {}, Some(&late), &lab.exe)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("not earlier than the beacon round"),
                "{error}"
            );
        }
        let error = attempt(&|_| {}, None, &lab.exe).unwrap_err().to_string();
        assert!(error.contains("timestamp authority"), "{error}");
        let other_driver = lab.put("other-driver", b"another executable");
        let error = attempt(&|_| {}, Some(&witness), &other_driver)
            .unwrap_err()
            .to_string();
        assert!(error.contains("precommitted driver"), "{error}");
        lab.put("snapshot/SPEC-v6.md", b"edited after the precommit");
        assert!(refused(&|_| {}).contains("digest mismatch"));
        lab.put("snapshot/SPEC-v6.md", SPEC_PATH.as_bytes());

        // Any readable file is not a clean-room attestation: it must be a passed
        // comparison over this tier's precommitted corpus, registry head and driver.
        let lite_corpus = lab.pin("v6_lite-audit-pack.json");
        for (name, bytes) in [
            ("empty", b"".to_vec()),
            ("other-json", br#"{"auditor_vendor":"other"}"#.to_vec()),
            (
                "no-boolean-verdict",
                lab.comparison(&lite_corpus, &|value| value["passed"] = json!("false")),
            ),
            (
                "dev-corpus",
                lab.comparison(&lite_corpus, &|value| value["corpus"] = json!("v6_dev")),
            ),
            (
                "other-tier",
                lab.comparison(&lab.pin("v6_deep-audit-pack.json"), &|_| {}),
            ),
            (
                "other-head",
                lab.comparison(&lite_corpus, &|value| {
                    value["registry_head"] = json!(protocol::digest("another head"));
                }),
            ),
            (
                "other-driver",
                lab.comparison(&lite_corpus, &|value| {
                    value["driver_sha256"] = json!("0".repeat(64));
                }),
            ),
        ] {
            let path = lab.put(&format!("clean-room-{name}.json"), &bytes);
            let error = clean_room(
                &fs::read(path).unwrap(),
                "audit_pack",
                Some(&record.tier("v6_lite").unwrap().audit_pack_sha256),
                &record.audit_session_registry_head,
                &record.driver_sha256,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("clean-room attestation"), "{name}: {error}");
        }
        // Owner ruling 2026-12-06: a performed comparison that did not pass is accepted;
        // its verdict is disclosed, not gated.
        clean_room(
            &lab.comparison(&lite_corpus, &|value| value["passed"] = json!(false)),
            "audit_pack",
            Some(&record.tier("v6_lite").unwrap().audit_pack_sha256),
            &record.audit_session_registry_head,
            &record.driver_sha256,
        )
        .unwrap();

        // Earlier binding checks pass, then unsupported full-tier direct coverage keeps
        // this synthetic sealing attempt closed before it can write a seal.
        let mut args = published.build_args(&lab, "v6_lite");
        let (out, coverage_out) = (args.out.clone(), args.coverage_out.clone());
        args.clean_room_attestation = Some(lab.at("v6_lite-comparison.json"));
        let error = build(
            &lab.root,
            &lab.exe,
            args,
            Some(&witness),
            receipts,
            matrix::tests::replayed,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("new real seals require current independently targeted evidence"),
            "{error}"
        );
        assert!(!out.exists() && !coverage_out.exists());
    }

    #[test]
    fn the_coverage_matrix_is_the_v6_coverage_output_recomputed_from_its_receipts() {
        let lab = Lab::new();
        let precommit_args = lab.precommit_args(true, None);
        let (record, pin) = lab.precommitted(precommit_args).unwrap();
        let materialized = lab.materialized(&record, &pin);
        let attempt = |edit: &dyn Fn(&mut BuildArgs)| {
            lab.fresh("build");
            let mut args = lab.build_args("v6_lite", &record, &pin, &materialized);
            args.rehearsal = true;
            edit(&mut args);
            let outputs = [args.out.clone(), args.coverage_out.clone()];
            let result = build(
                &lab.root,
                &lab.exe,
                args,
                None,
                receipts,
                matrix::tests::replayed,
            );
            if !matches!(&result, Ok((_, 0))) {
                assert!(outputs.iter().all(|path| !path.exists()));
            }
            (result, outputs)
        };
        let unmet = |edit: &dyn Fn(&mut BuildArgs)| {
            let (result, outputs) = attempt(edit);
            let (report, code) = result.unwrap();
            assert_eq!(code, 0, "{report}");
            assert_eq!(report["artifact"], "rehearsal_seal");
            let seal: Value = serde_json::from_slice(&fs::read(&outputs[0]).unwrap()).unwrap();
            let coverage: Value = serde_json::from_slice(&fs::read(&outputs[1]).unwrap()).unwrap();
            assert_eq!(coverage["independent_targeting"]["complete"], false);
            let rows = seal["unmet"].as_array().unwrap();
            assert_eq!(report["unmet"], rows.len());
            assert!(rows.iter().any(|row| {
                row["witness"] == "proof_panel" && row["arm"] == "direct_disclosure"
            }));
            Value::Array(
                rows.iter()
                    .filter(|row| row["arm"] != "direct_disclosure")
                    .cloned()
                    .collect(),
            )
        };
        let original: Value =
            serde_json::from_slice(&fs::read(lab.at("v6_lite-matrix.json")).unwrap()).unwrap();
        // The fixture keeps all broad receipts; its generic panel does not satisfy the
        // independent-targeting gate for every active obligation.
        assert_eq!(original["passed"], false);
        assert_eq!(original["independent_targeting"]["complete"], false);
        assert_eq!(original["schema"], coverage::COVERAGE_MATRIX_SCHEMA);
        // Any edit to the written matrix, however plausible, is refused: the counts, the
        // waivers and every binding are recomputed, never read.
        for (name, edit) in [
            (
                "counts",
                (|matrix: &mut Value| matrix["witnesses"][0]["adverse"] = json!(999))
                    as fn(&mut Value),
            ),
            ("waivers", |matrix| {
                matrix["partial_waivers"] = json!(["false_candidate_match", "drift"]);
            }),
            ("extra waiver", |matrix| {
                matrix["partial_waivers"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("saml_trust"));
            }),
            ("pack", |matrix| {
                matrix["pack_sha256"] = json!("0".repeat(64))
            }),
            ("custody", |matrix| {
                matrix["productions"]["custody_sha256"] = json!("0".repeat(64));
            }),
        ] {
            let mut edited = original.clone();
            edit(&mut edited);
            let path = lab.put(
                &format!("edited-matrix-{name}.json"),
                &matrix::matrix_bytes(&edited).unwrap(),
            );
            let error = attempt(&|args| args.coverage_matrix = Some(path.clone()))
                .0
                .unwrap_err()
                .to_string();
            assert!(error.contains("`v6 coverage` computes"), "{name}: {error}");
        }
        let deep = lab.at("v6_deep-matrix.json");
        assert!(
            attempt(&|args| args.coverage_matrix = Some(deep.clone()))
                .0
                .is_err()
        );

        // A proof panel with no mutant for one arm: `v6 coverage` and the rehearsal agree
        // on the gap, and the unsigned output records it as unmet.
        let pack_pin = protocol::digest(&lab.packs[0]);
        let panel: Value =
            serde_json::from_slice(&fs::read(lab.at("v6_lite-panel.json")).unwrap()).unwrap();
        let cases: Vec<Value> = panel["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["target"] != "oauth_resource_audience")
            .cloned()
            .collect();
        let thin = lab.put("thin-panel.json", &lab.panel(&pack_pin, cases));
        let thin_receipts = CoverageReceipts {
            proof_panel_evidence: Some(thin.clone()),
            proof_panel_evidence_sha256: Some(lab.pin("thin-panel.json")),
            ..lab.coverage_receipts("v6_lite")
        };
        let thin_matrix = lab.matrix_for("v6_lite", &thin_receipts);
        assert_eq!(
            unmet(&|args| {
                args.receipts = thin_receipts.clone();
                args.coverage_matrix = Some(thin_matrix.clone());
            }),
            json!([{"spec_line":"L388","witness":"oauth_audience","arm":"adverse",
                "reason":"no company credits this arm"}])
        );
        // The thin panel's receipts do not reproduce the full matrix, nor the reverse.
        assert!(
            attempt(&|args| args.receipts = thin_receipts.clone())
                .0
                .is_err()
        );

        // Every arm credited, but one candidate obligation of the pack has no validated
        // flip: absent flips leave the gate open (L377), so the rehearsal records a gap.
        let full: Vec<Value> = panel["cases"].as_array().unwrap().clone();
        let open = lab.put(
            "open-panel.json",
            &lab.panel_missing(
                &pack_pin,
                full,
                &[json!(["synthetic-company", 3, "routine_request"])],
            ),
        );
        let open_receipts = CoverageReceipts {
            proof_panel_evidence: Some(open.clone()),
            proof_panel_evidence_sha256: Some(lab.pin("open-panel.json")),
            ..lab.coverage_receipts("v6_lite")
        };
        let open_matrix = lab.matrix_for("v6_lite", &open_receipts);
        let written: Value = serde_json::from_slice(&fs::read(&open_matrix).unwrap()).unwrap();
        assert_eq!(written["passed"], false);
        assert!(
            written["witnesses"] == original["witnesses"],
            "every arm is still credited"
        );
        let expected = panel["cases"]
            .as_array()
            .map(|cases| matrix::tests::obligation_count(cases) + 1)
            .unwrap();
        assert_eq!(
            unmet(&|args| {
                args.receipts = open_receipts.clone();
                args.coverage_matrix = Some(open_matrix.clone());
            }),
            json!([{"spec_line":"L377","witness":"proof_panel","arm":"obligations",
                "reason":format!("1 of {expected} candidate obligations have no validated flip")}])
        );

        // Productions unchecked, or a manifest no custody binds, are unmet rows too.
        let unchecked = CoverageReceipts {
            productions: None,
            productions_sha256: None,
            custody: None,
            custody_sha256: None,
            ..lab.coverage_receipts("v6_lite")
        };
        let unchecked_matrix = lab.matrix_for("v6_lite", &unchecked);
        assert_eq!(
            unmet(&|args| {
                args.receipts = unchecked.clone();
                args.coverage_matrix = Some(unchecked_matrix.clone());
            }),
            json!([{"spec_line":"L381","witness":"productions","arm":"row",
                "reason":"reached productions were not checked against a committed production manifest"}])
        );
        let unbound = CoverageReceipts {
            custody: None,
            custody_sha256: None,
            ..lab.coverage_receipts("v6_lite")
        };
        let unbound_matrix = lab.matrix_for("v6_lite", &unbound);
        assert_eq!(
            unmet(&|args| {
                args.receipts = unbound.clone();
                args.coverage_matrix = Some(unbound_matrix.clone());
            })[0]["reason"],
            "the production manifest is not bound to a schema-v2 custody record"
        );
        // Custody that binds another registry head than the precommit is refused outright.
        let moved = lab.put(
            "moved-custody.json",
            &lab.custody(&|value| {
                value["audit_session_registry_head"] = json!(protocol::digest("another head"));
            }),
        );
        let moved_receipts = CoverageReceipts {
            custody: Some(moved),
            custody_sha256: Some(lab.pin("moved-custody.json")),
            ..lab.coverage_receipts("v6_lite")
        };
        let moved_matrix = lab.matrix_for("v6_lite", &moved_receipts);
        let error = attempt(&|args| {
            args.receipts = moved_receipts.clone();
            args.coverage_matrix = Some(moved_matrix.clone());
        })
        .0
        .unwrap_err()
        .to_string();
        assert!(error.contains("session registry"), "{error}");
        // The clean-room audit attestation is a coverage obligation too.
        assert_eq!(
            unmet(&|args| args.clean_room_attestation = None),
            json!([{"spec_line":"L381","witness":"clean_room_audit","arm":"row",
            "reason":"no clean-room audit attestation was supplied"}])
        );

        // The production index is the one this draw produced. When the generator's index
        // reaches a production outside the audited manifest, the matrix written from the
        // earlier index no longer matches, and the recomputed one has the gap.
        let index = format!("fixture/{}", matrix::production_index_name("v6_lite"));
        let drawn = fs::read(lab.at(&index)).unwrap();
        let mut reaching: Value = serde_json::from_slice(&drawn).unwrap();
        reaching["companies"][0] = json!(["fault/a", "fault/unseen"]);
        lab.put(&index, &serde_json::to_vec(&reaching).unwrap());
        // This is a rehearsal-only mutation fixture: keep its build receipt consistent
        // with the changed generator sidecar so the matrix boundary is the first failure.
        let mut build_receipt: Value =
            serde_json::from_slice(&fs::read(materialized.join("build-receipt.json")).unwrap())
                .unwrap();
        let sidecar = serde_json::to_vec(&reaching).unwrap();
        let output_name = matrix::production_index_name("v6_lite");
        let row = build_receipt["files"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["path"] == output_name)
            .unwrap();
        row["sha256"] = json!(protocol::digest(&sidecar));
        row["bytes"] = json!(sidecar.len());
        fs::write(
            materialized.join("build-receipt.json"),
            pretty(&build_receipt).unwrap(),
        )
        .unwrap();
        let error = attempt(&|_| {}).0.unwrap_err().to_string();
        assert!(error.contains("`v6 coverage` computes"), "{error}");
        let reaching_matrix = lab.matrix_for("v6_lite", &lab.coverage_receipts("v6_lite"));
        assert_eq!(
            unmet(&|args| args.coverage_matrix = Some(reaching_matrix.clone())),
            json!([{"spec_line":"L381","witness":"productions","arm":"row",
                "reason":"1 reached productions are outside the audited set"}])
        );
        lab.put(&index, &drawn);
    }

    /// A rehearsal precommit needs no clean-room comparison and no session registry: it pins
    /// the constant that says none was performed, every output says so, and nothing built on
    /// it can be signed. A sealing precommit needs all three comparisons.
    #[test]
    fn a_rehearsal_without_clean_room_comparisons_is_labelled_and_never_seals() {
        let lab = Lab::new();
        let bare = |rehearsal: bool| {
            let mut args = lab.precommit_args(rehearsal, None);
            args.lite_clean_room_comparison = None;
            args.deep_clean_room_comparison = None;
            args.dev_clean_room_comparison = None;
            args.audit_session_registry = None;
            args
        };
        let mut sealing = bare(false);
        sealing.ledger = Some(lab.at("bare-ledger.json"));
        let error = precommit_for_test(&lab.root, &lab.exe, sealing, round_time() - 3 * 3600)
            .unwrap_err()
            .to_string();
        assert!(error.contains("clean-room comparisons"), "{error}");
        // A comparison without its registry is refused even in a rehearsal.
        let mut half = bare(true);
        half.lite_clean_room_comparison = Some(lab.at("v6_lite-comparison.json"));
        let error = precommit_for_test(&lab.root, &lab.exe, half, round_time() - 3 * 3600)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--audit-session-registry"), "{error}");

        let args = bare(true);
        let out = args.out.clone();
        let (report, code) =
            precommit_for_test(&lab.root, &lab.exe, args, round_time() - 3 * 3600).unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            report["clean_room"],
            json!({"v6_lite":"not_performed","v6_deep":"not_performed","v6_dev":"not_performed"})
        );
        assert_eq!(report["production_index"], "generator_attested");
        assert_eq!(
            report["audit_corpus_productions"]["v6_lite"]["is_audit_corpus"],
            true
        );
        assert_eq!(
            (&report["sealing"], &report["rehearsal"]),
            (&json!(false), &json!(true))
        );
        let pin = protocol::digest(fs::read(&out).unwrap());
        let record = read_precommit(&out, &pin).unwrap();
        for tier in ["v6_lite", "v6_deep"] {
            assert_eq!(
                record
                    .tier(tier)
                    .unwrap()
                    .clean_room_comparison_sha256
                    .as_deref(),
                Some(REHEARSAL_NO_CLEAN_ROOM)
            );
        }
        assert_eq!(
            record.dev_clean_room_comparison_sha256.as_deref(),
            Some(REHEARSAL_NO_CLEAN_ROOM)
        );
        // Rewritten as a sealing record, it does not even parse.
        let forged = String::from_utf8(fs::read(&out).unwrap())
            .unwrap()
            .replace("\"sealing\":false", "\"sealing\":true");
        assert!(PrecommitRecord::parse(forged.as_bytes()).is_err());

        let materialized = lab.materialized(&out, &pin);
        let build_with = |edit: &dyn Fn(&mut BuildArgs)| {
            lab.fresh("build");
            let mut args = lab.build_args("v6_lite", &out, &pin, &materialized);
            args.rehearsal = true;
            args.clean_room_attestation = None;
            edit(&mut args);
            let outputs = (args.out.clone(), args.coverage_out.clone());
            (
                build(
                    &lab.root,
                    &lab.exe,
                    args,
                    None,
                    receipts,
                    matrix::tests::replayed,
                ),
                outputs,
            )
        };
        // No attestation can stand in for a comparison the record says was not performed.
        let (refused, (seal_out, coverage_out)) = build_with(&|args| {
            args.clean_room_attestation = Some(lab.at("v6_lite-comparison.json"))
        });
        let error = refused.unwrap_err().to_string();
        assert!(
            error.contains("no clean-room comparison was performed"),
            "{error}"
        );
        assert!(!seal_out.exists() && !coverage_out.exists());
        let (built, (seal_out, coverage_out)) = build_with(&|_| {});
        let (report, code) = built.unwrap();
        assert_eq!(code, 0);
        assert_eq!(report["artifact"], "rehearsal_seal");
        assert_eq!(report["clean_room"], "not_performed");
        assert_eq!(report["production_index"], "generator_attested");
        assert_eq!(
            (&report["signed"], &report["sealed"]),
            (&json!(false), &json!(false))
        );
        let seal: Value = serde_json::from_slice(&fs::read(&seal_out).unwrap()).unwrap();
        assert_eq!(seal["clean_room"], "not_performed");
        let unmet = seal["unmet"].as_array().unwrap();
        assert!(unmet.iter().any(|row| {
            row["witness"] == "clean_room_audit"
                && row["reason"] == "rehearsal: no clean-room comparison was performed"
        }));
        assert!(
            unmet.iter().any(|row| {
                row["witness"] == "proof_panel" && row["arm"] == "direct_disclosure"
            })
        );
        let coverage: Value = serde_json::from_slice(&fs::read(&coverage_out).unwrap()).unwrap();
        assert_eq!(coverage["clean_room"], "not_performed");
        assert_eq!(coverage["rehearsal"], true);
        assert_eq!(coverage["production_index"], "generator_attested");
        assert_eq!(coverage["clean_room_attestation_sha256"], Value::Null);
    }

    /// The precommit checks each audit corpus against the generator-attested production
    /// index beside it, as schema-v3 custody pins it, and refuses any gap.
    #[test]
    fn the_precommit_refuses_an_audit_corpus_that_misses_its_productions() {
        let lab = Lab::new();
        let attempt = |args: PrecommitArgs| {
            precommit_for_test(&lab.root, &lab.exe, args, round_time() - 3 * 3600)
                .unwrap_err()
                .to_string()
        };
        // An index that differs from the custody pin is refused.
        let index = lab.at(&matrix::production_index_name("v6_lite"));
        let drawn = fs::read(&index).unwrap();
        let mut value: Value = serde_json::from_slice(&drawn).unwrap();
        value["companies"][0] = json!(["fault/a"]);
        fs::write(&index, serde_json::to_vec(&value).unwrap()).unwrap();
        let error = attempt(lab.precommit_args(true, None));
        assert!(error.contains("not the one custody pins"), "{error}");
        // Re-pinned in custody, an audited production the corpus never reaches still blocks.
        for ids in value["companies"].as_array_mut().unwrap() {
            *ids = json!(["fault/a"]);
        }
        fs::write(&index, serde_json::to_vec(&value).unwrap()).unwrap();
        let pin = lab.pin(&matrix::production_index_name("v6_lite"));
        let custody = lab.custody(&|record| {
            record["lite"]["audit_production_index_sha256"] = json!(pin);
        });
        lab.put("custody.json", &custody);
        let error = attempt(lab.precommit_args(true, None));
        assert!(
            error.contains("does not reach exactly its committed productions")
                && error.contains("does not reach 1 productions"),
            "{error}"
        );
        // A schema-v2 record pins no index, so a precommit refuses it.
        fs::write(&index, &drawn).unwrap();
        let v2 = lab.custody(&|record| {
            record["schema"] = json!("identitybench.v6.pre-beacon-custody.v2");
            for tier in ["lite", "deep"] {
                record[tier]
                    .as_object_mut()
                    .unwrap()
                    .remove("audit_production_index_sha256");
            }
        });
        lab.put("custody.json", &v2);
        let error = format!(
            "{:#}",
            precommit_for_test(
                &lab.root,
                &lab.exe,
                lab.precommit_args(true, None),
                round_time() - 3 * 3600
            )
            .unwrap_err()
        );
        assert!(error.contains("schema-v3"), "{error}");
    }

    #[test]
    fn precommit_uses_shared_admission_for_catalog_production_claims() {
        let lab = Lab::new();
        let pack_bytes = v2_supplement_pack(&lab.packs[0]);
        let pack: audit_pack::Pack = serde_json::from_slice(&pack_bytes).unwrap();
        let pack_sha256 = protocol::digest(&pack_bytes);
        assert!(audit_pack::structural(&pack));
        lab.put("v6_lite-audit-pack.json", &pack_bytes);

        // The descriptor's valid production ID is absent from the supplement's index row.
        // Keep the union reached set equal to the manifest, so only the shared suffix/index
        // admission check can reject this catalog.
        let index_path = matrix::production_index_name("v6_lite");
        let mut index: Value =
            serde_json::from_slice(&fs::read(lab.at(&index_path)).unwrap()).unwrap();
        index["pack_sha256"] = json!(pack_sha256);
        index["companies"]
            .as_array_mut()
            .unwrap()
            .push(json!(["fault/a", "handbook/b"]));
        lab.put(&index_path, &serde_json::to_vec(&index).unwrap());

        let mut manifest: Value =
            serde_json::from_slice(&fs::read(lab.at("v6_lite-productions.json")).unwrap()).unwrap();
        manifest["audit_pack_sha256"] = json!(pack_sha256);
        lab.put(
            "v6_lite-productions.json",
            &serde_json::to_vec(&manifest).unwrap(),
        );

        let mut summary_value: Value = serde_json::from_slice(&summary(
            "v6_lite",
            pack.audit_company_count(),
            &pack_sha256,
            &lab.manifest_pin,
            &lab.driver(),
            &[],
        ))
        .unwrap();
        summary_value["core_company_count"] = json!(24);
        summary_value["supplemental_company_count"] = json!(1);
        lab.put(
            "v6_lite-audit-summary.json",
            &serde_json::to_vec(&summary_value).unwrap(),
        );

        let custody_path = lab.put("custody.json", &lab.custody(&|_| {}));
        let mut args = lab.precommit_args(true, None);
        args.custody = Some(custody_path);
        args.custody_sha256 = Some(lab.pin("custody.json"));
        args.lite_clean_room_comparison = None;
        args.deep_clean_room_comparison = None;
        args.dev_clean_room_comparison = None;
        args.audit_session_registry = None;
        let out = args.out.clone();
        let error = precommit_for_test(&lab.root, &lab.exe, args, round_time() - 3 * 3600)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("supplement") || error.contains("required production"),
            "shared catalog admission did not reject the mismatch: {error}"
        );
        assert!(!out.exists());
    }

    #[test]
    fn precommit_accepts_a_valid_v2_union_and_compares_every_registered_member() {
        let lab = Lab::new();
        let lite_bytes = v2_supplement_pack(&lab.packs[0]);
        let lite: audit_pack::Pack = serde_json::from_slice(&lite_bytes).unwrap();
        let lite_sha256 = protocol::digest(&lite_bytes);
        assert!(audit_pack::structural(&lite));
        lab.put("v6_lite-audit-pack.json", &lite_bytes);

        let index_path = matrix::production_index_name("v6_lite");
        let mut index: Value =
            serde_json::from_slice(&fs::read(lab.at(&index_path)).unwrap()).unwrap();
        index["pack_sha256"] = json!(lite_sha256);
        index["companies"].as_array_mut().unwrap().push(json!([
            "application/one",
            "fault/a",
            "handbook/b"
        ]));
        lab.put(&index_path, &serde_json::to_vec(&index).unwrap());

        let mut manifest: Value =
            serde_json::from_slice(&fs::read(lab.at("v6_lite-productions.json")).unwrap()).unwrap();
        manifest["audit_pack_sha256"] = json!(lite_sha256);
        manifest["productions"] = json!(["application/one", "fault/a", "handbook/b"]);
        lab.put(
            "v6_lite-productions.json",
            &serde_json::to_vec(&manifest).unwrap(),
        );
        lab.put(
            "v6_lite-audit-summary.json",
            &summary(
                "v6_lite",
                lite.audit_company_count(),
                &lite_sha256,
                &lab.manifest_pin,
                &lab.driver(),
                &[],
            ),
        );

        let deep_bytes = fs::read(lab.at("v6_deep-audit-pack.json")).unwrap();
        let deep_sha256 = protocol::digest(&deep_bytes);
        let registry_bytes = audit_registry(&[lite_bytes.clone(), deep_bytes]);
        let registry_path = lab.put("audit-registry.jsonl", &registry_bytes);
        let lite_comparison = lab.put(
            "v6_lite-v2-comparison.json",
            &lab.comparison(&lite_sha256, &|_| {}),
        );
        let deep_comparison = lab.put(
            "v6_deep-v2-comparison.json",
            &lab.comparison(&deep_sha256, &|_| {}),
        );
        let dev_comparison = lab.put("v6_dev-v2-comparison.json", &lab.dev_comparison(&|_| {}));
        let custody_path = lab.put("custody.json", &lab.custody(&|_| {}));

        let mut args = lab.precommit_args(true, None);
        args.custody = Some(custody_path);
        args.custody_sha256 = Some(lab.pin("custody.json"));
        args.audit_session_registry = Some(registry_path);
        args.lite_clean_room_comparison = Some(lite_comparison);
        args.deep_clean_room_comparison = Some(deep_comparison);
        args.dev_clean_room_comparison = Some(dev_comparison);
        let out = args.out.clone();
        let (report, code) = precommit_for_test(&lab.root, &lab.exe, args, round_time() - 3 * 3600)
            .expect("valid full-union rehearsal precommit");
        assert_eq!(code, 0);
        assert!(out.exists());
        assert_eq!(report["clean_room"]["v6_dev"], "performed");
        assert_eq!(report["audit_corpus_productions"]["v6_lite"]["reached"], 3);
        assert_eq!(
            report["audit_corpus_productions"]["v6_lite"]["supplement_required_production_claims"],
            1
        );
        assert_eq!(
            report["audit_corpus_productions"]["v6_lite"]["supplement_production_claims_passed"],
            true
        );
        let record = read_precommit(&out, &protocol::digest(fs::read(&out).unwrap())).unwrap();
        assert_eq!(record.tiers.v6_lite.audit_pack_sha256, lite_sha256);
        assert_eq!(
            record.dev_clean_room_comparison_sha256.as_deref(),
            Some(protocol::digest(fs::read(lab.at("v6_dev-v2-comparison.json")).unwrap()).as_str())
        );
    }

    /// Without the mutants that break only the adverse half of `source_delta`, the broad
    /// matrix still identifies `authoritative_import` as uncredited. The separate direct
    /// gate also remains closed for this generic full-tier fixture.
    #[test]
    fn broad_matrix_keeps_an_uncredited_arm_visible() {
        let lab = Lab::new();
        let panel: Value =
            serde_json::from_slice(&fs::read(lab.at("v6_lite-panel.json")).unwrap()).unwrap();
        let cases: Vec<Value> = panel["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| {
                case["target"] != "base.source_delta"
                    || case["target_observed"]["prior_resource_retained"] != true
            })
            .cloned()
            .collect();
        lab.put(
            "no-retained-panel.json",
            &lab.panel(&protocol::digest(&lab.packs[0]), cases),
        );
        let receipts_without = CoverageReceipts {
            proof_panel_evidence: Some(lab.at("no-retained-panel.json")),
            proof_panel_evidence_sha256: Some(lab.pin("no-retained-panel.json")),
            ..lab.coverage_receipts("v6_lite")
        };
        let matrix_path = lab.matrix_for("v6_lite", &receipts_without);
        let matrix: Value = serde_json::from_slice(&fs::read(matrix_path).unwrap()).unwrap();
        assert_eq!(matrix["passed"], false);
        assert_eq!(matrix["independent_targeting"]["complete"], false);
        assert!(matrix["gaps"].as_array().unwrap().contains(&json!({
            "witness":"authoritative_import","arm":"adverse",
            "reason":"no company credits this arm"
        })));
    }

    /// The clean-room comparison exists before the precommit, so the record pins its bytes
    /// after checking it, and a seal accepts no other file, however plausible its fields.
    #[test]
    fn the_precommit_pins_a_checked_clean_room_comparison() {
        let lab = Lab::new();
        let lite_corpus = lab.pin("v6_lite-audit-pack.json");
        let (record, pin) = lab.precommitted(lab.precommit_args(true, None)).unwrap();
        let parsed = read_precommit(&record, &pin).unwrap();
        for tier in ["v6_lite", "v6_deep"] {
            assert_eq!(
                parsed.tier(tier).unwrap().clean_room_comparison_sha256,
                Some(lab.pin(&format!("{tier}-comparison.json")))
            );
        }
        // A comparison without a boolean verdict, or one over the other tier's corpus, is
        // never pinned.
        for (name, bytes) in [
            (
                "no-boolean-verdict",
                lab.comparison(&lite_corpus, &|value| value["passed"] = Value::Null),
            ),
            (
                "other-tier",
                lab.comparison(&lab.pin("v6_deep-audit-pack.json"), &|_| {}),
            ),
        ] {
            let path = lab.put(&format!("precommit-comparison-{name}.json"), &bytes);
            let mut args = lab.precommit_args(true, None);
            args.lite_clean_room_comparison = Some(path);
            let out = args.out.clone();
            let error = lab.precommitted(args).unwrap_err().to_string();
            assert!(error.contains("clean-room attestation"), "{name}: {error}");
            assert!(!out.exists());
        }
        // A passing comparison that leaves out a registered session or company of the
        // corpus, or miscounts the registry, is not a clean-room audit of it.
        let shrink = |field: &'static str| {
            move |value: &mut Value| {
                value[field] = json!(value[field].as_u64().unwrap().saturating_sub(1));
            }
        };
        type Edit = Box<dyn Fn(&mut Value)>;
        let partial: [(&str, Edit); 6] = [
            ("fewer-sessions", Box::new(shrink("sessions"))),
            ("fewer-companies", Box::new(shrink("companies"))),
            ("fewer-entries", Box::new(shrink("registry_entries"))),
            (
                "other-corpora",
                Box::new(shrink("sessions_of_other_corpora")),
            ),
            (
                "unmatched-beyond-roster",
                Box::new(|value| {
                    value["companies_without_an_outright_boundary_match"] =
                        json!(value["companies"].as_u64().unwrap() + 1);
                }),
            ),
            (
                "scripted-uncounted",
                Box::new(|value| value["scripted_sessions"] = json!("scripted")),
            ),
        ];
        for (name, edit) in partial {
            let path = lab.put(
                &format!("precommit-comparison-{name}.json"),
                &lab.comparison(&lite_corpus, &*edit),
            );
            let mut args = lab.precommit_args(true, None);
            args.lite_clean_room_comparison = Some(path);
            let out = args.out.clone();
            let error = lab.precommitted(args).unwrap_err().to_string();
            assert!(
                error.contains("does not cover every session"),
                "{name}: {error}"
            );
            assert!(!out.exists());
        }
        // Every session must be locked, reproduced and, through the process boundary,
        // verified from its process receipts.
        let unlocked: [(&str, Edit); 5] = [
            (
                "unlocked",
                Box::new(|value| value["sessions_without_lock"] = json!(1)),
            ),
            (
                "malformed",
                Box::new(|value| value["sessions_malformed"] = json!(1)),
            ),
            ("fewer-locked", Box::new(shrink("sessions_locked"))),
            (
                "unreproduced",
                Box::new(shrink("locks_reproduced_from_session_journals")),
            ),
            (
                "unverified-boundary",
                Box::new(shrink("boundary_sessions_verified_from_process_receipts")),
            ),
        ];
        for (name, edit) in unlocked {
            let path = lab.put(
                &format!("precommit-comparison-{name}.json"),
                &lab.comparison(&lite_corpus, &*edit),
            );
            let mut args = lab.precommit_args(true, None);
            args.lite_clean_room_comparison = Some(path);
            let out = args.out.clone();
            let error = lab.precommitted(args).unwrap_err().to_string();
            assert!(
                error.contains("lock counts differ from the registry"),
                "{name}: {error}"
            );
            assert!(!out.exists());
        }
        // The registry must be the one custody binds.
        let mut args = lab.precommit_args(true, None);
        let mut registry = fs::read(lab.at("audit-registry.jsonl")).unwrap();
        let cut = registry[..registry.len() - 1]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .unwrap();
        registry.truncate(cut + 1);
        args.audit_session_registry = Some(lab.put("shorter-registry.jsonl", &registry));
        let error = lab.precommitted(args).unwrap_err().to_string();
        assert!(error.contains("registry head differs"), "{error}");
        // The finding's case: a passing comparison written by hand from the record's
        // public fields is refused because its bytes are not the pinned ones.
        let published = Published::new(&lab);
        let record = read_precommit(&published.record, &published.pin).unwrap();
        // Same fields as the real one, written out by hand (here, pretty-printed).
        let forged = lab.put(
            "hand-written-comparison.json",
            &serde_json::to_vec_pretty(&json!({"kind":"audit_comparison","corpus":"audit_pack",
                "passed":true,"ranked":false,"pack_sha256":lite_corpus,
                "registry_head":lab.registry().head(),"driver_sha256":lab.driver()}))
            .unwrap(),
        );
        let bytes = fs::read(&forged).unwrap();
        clean_room(
            &bytes,
            "audit_pack",
            Some(&lite_corpus),
            &record.audit_session_registry_head,
            &record.driver_sha256,
        )
        .unwrap();
        assert!(
            custody::pinned(
                &forged,
                record
                    .tier("v6_lite")
                    .unwrap()
                    .clean_room_comparison_sha256
                    .as_deref()
                    .unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn sealing_precommit_without_dev_comparison_is_refused() {
        let lab = Lab::new();
        let ledger = lab.at("missing-dev-ledger.jsonl");
        let mut args = lab.precommit_args(false, Some(&ledger));
        args.dev_clean_room_comparison = None;
        let error = precommit_for_test(&lab.root, &lab.exe, args, round_time() - 3 * 3600)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Dev clean-room comparison"), "{error}");
    }

    #[test]
    fn production_precommit_rejects_missing_or_partial_direct_inputs_before_writing() {
        let lab = Lab::new();
        let cases: [fn(&mut PrecommitArgs); 3] = [
            |args| {
                args.dev_direct_evidence = None;
                args.dev_direct_evidence_sha256 = None;
                args.lite_proof_panel_evidence = None;
                args.lite_proof_panel_evidence_sha256 = None;
                args.deep_proof_panel_evidence = None;
                args.deep_proof_panel_evidence_sha256 = None;
            },
            |args| args.dev_direct_evidence_sha256 = None,
            |args| args.deep_proof_panel_evidence = None,
        ];
        for (index, edit) in cases.into_iter().enumerate() {
            let ledger = lab.at(&format!("missing-direct-{index}-ledger.jsonl"));
            let mut args = lab.precommit_args(false, Some(&ledger));
            edit(&mut args);
            let out = args.out.clone();
            let error = precommit_with_direct(
                &lab.root,
                &lab.exe,
                args,
                round_time() - 3 * 3600,
                verify_direct_obligations,
                super::super::calibration_panel::verify_release_calibration,
                None,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("direct-obligation evidence"), "{error}");
            assert!(!out.exists());
            assert!(!ledger.exists());
        }
    }

    #[test]
    fn sealing_precommit_pins_the_final_public_dev_comparison() {
        let lab = Lab::new();
        let ledger = lab.at("dev-pinned-ledger.jsonl");
        let args = lab.precommit_args(false, Some(&ledger));
        let (path, pin) = lab.precommitted(args).unwrap();
        let record = read_precommit(&path, &pin).unwrap();
        assert_eq!(record.schema, PRECOMMIT_SCHEMA_V5);
        assert!(record.sealing);
        assert_eq!(
            record.dev_clean_room_comparison_sha256.as_deref(),
            Some(lab.pin("v6_dev-comparison.json").as_str())
        );

        // The same pinned Dev comparison rejects verdict-less, non-Dev, stale-head,
        // stale-driver, incomplete-session, unlocked, malformed and unverified-boundary
        // reports even when their remaining fields look plausible.
        let stale = json!(protocol::digest("stale"));
        for (name, field, replacement) in [
            ("no-boolean-verdict", "passed", json!("false")),
            ("other-corpus", "corpus", json!("audit_pack")),
            ("stale-head", "registry_head", stale.clone()),
            ("stale-driver", "driver_sha256", stale),
            ("partial-sessions", "sessions", json!(11)),
            ("unlocked", "sessions_without_lock", json!(1)),
            ("malformed", "sessions_malformed", json!(1)),
            (
                "unverified",
                "boundary_sessions_verified_from_process_receipts",
                json!(11),
            ),
            (
                "unmatched-beyond-roster",
                "companies_without_an_outright_boundary_match",
                json!(13),
            ),
        ] {
            let comparison = lab.put(
                &format!("dev-comparison-{name}.json"),
                &lab.dev_comparison(&|value| value[field] = replacement.clone()),
            );
            let mut args =
                lab.precommit_args(false, Some(&lab.at(&format!("{name}-ledger.jsonl"))));
            args.dev_clean_room_comparison = Some(comparison);
            let out = args.out.clone();
            let error = precommit_for_test(&lab.root, &lab.exe, args, round_time() - 3 * 3600)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("clean-room attestation")
                    || error.contains("does not cover every session")
                    || error.contains("lock counts differ from the registry"),
                "{name}: {error}"
            );
            assert!(!out.exists());
        }

        // Historical schema-v2 sealing bytes remain parseable, but mode refuses them for
        // any new materialization or build.
        let mut historical = record.clone();
        historical.schema = ib_v6::gates::operator::PRECOMMIT_SCHEMA_V2.into();
        historical.dev_clean_room_comparison_sha256 = None;
        historical.direct_obligations = None;
        historical.release_calibration_sha256 = None;
        historical.release_review_sha256 = None;
        let parsed = PrecommitRecord::parse(&historical.canonical_bytes().unwrap()).unwrap();
        let error = mode(&parsed, false).unwrap_err().to_string();
        assert!(error.contains("historical"), "{error}");
    }

    #[test]
    fn strict_clean_room_requires_truthful_pass_and_coverage() {
        let good = json!({"passed":true,"companies":2,
            "companies_without_an_outright_boundary_match":0,"findings_blocking":0,
            "sessions_matching_outright":2,"boundary_sessions_verified_from_process_receipts":2});
        require_passing_clean_room(&serde_json::to_vec(&good).unwrap()).unwrap();
        for (field, value) in [
            ("passed", json!(false)),
            ("companies_without_an_outright_boundary_match", json!(1)),
            ("findings_blocking", json!(1)),
            ("sessions_matching_outright", json!(1)),
            ("boundary_sessions_verified_from_process_receipts", json!(1)),
            ("findings_blocking", Value::Null),
        ] {
            let mut invalid = good.clone();
            invalid[field] = value;
            assert!(
                require_passing_clean_room(&serde_json::to_vec(&invalid).unwrap()).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn prospective_endpoint_comparison_checks_each_class_and_custody() {
        let good = json!({
            "passed": true, "findings_blocking": 0, "companies": 2, "sessions": 3,
            "sessions_verified_endpoint": 3, "locks_reproduced_from_session_journals": 3,
            "companies_without_verified_endpoint_match": 0, "companies_without_an_outright_boundary_match": 0,
            "sessions_matching_endpoint": 2,"sessions_matching_live": 2, "sessions_matching_outright": 2,
            "boundary_sessions_verified_from_process_receipts": 0, "scripted_sessions": {"count":0},
            "custody_registry_head_bound": true,
        });
        require_endpoint_comparison(&good, 2, 3, 3, true).unwrap();
        for (key, value) in [
            ("passed", json!(false)),
            ("findings_blocking", json!(1)),
            ("sessions_verified_endpoint", json!(2)),
            ("companies_without_verified_endpoint_match", json!(1)),
            ("companies_without_an_outright_boundary_match", json!(1)),
            ("sessions_matching_endpoint", json!(3)),
            ("sessions_matching_outright", json!(4)),
            ("sessions_matching_live", json!(0)),
            ("boundary_sessions_verified_from_process_receipts", json!(1)),
            ("scripted_sessions", json!({"count":1})),
            ("custody_registry_head_bound", Value::Null),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(
                require_endpoint_comparison(&bad, 2, 3, 3, true).is_err(),
                "{key}"
            );
        }
        assert!(require_endpoint_comparison(&good, 1, 3, 3, true).is_err());
        assert!(require_endpoint_comparison(&good, 2, 4, 3, true).is_err());
        assert!(require_endpoint_comparison(&good, 2, 3, 2, true).is_err());
        assert!(require_endpoint_comparison(&good, 2, 3, 3, false).is_err());
        let mut dev = good;
        dev["custody_registry_head_bound"] = Value::Null;
        require_endpoint_comparison(&dev, 2, 3, 3, false).unwrap();
    }

    #[test]
    fn public_synthetic_replay_admission_is_exact_and_private_closed() {
        use ib_v6::audit::*;
        let mut session = RegisteredSession {
            session: "fixture".into(),
            corpus: DEV_CORPUS.into(),
            company: "fixture".into(),
            company_sha256: "0".repeat(64),
            auditor: AuditorTuple {
                vendor: "zhipu".into(),
                cli: "synthetic_chat_completions".into(),
                model: protocol::SYNTHETIC_GLM_FLASH_MODEL.into(),
                effort: "high".into(),
            },
            designer_vendors: vec!["anthropic".into(), "openai".into()],
            transport: SYNTHETIC_ENDPOINT_TRANSPORT.into(),
            conditional_pins: None,
            admission_sha256: Some("1".repeat(64)),
            cursor_adapter_sha256: None,
            copilot_adapter_sha256: None,
            cursor_reissue_policy: None,
            lock_sha256: None,
            binding: None,
        };
        assert!(prospective_audit_transport_admitted(&session, true));
        assert!(!prospective_audit_transport_admitted(&session, false));
        for field in [
            "corpus",
            "admission",
            "cli",
            "effort",
            "model",
            "vendor",
            "transport",
        ] {
            let mut bad = session.clone();
            match field {
                "corpus" => bad.corpus = "private-pack-digest".into(),
                "admission" => bad.admission_sha256 = None,
                "cli" => bad.auditor.cli = "scripted".into(),
                "effort" => bad.auditor.effort = "medium".into(),
                "model" => bad.auditor.model = "syn:large:text".into(),
                "vendor" => bad.auditor.vendor = "openai".into(),
                "transport" => bad.transport = "scripted".into(),
                _ => unreachable!(),
            }
            assert!(!prospective_audit_transport_admitted(&bad, true), "{field}");
        }
        session.auditor.model = protocol::SYNTHETIC_DEEPSEEK_MODEL.into();
        session.auditor.vendor = "deepseek".into();
        assert!(prospective_audit_transport_admitted(&session, true));
        assert!(!prospective_audit_transport_admitted(&session, false));
        session.corpus = "private-pack-digest".into();
        assert!(!prospective_audit_transport_admitted(&session, true));
    }

    #[test]
    fn synthetic_replay_requires_the_same_independent_operator_key_as_xai() {
        use ib_v6::audit::*;
        assert!(audit_transport_requires_operator_key(
            SYNTHETIC_ENDPOINT_TRANSPORT
        ));
        assert!(audit_transport_requires_operator_key(
            OFFICIAL_ENDPOINT_TRANSPORT
        ));
        assert!(!audit_transport_requires_operator_key(
            OFFICIAL_CURSOR_TRANSPORT
        ));
        assert!(!audit_transport_requires_operator_key(
            OFFICIAL_COPILOT_TRANSPORT
        ));
        assert!(!audit_transport_requires_operator_key("scripted"));
    }

    #[test]
    fn public_synthetic_comparison_counts_still_require_verified_matches() {
        let good = json!({"passed":true,"findings_blocking":0,"companies":1,"sessions":1,
            "sessions_verified_endpoint":1,"sessions_matching_endpoint":1,
            "sessions_verified_synthetic_mediated_glm_flash_endpoint":1,
            "sessions_matching_live":1,"sessions_matching_outright":1,
            "companies_without_verified_endpoint_match":0,
            "companies_without_an_outright_boundary_match":0,
            "locks_reproduced_from_session_journals":1,
            "boundary_sessions_verified_from_process_receipts":0,
            "scripted_sessions":{"count":0},"custody_registry_head_bound":null});
        require_independent_comparison(&good, 1, 1, 1, false).unwrap();
        for (field, value) in [
            ("passed", json!(false)),
            ("findings_blocking", json!(1)),
            ("sessions_verified_endpoint", json!(0)),
            ("sessions_matching_endpoint", json!(0)),
            ("scripted_sessions", json!({"count":1})),
            ("locks_reproduced_from_session_journals", json!(0)),
        ] {
            let mut bad = good.clone();
            bad[field] = value;
            assert!(
                require_independent_comparison(&bad, 1, 1, 1, false).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn copilot_counts_as_separate_verified_google_audit_only() {
        let report = json!({"passed":true,"findings_blocking":0,"companies":2,"sessions":2,
            "sessions_verified_cursor":0,"sessions_verified_endpoint":0,"sessions_verified_copilot":2,
            "sessions_matching_cursor":0,"sessions_matching_endpoint":0,"sessions_matching_copilot":2,
            "sessions_matching_live":2,"sessions_matching_outright":2,
            "companies_without_verified_independent_match":0,"companies_without_an_outright_boundary_match":0,
            "locks_reproduced_from_session_journals":2,"boundary_sessions_verified_from_process_receipts":0,
            "scripted_sessions":{"count":0},"custody_registry_head_bound":true});
        require_independent_comparison(&report, 2, 2, 2, true).unwrap();
        let mixed = json!({"passed":true,"findings_blocking":0,"companies":3,"sessions":3,
            "sessions_verified_cursor":1,"sessions_verified_endpoint":1,"sessions_verified_copilot":1,
            "sessions_matching_cursor":1,"sessions_matching_endpoint":1,"sessions_matching_copilot":1,
            "sessions_matching_live":3,"sessions_matching_outright":3,
            "companies_without_verified_independent_match":0,"companies_without_an_outright_boundary_match":0,
            "locks_reproduced_from_session_journals":3,"boundary_sessions_verified_from_process_receipts":0,
            "scripted_sessions":{"count":0},"custody_registry_head_bound":true});
        require_independent_comparison(&mixed, 3, 3, 3, true).unwrap();
        let endpoint_only = json!({"passed":true,"findings_blocking":0,"companies":1,"sessions":1,
            "sessions_verified_endpoint":1,"sessions_matching_endpoint":1,"sessions_matching_live":1,"sessions_matching_outright":1,
            "companies_without_verified_endpoint_match":0,"companies_without_an_outright_boundary_match":0,
            "locks_reproduced_from_session_journals":1,"boundary_sessions_verified_from_process_receipts":0,
            "scripted_sessions":{"count":0},"custody_registry_head_bound":true});
        require_independent_comparison(&endpoint_only, 1, 1, 1, true).unwrap();
        let mut inconsistent = endpoint_only.clone();
        inconsistent["sessions_verified_copilot"] = json!(0);
        inconsistent["sessions_matching_copilot"] = json!(1);
        assert!(require_independent_comparison(&inconsistent, 1, 1, 1, true).is_err());
        inconsistent["sessions_matching_copilot"] = json!(0);
        require_independent_comparison(&inconsistent, 1, 1, 1, true).unwrap();
        for (field, value) in [
            ("sessions_verified_copilot", json!(1)),
            ("sessions_verified_copilot", Value::Null),
            ("sessions_matching_copilot", json!(3)),
            ("companies_without_verified_independent_match", json!(1)),
            ("sessions_matching_live", json!(1)),
            ("scripted_sessions", json!({"count":1})),
        ] {
            let mut bad = report.clone();
            bad[field] = value;
            assert!(
                require_independent_comparison(&bad, 2, 2, 2, true).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn prospective_cursor_audits_count_as_independent_without_claiming_endpoint_coverage() {
        let report = json!({
            "passed": true, "findings_blocking": 0, "companies": 2, "sessions": 3,
            "sessions_verified_cursor": 2, "sessions_verified_endpoint": 1,
            "sessions_matching_cursor": 2, "sessions_matching_endpoint": 0,
            "sessions_matching_live": 2, "sessions_matching_outright": 2,
            "companies_without_verified_independent_match": 0,
            "companies_without_verified_endpoint_match": 2,
            "companies_without_an_outright_boundary_match": 0,
            "locks_reproduced_from_session_journals": 3,
            "boundary_sessions_verified_from_process_receipts": 0,
            "scripted_sessions": {"count": 0}, "custody_registry_head_bound": true,
        });
        require_independent_comparison(&report, 2, 3, 3, true).unwrap();
        for (field, value) in [
            ("sessions_verified_cursor", json!(1)),
            ("sessions_verified_cursor", Value::Null),
            ("sessions_matching_cursor", json!(3)),
            ("companies_without_verified_independent_match", json!(1)),
            ("custody_registry_head_bound", Value::Null),
        ] {
            let mut invalid = report.clone();
            invalid[field] = value;
            assert!(require_independent_comparison(&invalid, 2, 3, 3, true).is_err());
        }
    }

    #[test]
    fn prospective_record_binds_current_compared_bytes_driver_and_both_custody_tiers() {
        let lab = Lab::new();
        let published = Published::new(&lab);
        let mut record = read_precommit(&published.record, &published.pin).unwrap();
        record.spec_sha256 = protocol::digest(include_bytes!("../../../../SPEC-v6.md"));
        let dev = b"independently compared Dev bytes";
        record.dev_clean_room_comparison_sha256 = Some(protocol::digest(dev));
        record.schema = PRECOMMIT_SCHEMA_V6.into();
        record.tiers.v6_lite.clean_room_comparison_sha256 = None;
        record.tiers.v6_deep.clean_room_comparison_sha256 = None;
        let tiers = [&record.tiers.v6_lite, &record.tiers.v6_deep].map(|tier| custody::TierPins {
            pack_sha256: tier.audit_pack_sha256.clone(),
            summary_sha256: tier.audit_summary_sha256.clone(),
            productions_sha256: tier.productions_sha256.clone(),
            audit_production_index_sha256: tier.audit_production_index_sha256.clone(),
        });
        let audit = VerifiedProspectiveAudit {
            head: record.audit_session_registry_head.clone(),
            driver_sha256: record.driver_sha256.clone(),
            source_manifest_sha256: Some(record.source_manifest_sha256.clone()),
            custody_sha256: Some(lab.pin("custody.json")),
            tiers,
            dev_comparison_sha256: protocol::digest(dev),
            comparison_driver_sha256: record.driver_sha256.clone(),
            certification: None,
            private_evidence: None,
        };
        audit.require_record(&record).unwrap();
        // An owner certification must be the same on both sides: present in only one is refused.
        let certification = PublicAuditCertification {
            status: PUBLIC_AUDIT_OWNER_CERTIFIED.into(),
            replaces_condition: REPLACED_PUBLIC_DEV_CONDITION.into(),
            certification_sha256: protocol::digest("certification"),
            date_utc: "2026-12-10".into(),
            comparison_sha256: protocol::digest(dev),
            comparison_driver_sha256: protocol::digest("prior driver"),
            registry_head: record.audit_session_registry_head.clone(),
            comparison_passed: false,
            companies: 12,
            companies_outright: 1,
            sessions: 8,
            sessions_locked: 3,
            findings_blocking: 19,
        };
        let mut certified_record = record.clone();
        certified_record.public_audit = Some(certification.clone());
        assert!(audit.require_record(&certified_record).is_err());
        let certified_audit = VerifiedProspectiveAudit {
            head: audit.head.clone(),
            driver_sha256: audit.driver_sha256.clone(),
            source_manifest_sha256: audit.source_manifest_sha256.clone(),
            custody_sha256: audit.custody_sha256.clone(),
            tiers: [&record.tiers.v6_lite, &record.tiers.v6_deep].map(|tier| custody::TierPins {
                pack_sha256: tier.audit_pack_sha256.clone(),
                summary_sha256: tier.audit_summary_sha256.clone(),
                productions_sha256: tier.productions_sha256.clone(),
                audit_production_index_sha256: tier.audit_production_index_sha256.clone(),
            }),
            dev_comparison_sha256: audit.dev_comparison_sha256.clone(),
            comparison_driver_sha256: certification.comparison_driver_sha256.clone(),
            certification: Some(certification.clone()),
            private_evidence: None,
        };
        certified_audit.require_record(&certified_record).unwrap();
        assert!(certified_audit.require_record(&record).is_err());
        let mut other = certified_record.clone();
        other.public_audit.as_mut().unwrap().findings_blocking = 18;
        assert!(certified_audit.require_record(&other).is_err());
        audit.require_comparison(dev).unwrap();
        assert!(audit.require_comparison(b"replacement").is_err());
        let mut swapped = record.clone();
        std::mem::swap(&mut swapped.tiers.v6_lite, &mut swapped.tiers.v6_deep);
        assert!(audit.require_record(&swapped).is_err());
        let mut injected = record.clone();
        injected.tiers.v6_lite.clean_room_comparison_sha256 = Some(protocol::digest("private"));
        assert!(audit.require_record(&injected).is_err());
        for (field, path) in [
            ("binary", "/driver_sha256"),
            ("source", "/source_manifest_sha256"),
            ("registry", "/audit_session_registry_head"),
            ("Dev", "/dev_clean_room_comparison_sha256"),
            (
                "Deep production index",
                "/tiers/v6_deep/audit_production_index_sha256",
            ),
        ] {
            let mut changed = serde_json::to_value(&record).unwrap();
            *changed.pointer_mut(path).unwrap() = json!(protocol::digest("different bytes"));
            let changed: PrecommitRecord = serde_json::from_value(changed).unwrap();
            assert!(audit.require_record(&changed).is_err(), "{field}");
        }
    }

    /// A conditional-v3 public Dev audit run under an earlier driver (amendment 2026-12-10):
    /// Cursor sessions for three companies, two locked, one outright match, and the final
    /// comparison that driver produced, with an owner certification naming it.
    struct CertifiedAudit {
        manifest: PathBuf,
        certification: PathBuf,
        comparison: PathBuf,
        head: String,
        prior_driver: String,
    }
    fn certified_audit(
        lab: &Lab,
        name: &str,
        edit_comparison: &dyn Fn(&mut Value),
        edit_certification: &dyn Fn(&mut Value),
    ) -> CertifiedAudit {
        use ib_v6::audit::*;
        let prior_driver = protocol::digest("earlier release driver");
        let pins = ConditionalPins {
            protocol: "conditional-v3".into(),
            vocabulary_sha256: protocol::digest(CONDITIONAL_V3_VOCABULARY_JSON),
            reference_sha256: protocol::digest(conditional_lock::conditional_v3_vocabulary_doc()),
            source_sha256: "6".repeat(64),
            binary_sha256: prior_driver.clone(),
            spec_sha256: protocol::digest(include_bytes!("../../../../SPEC-v6.md")),
            system_sha256: protocol::digest(derive_system("conditional-v3")),
        };
        let mut bytes = Vec::new();
        let (line, _) = Registry::parse(&bytes)
            .unwrap()
            .next(RegistryEvent::conditional_opening(
                pins.source_sha256.clone(),
            ))
            .unwrap();
        bytes.extend_from_slice(line.as_bytes());
        let dev = companies::load_dev_companies().unwrap();
        for (index, company) in dev.iter().take(3).enumerate() {
            let event = RegistryEvent::RegisterConditionalCursor {
                corpus: DEV_CORPUS.into(),
                company: company.id.clone(),
                company_sha256: protocol::digest(serde_json::to_vec(company).unwrap()),
                auditor: AuditorTuple {
                    vendor: "xai".into(),
                    cli: "cursor_cli".into(),
                    model: "grok-4.7-high".into(),
                    effort: "high".into(),
                },
                designer_vendors: CONDITIONAL_DESIGNER_VENDORS
                    .iter()
                    .map(|v| (*v).to_owned())
                    .collect(),
                transport: OFFICIAL_CURSOR_TRANSPORT.into(),
                pins: pins.clone(),
                adapter_sha256: "7".repeat(64),
                reissue_policy: None,
            };
            if index < 2 {
                append_locked(&mut bytes, event);
            } else {
                let (line, _) = Registry::parse(&bytes).unwrap().next(event).unwrap();
                bytes.extend_from_slice(line.as_bytes());
            }
        }
        let registry = Registry::parse(&bytes).unwrap();
        let head = registry.head();
        let roster = dev.len();
        let mut comparison = json!({"kind":"audit_comparison","corpus":DEV_CORPUS,
            "pack_sha256":null,"ranked":false,"registry_head":head,"driver_sha256":prior_driver,
            "conditional_pins":pins,"passed":false,"companies":roster,"sessions":3,
            "registry_entries":registry.len(),"sessions_of_other_corpora":0,
            "locks_reproduced_from_session_journals":2,"sessions_locked":2,"sessions_malformed":0,
            "sessions_without_lock":1,"sessions_matching_outright":1,
            "companies_without_an_outright_boundary_match":roster - 1,"findings_blocking":5,
            "boundary_sessions_verified_from_process_receipts":0,
            "scripted_sessions":{"count":0,"label":"scripted_rehearsal_not_determinacy_evidence"},
            "custody_registry_head_bound":null,"adjudication_sha256":null});
        edit_comparison(&mut comparison);
        let comparison = serde_json::to_vec(&comparison).unwrap();
        let mut certification = json!({"schema":OWNER_AUDIT_CERTIFICATION_SCHEMA,
            "replaces_condition":REPLACED_PUBLIC_DEV_CONDITION,"comparison_sha256":protocol::digest(&comparison),
            "comparison_driver_sha256":prior_driver,"registry_head":head,"date_utc":"2026-12-10",
            "statement":"The owner reviewed the cumulative public Dev audit record and certifies the references."});
        edit_certification(&mut certification);
        let custody = lab.custody(&|value| value["audit_session_registry_head"] = json!(head));
        lab.put(&format!("{name}/registry.jsonl"), &bytes);
        lab.put(&format!("{name}/custody.json"), &custody);
        let comparison_path = lab.put(&format!("{name}/comparison.json"), &comparison);
        let certification = lab.put(
            &format!("{name}/certification.json"),
            &serde_json::to_vec(&certification).unwrap(),
        );
        let manifest = lab.put(
            &format!("{name}/audit-replay.json"),
            &serde_json::to_vec(
                &json!({"schema":"identitybench.v6.prospective-audit-replay.v2",
                "registry":"registry.jsonl","custody":"custody.json",
                "custody_sha256":protocol::digest(&custody),
                "dev":{"sessions":"sessions","locks":"locks","comparison":"comparison.json"}}),
            )
            .unwrap(),
        );
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o600)).unwrap();
        CertifiedAudit {
            manifest,
            certification,
            comparison: comparison_path,
            head,
            prior_driver,
        }
    }

    /// The owner calibration and private evidence certifications for a lab (amendment
    /// 2026-12-10), with an audit replay manifest that names no custody record.
    struct OwnerCertified {
        audit: CertifiedAudit,
        manifest: PathBuf,
        private_evidence: PathBuf,
        calibration: PathBuf,
    }
    fn owner_certified(
        lab: &Lab,
        name: &str,
        edit_private: &dyn Fn(&mut Value),
        edit_calibration: &dyn Fn(&mut Value),
    ) -> OwnerCertified {
        let audit = certified_audit(lab, name, &|_| {}, &|_| {});
        let mut replay: Value =
            serde_json::from_slice(&fs::read(&audit.manifest).unwrap()).unwrap();
        let replay = replay.as_object_mut().unwrap();
        replay.remove("custody");
        replay.remove("custody_sha256");
        let manifest = lab.put(
            &format!("{name}/audit-replay-certified.json"),
            &serde_json::to_vec(&replay).unwrap(),
        );
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o600)).unwrap();
        let tier = |tier: &str, panel: &str| {
            json!({"plan_sha256":lab.pin(&format!("{tier}-plan.json")),
                "audit_pack_sha256":lab.pin(&format!("{tier}-audit-pack.json")),
                "productions_sha256":lab.pin(&format!("{tier}-productions.json")),
                "audit_production_index_sha256":lab.pin(&matrix::production_index_name(tier)),
                "audit_summary_sha256":lab.pin(&format!("{tier}-audit-summary.json")),
                "replay":"passed","derive_evidence_sha256":protocol::digest(format!("{tier} derive")),
                "proof_panel":panel})
        };
        let mut lite = tier("v6_lite", "passed");
        lite["proof_panel_audit_sha256"] = json!(protocol::digest("lite panel audit"));
        let mut private = json!({"schema":OWNER_PRIVATE_EVIDENCE_CERTIFICATION_SCHEMA,
            "replaces_condition":"private_tier_pre_draw_evidence","date_utc":"2026-12-10",
            "statement":"The owner reviewed the private-tier lane evidence and certifies it.",
            "lane":"prospective-lab","lane_driver_sha256":lab.driver(),
            "lane_source_manifest_sha256":lab.manifest_pin,
            "audit_draw_ledger_sha256":protocol::digest("audit draw ledger"),
            "v6_lite":lite,"v6_deep":tier("v6_deep", "failed"),
            "prior_lanes":[{"lane":"prospective-earlier","driver_sha256":protocol::digest("earlier driver"),
                "source_manifest_sha256":protocol::digest("earlier source"),
                "v6_lite_audit_summary_sha256":protocol::digest("earlier lite"),
                "v6_deep_audit_summary_sha256":protocol::digest("earlier deep")}]});
        edit_private(&mut private);
        let private_evidence = lab.put(
            &format!("{name}/private-evidence-certification.json"),
            &serde_json::to_vec(&private).unwrap(),
        );
        let mut calibration = json!({"schema":OWNER_CALIBRATION_CERTIFICATION_SCHEMA,
            "replaces_condition":"release_calibration_panel_108_slots","date_utc":"2026-12-10",
            "statement":"The owner reviewed the prior calibration panels and certifies them.",
            "panels":[{"panel_id":"v6cal-earlier","manifest_sha256":protocol::digest("m1"),
                "preregistration_sha256":protocol::digest("p1")}]});
        edit_calibration(&mut calibration);
        let calibration = lab.put(
            &format!("{name}/calibration-certification.json"),
            &serde_json::to_vec(&calibration).unwrap(),
        );
        OwnerCertified {
            audit,
            manifest,
            private_evidence,
            calibration,
        }
    }
    impl OwnerCertified {
        fn verified(&self, lab: &Lab) -> Result<VerifiedProspectiveAudit> {
            verify_certified_prospective_audit(
                &lab.root,
                &lab.exe,
                &self.manifest,
                &self.audit.certification,
                Some(verify_owner_private_evidence_certification(
                    &lab.root,
                    &self.private_evidence,
                )?),
            )
        }
        /// Sealing precommit arguments under all three certifications: no custody record,
        /// no private-tier proof-panel evidence and no calibration panel input.
        fn args(&self, lab: &Lab, name: &str, review_calibration: Option<&str>) -> PrecommitArgs {
            let mut args =
                lab.precommit_args(false, Some(&lab.at(&format!("{name}-ledger.jsonl"))));
            args.out = lab.fresh(&format!("{name}-precommit"));
            // The prospective audit binds the current specification, so this snapshot pins the
            // real SPEC-v6.md; the generator bundle holds the snapshot manifest.
            let mut snapshot: Value =
                serde_json::from_slice(&fs::read(&lab.manifest).unwrap()).unwrap();
            for row in snapshot["files"].as_array_mut().unwrap() {
                if row["path"] == SPEC_PATH {
                    row["sha256"] =
                        json!(protocol::digest(include_bytes!("../../../../SPEC-v6.md")));
                }
            }
            let snapshot = serde_json::to_vec(&snapshot).unwrap();
            let source_root = lab.manifest.parent().unwrap();
            for row in serde_json::from_slice::<Value>(&snapshot).unwrap()["files"]
                .as_array()
                .unwrap()
            {
                let relative = row["path"].as_str().unwrap();
                let bytes = if relative == SPEC_PATH {
                    include_bytes!("../../../../SPEC-v6.md").to_vec()
                } else {
                    fs::read(source_root.join(relative)).unwrap()
                };
                lab.put(&format!("{name}-snapshot/{relative}"), &bytes);
            }
            args.source_manifest =
                lab.put(&format!("{name}-snapshot/source-manifest.json"), &snapshot);
            args.source_manifest_sha256 = protocol::digest(&snapshot);
            lab.put(&format!("bundle/{name}-source-manifest.json"), &snapshot);
            args.release_calibration_input = None;
            args.owner_calibration_certification = Some(self.calibration.clone());
            let lane = json!({"verdict":"PASS","evidence_sha256":"a".repeat(64)});
            let calibration = review_calibration.map_or_else(
                || protocol::digest(fs::read(&self.calibration).unwrap()),
                str::to_owned,
            );
            let receipt = json!({"schema":"identitybench.v6.release-review.v1",
                "driver_sha256":lab.driver(),"source_manifest_sha256":args.source_manifest_sha256,
                "release_calibration_sha256":calibration,
                "reviews":{"rules":lane,"security":lane,"oracle":lane,"scoring":lane,"practitioner":lane}});
            args.release_review = Some(lab.put(
                &format!("{name}-review.json"),
                &serde_json::to_vec(&receipt).unwrap(),
            ));
            args.lite_clean_room_comparison = None;
            args.deep_clean_room_comparison = None;
            args.dev_clean_room_comparison = Some(self.audit.comparison.clone());
            args.audit_session_registry =
                Some(self.audit.comparison.with_file_name("registry.jsonl"));
            args.custody = None;
            args.custody_sha256 = None;
            args.lite_proof_panel_evidence = None;
            args.lite_proof_panel_evidence_sha256 = None;
            args.deep_proof_panel_evidence = None;
            args.deep_proof_panel_evidence_sha256 = None;
            args
        }
    }
    fn uncalled_calibration(_: &Path, _: &Path, _: &Path) -> Result<String> {
        bail!("an owner calibration certification runs no calibration panel")
    }
    fn certified_precommit(
        lab: &Lab,
        args: PrecommitArgs,
        audit: &VerifiedProspectiveAudit,
    ) -> Result<(Value, u8)> {
        precommit_with_direct(
            &lab.root,
            &lab.exe,
            args,
            round_time() - 3 * 3600,
            synthetic_direct_obligations,
            uncalled_calibration,
            Some(audit),
        )
    }

    /// Amendment 2026-12-10: under the owner audit, calibration and private evidence
    /// certifications the precommit binds the corpora the generator draws against, the Dev
    /// direct gate and the three certifications, and nothing from the private lane's
    /// derive, proof-panel or custody steps.
    #[test]
    fn owner_certified_precommit_binds_the_draw_inputs_and_all_three_certifications() {
        let lab = Lab::new();
        let owner = owner_certified(&lab, "three", &|_| {}, &|_| {});
        let audit = owner.verified(&lab).unwrap();
        assert!(audit.custody_sha256.is_none() && audit.source_manifest_sha256.is_none());
        let args = owner.args(&lab, "three", None);
        let out = args.out.clone();
        let (report, code) = certified_precommit(&lab, args, &audit).unwrap();
        assert_eq!(code, 0);
        let bytes = fs::read(&out).unwrap();
        let record = PrecommitRecord::parse(&bytes).unwrap();
        assert_eq!(record.schema, PRECOMMIT_SCHEMA_V6);
        let calibration = record.calibration.as_ref().unwrap();
        assert_eq!(
            record.release_calibration_sha256.as_deref(),
            Some(calibration.certification_sha256.as_str())
        );
        assert_eq!(
            calibration.certification_sha256,
            protocol::digest(fs::read(&owner.calibration).unwrap())
        );
        let private = record.private_evidence.as_ref().unwrap();
        assert_eq!(private.status, "owner_certified");
        assert_eq!(private.v6_deep.proof_panel, "failed");
        assert_eq!(
            private.certification_sha256,
            protocol::digest(fs::read(&owner.private_evidence).unwrap())
        );
        assert_eq!(
            record.tiers.v6_lite.audit_pack_sha256,
            lab.pin("v6_lite-audit-pack.json")
        );
        assert_eq!(
            record.tiers.v6_deep.plan_sha256,
            lab.pin("v6_deep-plan.json")
        );
        let direct = record.direct_obligations.as_ref().unwrap();
        assert!(direct.v6_lite.is_none() && direct.v6_deep.is_none());
        assert_eq!(
            direct.dev.evidence_sha256,
            lab.pin("strict-dev-evidence.json")
        );
        assert!(record.public_audit.is_some());
        assert_eq!(record.audit_session_registry_head, owner.audit.head);
        audit.require_record(&record).unwrap();
        assert_eq!(report["calibration"]["status"], "owner_certified");
        assert_eq!(report["private_evidence"]["status"], "owner_certified");
        // The same certifications with a record that drops one are refused.
        let mut dropped = record.clone();
        dropped.private_evidence = None;
        assert!(audit.require_record(&dropped).is_err());
    }

    #[test]
    fn owner_certified_precommit_refuses_private_lane_inputs_and_unbound_certifications() {
        let lab = Lab::new();
        type Edit = fn(&mut PrecommitArgs, &Lab);
        let cases: [(&str, Edit, &str); 7] = [
            (
                "custody",
                |args, lab| {
                    args.custody = Some(lab.at("custody.json"));
                    args.custody_sha256 = Some(lab.pin("custody.json"));
                },
                "binds no custody record",
            ),
            (
                "lite-panel",
                |args, lab| {
                    args.lite_proof_panel_evidence = Some(lab.at("lite-panel.json"));
                    args.lite_proof_panel_evidence_sha256 = Some(lab.pin("lite-panel.json"));
                },
                "takes no private-tier proof-panel evidence",
            ),
            (
                "receipt",
                |args, lab| {
                    args.deep_reexecution_receipt = Some(lab.at("deep-panel.json"));
                    args.deep_reexecution_receipt_sha256 = Some(lab.pin("deep-panel.json"));
                },
                "takes no private-tier re-execution receipts",
            ),
            (
                "no-dev-direct",
                |args, _| {
                    args.dev_direct_evidence = None;
                    args.dev_direct_evidence_sha256 = None;
                },
                "needs the Dev direct evidence",
            ),
            (
                "plan",
                |args, lab| args.lite_plan = lab.at("v6_deep-plan.json"),
                "plan",
            ),
            (
                "both-calibrations",
                |args, lab| {
                    args.release_calibration_input = Some(lab.at("strict-dev-evidence.json"))
                },
                "must be supplied together",
            ),
            (
                "no-calibration",
                |args, _| args.owner_calibration_certification = None,
                "requires --release-calibration-input and --release-review",
            ),
        ];
        for (name, edit, expected) in cases {
            let owner = owner_certified(&lab, name, &|_| {}, &|_| {});
            let audit = owner.verified(&lab).unwrap();
            let mut args = owner.args(&lab, name, None);
            edit(&mut args, &lab);
            let out = args.out.clone();
            let error = certified_precommit(&lab, args, &audit)
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{name}: {error}");
            assert!(!out.exists(), "{name}");
        }
        // A review receipt naming another calibration digest is refused.
        let owner = owner_certified(&lab, "review", &|_| {}, &|_| {});
        let audit = owner.verified(&lab).unwrap();
        let args = owner.args(&lab, "review", Some(&protocol::digest("calibration panel")));
        let error = certified_precommit(&lab, args, &audit)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("does not bind the candidate driver"),
            "{error}"
        );
        // A certification naming other corpora or summaries than the files is refused.
        for (name, path, expected) in [
            (
                "pe-pack",
                "/v6_deep/audit_pack_sha256",
                "custody record lists another audit corpus",
            ),
            (
                "pe-summary",
                "/v6_lite/audit_summary_sha256",
                "another audit corpus or summary",
            ),
            (
                "pe-index",
                "/v6_lite/audit_production_index_sha256",
                "production index",
            ),
            ("pe-driver", "/lane_driver_sha256", "summary"),
        ] {
            let owner = owner_certified(
                &lab,
                name,
                &|value| *value.pointer_mut(path).unwrap() = json!(protocol::digest("other")),
                &|_| {},
            );
            let audit = owner.verified(&lab).unwrap();
            let args = owner.args(&lab, name, None);
            let error = certified_precommit(&lab, args, &audit)
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{name}: {error}");
        }
        // Malformed certifications are refused before anything else is read.
        for (name, edit) in [
            ("pe-schema", "/schema"),
            ("pe-condition", "/replaces_condition"),
            ("pe-outcome", "/v6_deep/proof_panel"),
        ] {
            let owner = owner_certified(
                &lab,
                name,
                &|value| *value.pointer_mut(edit).unwrap() = json!("other"),
                &|_| {},
            );
            assert!(owner.verified(&lab).is_err(), "{name}");
        }
        let owner = owner_certified(
            &lab,
            "pe-unknown",
            &|value| value["note"] = json!("x"),
            &|_| {},
        );
        assert!(owner.verified(&lab).is_err());
        for (name, edit) in [
            ("cal-schema", "/schema"),
            ("cal-condition", "/replaces_condition"),
            ("cal-statement", "/statement"),
        ] {
            let owner = owner_certified(&lab, name, &|_| {}, &|value| {
                *value.pointer_mut(edit).unwrap() =
                    json!(if edit == "/statement" { " " } else { "other" })
            });
            assert!(
                verify_owner_calibration_certification(&lab.root, &owner.calibration).is_err(),
                "{name}"
            );
        }
        // An audit replay manifest that still names custody is refused under the certification.
        let owner = owner_certified(&lab, "pe-custody-manifest", &|_| {}, &|_| {});
        let error = verify_certified_prospective_audit(
            &lab.root,
            &lab.exe,
            &owner.audit.manifest,
            &owner.audit.certification,
            Some(
                verify_owner_private_evidence_certification(&lab.root, &owner.private_evidence)
                    .unwrap(),
            ),
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("names no custody record"), "{error}");
        // Without the private evidence certification, the custody-free manifest is refused.
        let error = verify_certified_prospective_audit(
            &lab.root,
            &lab.exe,
            &owner.manifest,
            &owner.audit.certification,
            None,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("names no custody record"), "{error}");
    }

    /// Amendment 2026-12-10: the drawn pack's coverage is computed for every seal; under the
    /// private evidence certification only the custody gap is closed.
    #[test]
    fn owner_private_evidence_closes_only_the_custody_gap_of_the_drawn_coverage() {
        let gap = |witness: &str, reason: &str| coverage::Gap {
            witness: witness.into(),
            arm: "row".into(),
            reason: reason.into(),
        };
        let gaps = [
            gap("productions", UNBOUND_PRODUCTIONS_GAP),
            gap(
                "productions",
                "reached productions were not checked against a committed production manifest",
            ),
            gap(matrix::OBLIGATION_GAP_WITNESS, "obligation missing"),
        ];
        assert_eq!(unmet_rows(&gaps, false).len(), 3);
        let certified = unmet_rows(&gaps, true);
        assert_eq!(certified.len(), 2);
        assert!(
            certified
                .iter()
                .all(|row| row["reason"] != UNBOUND_PRODUCTIONS_GAP)
        );
        assert!(unmet_rows(&gaps[..1], true).is_empty());
    }

    #[test]
    fn an_owner_certification_binds_the_final_prior_driver_dev_comparison_unchanged() {
        let lab = Lab::new();
        let audit = certified_audit(&lab, "accepted", &|_| {}, &|_| {});
        let comparison = fs::read(&audit.comparison).unwrap();
        // The r4 gate still refuses this comparison on its own.
        assert!(require_passing_clean_room(&comparison).is_err());
        let verified = verify_certified_prospective_audit(
            &lab.root,
            &lab.exe,
            &audit.manifest,
            &audit.certification,
            None,
        )
        .unwrap();
        assert_eq!(verified.driver_sha256, lab.driver());
        assert_eq!(verified.comparison_driver_sha256, audit.prior_driver);
        assert_eq!(
            verified.dev_comparison_sha256,
            protocol::digest(&comparison)
        );
        assert_eq!(verified.head, audit.head);
        let certification = verified.certification.as_ref().unwrap();
        assert_eq!(certification.status, "owner_certified");
        assert_eq!(
            certification.replaces_condition,
            "public_dev_outright_12_of_12"
        );
        assert_eq!(
            certification.certification_sha256,
            protocol::digest(fs::read(&audit.certification).unwrap())
        );
        assert_eq!(certification.comparison_driver_sha256, audit.prior_driver);
        assert_eq!(certification.registry_head, audit.head);
        let roster = companies::load_dev_companies().unwrap().len() as u64;
        assert_eq!(
            (
                certification.comparison_passed,
                certification.companies,
                certification.companies_outright,
                certification.sessions,
                certification.sessions_locked,
                certification.findings_blocking
            ),
            (false, roster, 1, 3, 2, 5)
        );
    }

    #[test]
    fn an_owner_certification_is_refused_unless_it_names_the_bound_comparison_and_registry() {
        type Edit = fn(&mut Value);
        let keep: Edit = |_| {};
        let cases: [(&str, Edit, Edit, &str); 12] = [
            (
                "comparison",
                keep,
                |w| w["comparison_sha256"] = json!(protocol::digest("other")),
                "another Dev comparison",
            ),
            (
                "registry",
                keep,
                |w| w["registry_head"] = json!(protocol::digest("other")),
                "another audit registry head",
            ),
            (
                "driver",
                keep,
                |w| w["comparison_driver_sha256"] = json!(protocol::digest("other")),
                "clean-room attestation",
            ),
            (
                "schema",
                keep,
                |w| w["schema"] = json!("identitybench.v6.owner-audit-certification.v0"),
                "owner audit certification must",
            ),
            (
                "gate",
                keep,
                |w| w["replaces_condition"] = json!("public_dev_direct"),
                "owner audit certification must",
            ),
            (
                "date",
                keep,
                |w| w["date_utc"] = json!("10 December 2026"),
                "owner audit certification must",
            ),
            (
                "statement",
                keep,
                |w| w["statement"] = json!("  "),
                "owner audit certification must",
            ),
            (
                "unknown",
                keep,
                |w| w["account"] = json!("x"),
                "invalid owner audit certification",
            ),
            (
                "passing",
                |c| c["passed"] = json!(true),
                keep,
                "needs no owner audit certification",
            ),
            (
                "sessions",
                |c| c["sessions"] = json!(4),
                keep,
                "does not cover exactly",
            ),
            (
                "locks",
                |c| c["locks_reproduced_from_session_journals"] = json!(3),
                keep,
                "does not cover exactly",
            ),
            (
                "framing",
                |c| c["conditional_pins"]["vocabulary_sha256"] = json!("8".repeat(64)),
                keep,
                "not conditional-v3 framing",
            ),
        ];
        let lab = Lab::new();
        for (name, comparison, certification, expected) in cases {
            let audit = certified_audit(
                &lab,
                &format!("refused-{name}"),
                &comparison,
                &certification,
            );
            let error = verify_certified_prospective_audit(
                &lab.root,
                &lab.exe,
                &audit.manifest,
                &audit.certification,
                None,
            )
            .err()
            .unwrap_or_else(|| panic!("{name} was accepted"));
            let error = format!("{error:#}");
            assert!(error.contains(expected), "{name}: {error}");
        }
    }

    #[test]
    fn without_an_owner_certification_a_comparison_that_did_not_pass_is_refused_as_before() {
        let lab = Lab::new();
        let audit = certified_audit(&lab, "absent", &|_| {}, &|_| {});
        let ledger = lab.at("absent-certification-ledger.jsonl");
        let args = lab.precommit_args(false, Some(&ledger));
        let out = args.out.clone();
        let execute_precommit = |args, certification: Option<&Path>, key: Option<&Path>| {
            execute(
                &lab.root,
                &lab.exe,
                SealArgs {
                    command: SealCommand::Precommit(Box::new(args)),
                    audit_replay_input: Some(audit.manifest.clone()),
                    audit_operator_public_key_file: key.map(Path::to_path_buf),
                    owner_audit_certification: certification.map(Path::to_path_buf),
                    owner_private_evidence_certification: None,
                },
            )
        };
        let error = execute_precommit(args, None, None).unwrap_err().to_string();
        assert!(
            error.contains("eligible, current public Dev sessions"),
            "{error}"
        );
        assert!(!out.exists() && !ledger.exists());
        // The certified path does not re-execute, so it takes no endpoint admission key.
        let args = lab.precommit_args(false, Some(&ledger));
        let error = execute_precommit(args, Some(&audit.certification), Some(&audit.certification))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not re-executed"), "{error}");
        // Only prospective operations accept a certification.
        let error = execute(
            &lab.root,
            &lab.exe,
            SealArgs {
                command: SealCommand::Precommit(Box::new(lab.precommit_args(true, None))),
                audit_replay_input: None,
                audit_operator_public_key_file: None,
                owner_audit_certification: Some(audit.certification.clone()),
                owner_private_evidence_certification: None,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("only prospective seal operations"),
            "{error}"
        );
    }

    #[test]
    fn ranked_recheck_of_a_certified_record_needs_its_exact_disclosed_verdict() {
        let lab = Lab::new();
        let audit = certified_audit(&lab, "ranked", &|_| {}, &|_| {});
        let verified = verify_certified_prospective_audit(
            &lab.root,
            &lab.exe,
            &audit.manifest,
            &audit.certification,
            None,
        )
        .unwrap();
        let published = Published::new(&lab);
        let mut record = read_precommit(&published.record, &published.pin).unwrap();
        record.schema = PRECOMMIT_SCHEMA_V6.into();
        record.spec_sha256 = protocol::digest(include_bytes!("../../../../SPEC-v6.md"));
        record.tiers.v6_lite.clean_room_comparison_sha256 = None;
        record.tiers.v6_deep.clean_room_comparison_sha256 = None;
        record.audit_session_registry_head = audit.head.clone();
        record.dev_clean_room_comparison_sha256 = Some(verified.dev_comparison_sha256.clone());
        record.public_audit = verified.certification.clone();
        let write = |name: &str, record: &PrecommitRecord| {
            let bytes = record.canonical_bytes().unwrap();
            (lab.put(name, &bytes), protocol::digest(&bytes))
        };
        let (path, pin) = write("certified-precommit.json", &record);
        verify_ranked_clean_rooms(&lab.root, &path, &pin, &audit.comparison, None, None).unwrap();
        // The same comparison under an uncertified record is refused, as in r4.
        let mut uncertified = record.clone();
        uncertified.public_audit = None;
        let (path, pin) = write("uncertified-precommit.json", &uncertified);
        assert!(
            verify_ranked_clean_rooms(&lab.root, &path, &pin, &audit.comparison, None, None)
                .is_err()
        );
        // A record that discloses other counts, or another comparison, is refused.
        let mut miscounted = record.clone();
        miscounted.public_audit.as_mut().unwrap().findings_blocking = 4;
        let (path, pin) = write("miscounted-precommit.json", &miscounted);
        let error =
            verify_ranked_clean_rooms(&lab.root, &path, &pin, &audit.comparison, None, None)
                .unwrap_err()
                .to_string();
        assert!(error.contains("differs from the verdict"), "{error}");
        let (path, pin) = write("certified-precommit-2.json", &record);
        let other = lab.put("other-comparison.json", b"{}");
        assert!(verify_ranked_clean_rooms(&lab.root, &path, &pin, &other, None, None).is_err());
    }

    /// The signed coverage of a certified schema-v6 seal carries the precommit's public audit
    /// disclosure; the public verifier shows it and refuses coverage that drops or alters it.
    #[test]
    fn public_verifier_shows_the_owner_certified_public_audit_the_signed_coverage_binds() {
        let lab = Lab::new();
        let audit = certified_audit(&lab, "verify-public", &|_| {}, &|_| {});
        let verified = verify_certified_prospective_audit(
            &lab.root,
            &lab.exe,
            &audit.manifest,
            &audit.certification,
            None,
        )
        .unwrap();
        let published = Published::new(&lab);
        let mut record = read_precommit(&published.record, &published.pin).unwrap();
        record.schema = PRECOMMIT_SCHEMA_V6.into();
        record.tiers.v6_lite.clean_room_comparison_sha256 = None;
        record.tiers.v6_deep.clean_room_comparison_sha256 = None;
        record.audit_session_registry_head = audit.head.clone();
        record.dev_clean_room_comparison_sha256 = Some(verified.dev_comparison_sha256.clone());
        record.public_audit = verified.certification.clone();
        let record_bytes = record.canonical_bytes().unwrap();
        let record_path = lab.put("certified-public-precommit.json", &record_bytes);
        let precommit_sha256 = protocol::digest(&record_bytes);
        let ledger = PrecommitLedger {
            schema: PRECOMMIT_LEDGER_SCHEMA.into(),
            entries: vec![LedgerEntry::Precommit(
                LedgerPrecommit::of(&record).unwrap(),
            )],
        };
        let ledger_path = lab.put("certified-public-ledger.json", &pretty(&ledger).unwrap());
        let receipt_path = lab.receipt(&precommit_sha256, round_time() - 7_000);
        let publication = lab.publication(&ledger_path, &receipt_path);
        let witness = Stamped {
            time: round_time() - 6_900,
            digest: precommit_sha256.clone(),
        };
        let randomness = verified_beacon(&lab.at("round-1000.json"), &record).unwrap();
        let (beacon_id, beacon_sha256) = beacon_identity(&record, &randomness);
        let pack: audit_pack::Pack = serde_json::from_slice(&lab.packs[0]).unwrap();
        let materialization_sha256 = attestation::sealed_pack_digest(&lab.packs[0]);
        let contract = record
            .direct_obligations
            .as_ref()
            .unwrap()
            .dev
            .target_contract_sha256
            .clone();
        let coverage = json!({
            "schema":SEAL_COVERAGE_SCHEMA_V3,"tier":"v6_lite","sealing":true,
            "precommit_sha256":precommit_sha256,"pack_sha256":materialization_sha256,
            "counts":counts(&pack).unwrap(),"voided_precommits":0,
            "audit_pack_sha256":record.tier("v6_lite").unwrap().audit_pack_sha256,
            "productions_sha256":record.tier("v6_lite").unwrap().productions_sha256,
            "audit_session_registry_head":record.audit_session_registry_head,
            "partial_waivers":coverage::V6_0_PARTIAL_WAIVERS,
            "clean_room_attestation_sha256":null,"clean_room":"public_dev_only",
            "clean_room_disclosure":null,"precommit_schema":PRECOMMIT_SCHEMA_V6,
            "driver_sha256":record.driver_sha256,"source_manifest_sha256":record.source_manifest_sha256,
            "independent_targeting":{"scope":DIRECT_DISCLOSURE_SCOPE,"evidence_current":true,
                "target_contract_sha256":contract,"expected":2,"covered":1,"missing_count":1},
            "direct_obligations":{"scope":DIRECT_DISCLOSURE_SCOPE,"expected":2,"covered":1,"missing":1,
                "dev":{"scope":"hard_gate","status":"passed","target_contract_sha256":contract},
                "precommit":record.direct_obligations},
            "obligation_panel":{"complete":true,"expected":2,"covered":2},
            "dev_clean_room_comparison_sha256":record.dev_clean_room_comparison_sha256,
            "public_audit":record.public_audit,
            "unmet":[]
        });
        let public_key = attestation::operator_public_key(&lab.at("operator-key")).unwrap();
        let beacon_record = lab.at("round-1000.json");
        let check = |name: &str, coverage: &Value| -> Result<Value> {
            let coverage_path = lab.put(&format!("{name}-coverage.json"), &pretty(coverage)?);
            let payload = SealPayload {
                tier: "v6_lite".into(),
                scoring_revision: record.scoring_revision.clone(),
                beacon_id: beacon_id.clone(),
                beacon_sha256: beacon_sha256.clone(),
                precommit_sha256: precommit_sha256.clone(),
                precommit_receipt_sha256: protocol::digest(fs::read(&receipt_path)?),
                plan_sha256: record.tier("v6_lite").unwrap().plan_sha256.clone(),
                pack_commitment_sha256: record.pack_commitment("v6_lite").unwrap(),
                materialization_sha256: materialization_sha256.clone(),
                episode_sha256: protocol::digest(b"certified synthetic episode digest"),
                oracle_sha256: protocol::digest(b"certified synthetic oracle digest"),
                spec_sha256: record.spec_sha256.clone(),
                schema_sha256: record.schema_sha256.clone(),
                public_kernel_revision: record.public_kernel_revision.clone(),
                generator_revision: record.generator_revision.clone(),
                replay_revision: record.replay_revision.clone(),
                reference_tool_revision: record.reference_tool_revision.clone(),
                coverage_sha256: protocol::digest(fs::read(&coverage_path)?),
                counts: counts(&pack)?,
            };
            let payload_sha256 =
                attestation::payload_sha256(&attestation::canonical_seal(&payload).unwrap());
            let seal_path = lab.put(
                &format!("{name}-seal.json"),
                &serde_json::to_vec(
                    &attestation::sign_seal(payload, &lab.at("operator-key")).unwrap(),
                )?,
            );
            verify_public(
                &lab.root,
                &PublicSeal {
                    seal: &seal_path,
                    public_key: &public_key,
                    tier: "v6_lite",
                    payload_sha256: &payload_sha256,
                    precommit: &record_path,
                    precommit_sha256: &precommit_sha256,
                    beacon_record: &beacon_record,
                    coverage: &coverage_path,
                    publication: &publication,
                },
                Some(&witness),
            )
        };
        let report = check("certified", &coverage).unwrap();
        assert_eq!(report["signature_valid"], true);
        assert_eq!(report["public_audit"], coverage["public_audit"]);
        assert_eq!(report["public_audit"]["status"], "owner_certified");
        let mut dropped = coverage.clone();
        dropped.as_object_mut().unwrap().remove("public_audit");
        let error = check("dropped", &dropped).unwrap_err().to_string();
        assert!(error.contains("public audit disclosure"), "{error}");
        let mut altered = coverage.clone();
        altered["public_audit"]["companies_outright"] = json!(2);
        let error = check("altered", &altered).unwrap_err().to_string();
        assert!(error.contains("public audit disclosure"), "{error}");
    }

    #[test]
    fn prospective_freeze_cannot_fall_back_to_legacy_audit_evidence() {
        let lab = Lab::new();
        let record = lab.at("unused-precommit.json");
        let pin = protocol::digest("unused precommit");
        let precommit = lab.precommit_args(false, None);
        let materialize = lab.materialize_args(&record, &pin, false);
        let build = lab.build_args("v6_lite", &record, &pin, &materialize.out);
        let outputs = [
            precommit.out.clone(),
            materialize.out.clone(),
            build.out.clone(),
            build.coverage_out.clone(),
        ];
        for command in [
            SealCommand::Precommit(Box::new(precommit)),
            SealCommand::Materialize(materialize),
            SealCommand::Build(Box::new(build)),
        ] {
            let error = execute(
                &lab.root,
                &lab.exe,
                SealArgs {
                    command,
                    audit_replay_input: None,
                    audit_operator_public_key_file: None,
                    owner_audit_certification: None,
                    owner_private_evidence_certification: None,
                },
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("independent conditional audit release verification"),
                "{error}"
            );
        }
        assert!(outputs.iter().all(|path| !path.exists()));
    }

    #[test]
    fn sealing_requires_release_evidence_before_precommit_or_build() {
        let lab = Lab::new();
        let ledger = lab.at("missing-release-ledger.jsonl");
        for (calibration, review) in [(false, false), (true, false), (false, true)] {
            let mut args = lab.precommit_args(false, Some(&ledger));
            if !calibration {
                args.release_calibration_input = None;
            }
            if !review {
                args.release_review = None;
            }
            let output = args.out.clone();
            let error = precommit_with_direct(
                &lab.root,
                &lab.exe,
                args,
                round_time() - 3 * 3600,
                verify_direct_obligations,
                super::super::calibration_panel::verify_release_calibration,
                None,
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("requires --release-calibration-input and --release-review"),
                "{error}"
            );
            assert!(!output.exists() && !ledger.exists());
        }
        let published = Published::new(&lab);
        let mut record = read_precommit(&published.record, &published.pin).unwrap();
        record.release_calibration_sha256 = None;
        record.release_review_sha256 = None;
        let bytes = record.canonical_bytes().unwrap();
        let old = lab.put("old-precommit-no-release.json", &bytes);
        let mut args = published.build_args(&lab, "v6_lite");
        args.precommit = old;
        args.precommit_sha256 = protocol::digest(&bytes);
        let output = args.out.clone();
        let error = build(
            &lab.root,
            &lab.exe,
            args,
            None,
            receipts,
            matrix::tests::replayed,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("requires committed release calibration and review"),
            "{error}"
        );
        assert!(!output.exists());
    }

    #[test]
    fn release_review_binds_every_lane_and_candidate_to_precommit() {
        let lab = Lab::new();
        let ledger = lab.at("review-ledger.jsonl");
        let (path, pin) = lab
            .precommitted(lab.precommit_args(false, Some(&ledger)))
            .unwrap();
        let mut record = read_precommit(&path, &pin).unwrap();
        record.release_calibration_sha256 = None;
        record.release_review_sha256 = None;
        let legacy_bytes = record.canonical_bytes().unwrap();
        let path = lab.put("historical-review-precommit.json", &legacy_bytes);
        let pin = protocol::digest(&legacy_bytes);
        let lane = json!({"verdict":"PASS","evidence_sha256":"a".repeat(64)});
        let mut review = json!({"schema":"identitybench.v6.release-review.v1",
            "driver_sha256":record.driver_sha256,"source_manifest_sha256":record.source_manifest_sha256,
            "release_calibration_sha256":"b".repeat(64),
            "reviews":{"rules":lane,"security":lane,"oracle":lane,"scoring":lane,"practitioner":lane}});
        let original = serde_json::to_vec(&review).unwrap();
        let review_path = lab.put("release-review.json", &original);
        assert!(verify_ranked_release_review(&lab.root, &path, &pin, &review_path).is_err());
        record.release_calibration_sha256 = Some("b".repeat(64));
        record.release_review_sha256 = Some(protocol::digest(&original));
        let bytes = record.canonical_bytes().unwrap();
        let prospective = lab.put("prospective-precommit.json", &bytes);
        let prospective_pin = protocol::digest(&bytes);
        verify_ranked_release_review(&lab.root, &prospective, &prospective_pin, &review_path)
            .unwrap();
        for name in ["rules", "security", "oracle", "scoring", "practitioner"] {
            review["reviews"][name]["verdict"] = json!("FAIL");
            let changed = serde_json::to_vec(&review).unwrap();
            fs::write(&review_path, &changed).unwrap();
            assert!(
                verify_ranked_release_review(
                    &lab.root,
                    &prospective,
                    &prospective_pin,
                    &review_path
                )
                .is_err()
            );
            assert!(
                check_release_review(
                    &changed,
                    &record.driver_sha256,
                    &record.source_manifest_sha256,
                    record.release_calibration_sha256.as_deref().unwrap()
                )
                .is_err()
            );
            review["reviews"][name]["verdict"] = json!("PASS");
        }
        review["driver_sha256"] = json!("c".repeat(64));
        assert!(
            check_release_review(
                &serde_json::to_vec(&review).unwrap(),
                &record.driver_sha256,
                &record.source_manifest_sha256,
                record.release_calibration_sha256.as_deref().unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn public_only_ranked_publication_requires_the_dev_pin_and_refuses_private_reports() {
        let lab = Lab::new();
        let published = Published::new(&lab);
        let mut record = read_precommit(&published.record, &published.pin).unwrap();
        record.schema = PRECOMMIT_SCHEMA_V6.into();
        record.tiers.v6_lite.clean_room_comparison_sha256 = None;
        record.tiers.v6_deep.clean_room_comparison_sha256 = None;
        let dev_bytes = conditional_dev_comparison(&lab, &record, &|_| {});
        let dev = lab.put("v6_dev-conditional-comparison.json", &dev_bytes);
        record.dev_clean_room_comparison_sha256 = Some(protocol::digest(&dev_bytes));
        let bytes = record.canonical_bytes().unwrap();
        let path = lab.put("public-only-precommit.json", &bytes);
        let pin = protocol::digest(&bytes);
        let lite = lab.at("v6_lite-comparison.json");
        verify_ranked_clean_rooms(&lab.root, &path, &pin, &dev, None, None).unwrap();
        assert!(
            verify_ranked_clean_rooms(&lab.root, &path, &pin, &dev, Some(&lite), None).is_err()
        );
        assert!(verify_ranked_clean_rooms(&lab.root, &path, &pin, &lite, None, None).is_err());
        assert!(
            verify_ranked_clean_rooms(
                &lab.root,
                &published.record,
                &published.pin,
                &dev,
                None,
                None
            )
            .is_err()
        );
    }

    /// A passing conditional-v3 public Dev `comparison.json` bound to `record`.
    fn conditional_dev_comparison(
        lab: &Lab,
        record: &PrecommitRecord,
        edit: &dyn Fn(&mut Value),
    ) -> Vec<u8> {
        let roster = companies::load_dev_companies().unwrap().len();
        let pins = json!({"protocol":"conditional-v3","vocabulary_sha256":"1".repeat(64),
            "reference_sha256":"2".repeat(64),"source_sha256":record.source_manifest_sha256,
            "binary_sha256":record.driver_sha256,"spec_sha256":record.spec_sha256,
            "system_sha256":"3".repeat(64)});
        lab.dev_comparison(&|value| {
            for field in [
                "companies",
                "sessions",
                "sessions_locked",
                "locks_reproduced_from_session_journals",
                "sessions_verified_endpoint",
                "sessions_matching_endpoint",
                "sessions_matching_live",
                "sessions_matching_outright",
            ] {
                value[field] = json!(roster);
            }
            value["sessions_without_lock"] = json!(0);
            value["companies_without_verified_endpoint_match"] = json!(0);
            value["boundary_sessions_verified_from_process_receipts"] = json!(0);
            value["custody_registry_head_bound"] = Value::Null;
            value["conditional_pins"] = pins.clone();
            value["adjudications"] = json!(0);
            value["adjudication_sha256"] = Value::Null;
            value["companies_matched_on_first_registered_session"] = json!(roster);
            value["companies_matched_only_after_additional_sessions"] = json!(0);
            value["sessions_per_company_max"] = json!(1);
            for field in [
                "findings_resolved_as_auditor_error",
                "findings_resolved_by_different_model_match",
                "findings_resolved_by_same_model_match",
                "findings_resolved_on_requested_model_only",
                "findings_never_clearable",
                "findings_corroborated_disagreement",
                "keys_mismatched_alike_in_two_or_more_companies",
            ] {
                value[field] = json!(0);
            }
            value["findings_by_class"] = ib_v6::audit::FINDING_CLASSES
                .iter()
                .map(|class| ((*class).to_owned(), json!({"cleared":0,"blocking":0})))
                .collect::<serde_json::Map<_, _>>()
                .into();
            edit(value);
        })
    }

    /// A passing comparison in which one company matched only on a later session and three
    /// findings of its other sessions were cleared by corroborated auditor-error rulings.
    fn adjudicated_dev_comparison(
        lab: &Lab,
        record: &PrecommitRecord,
        edit: &dyn Fn(&mut Value),
    ) -> Vec<u8> {
        let roster = companies::load_dev_companies().unwrap().len();
        conditional_dev_comparison(lab, record, &|value| {
            for field in [
                "sessions",
                "sessions_locked",
                "locks_reproduced_from_session_journals",
                "sessions_verified_endpoint",
            ] {
                value[field] = json!(roster + 3);
            }
            value["adjudications"] = json!(3);
            value["adjudication_sha256"] = json!("a".repeat(64));
            value["companies_matched_on_first_registered_session"] = json!(roster - 1);
            value["companies_matched_only_after_additional_sessions"] = json!(1);
            value["sessions_per_company_max"] = json!(4);
            value["findings_resolved_as_auditor_error"] = json!(3);
            value["findings_resolved_by_same_model_match"] = json!(1);
            value["findings_resolved_by_different_model_match"] = json!(2);
            value["findings_by_class"]["mismatch"]["cleared"] = json!(2);
            value["findings_by_class"]["authority_unverified"]["cleared"] = json!(1);
            edit(value);
        })
    }

    #[test]
    fn schema_v6_ranked_dev_recheck_applies_the_corroborated_derivation_rule() {
        let lab = Lab::new();
        let published = Published::new(&lab);
        let mut record = read_precommit(&published.record, &published.pin).unwrap();
        record.schema = PRECOMMIT_SCHEMA_V6.into();
        record.tiers.v6_lite.clean_room_comparison_sha256 = None;
        record.tiers.v6_deep.clean_room_comparison_sha256 = None;
        let pinned = |name: &str, dev_bytes: &[u8]| {
            let mut pinned = record.clone();
            let dev = lab.put(&format!("{name}-dev-comparison.json"), dev_bytes);
            pinned.dev_clean_room_comparison_sha256 = Some(protocol::digest(dev_bytes));
            let bytes = pinned.canonical_bytes().unwrap();
            let path = lab.put(&format!("{name}-precommit.json"), &bytes);
            (path, protocol::digest(&bytes), dev)
        };
        let verify = |(path, pin, dev): &(PathBuf, String, PathBuf)| {
            verify_ranked_clean_rooms(&lab.root, path, pin, dev, None, None)
        };
        let accepted = pinned(
            "adjudicated",
            &adjudicated_dev_comparison(&lab, &record, &|_| {}),
        );
        verify(&accepted).unwrap();
        // A changed adjudication digest changes the comparison bytes the precommit pins.
        let retargeted = adjudicated_dev_comparison(&lab, &record, &|value| {
            value["adjudication_sha256"] = json!("b".repeat(64));
        });
        fs::write(&accepted.2, &retargeted).unwrap();
        assert!(
            verify(&accepted)
                .unwrap_err()
                .to_string()
                .contains("differs from precommit pin")
        );
        // Each tampered report is refused even when a precommit pins its exact bytes.
        type Tamper = fn(&mut Value);
        let tampered: [(&str, Tamper); 12] = [
            (
                "flipped",
                (|value| {
                    value["findings_by_class"]["mismatch"]["cleared"] = json!(1);
                    value["findings_by_class"]["mismatch"]["blocking"] = json!(1);
                    value["findings_resolved_as_auditor_error"] = json!(2);
                    value["findings_resolved_by_different_model_match"] = json!(1);
                    value["findings_blocking"] = json!(1);
                    value["passed"] = json!(false);
                }),
            ),
            (
                "flipped-verdict-kept",
                (|value| {
                    value["findings_by_class"]["mismatch"]["cleared"] = json!(1);
                    value["findings_by_class"]["mismatch"]["blocking"] = json!(1);
                    value["findings_resolved_as_auditor_error"] = json!(2);
                    value["findings_resolved_by_different_model_match"] = json!(1);
                }),
            ),
            (
                "eleven",
                (|value| {
                    value["companies"] = json!(11);
                    value["companies_matched_on_first_registered_session"] = json!(10);
                }),
            ),
            (
                "never-clearable",
                (|value| value["findings_never_clearable"] = json!(1)),
            ),
            (
                "corroborated",
                (|value| value["findings_corroborated_disagreement"] = json!(1)),
            ),
            (
                "integrity-cleared",
                (|value| {
                    value["findings_by_class"]["mismatch"]["cleared"] = json!(1);
                    value["findings_by_class"]["receipt_unverified"]["cleared"] = json!(1);
                }),
            ),
            (
                "model-split",
                (|value| value["findings_resolved_by_same_model_match"] = json!(2)),
            ),
            (
                "requested-only",
                (|value| value["findings_resolved_on_requested_model_only"] = json!(3)),
            ),
            (
                "first-session",
                (|value| value["companies_matched_on_first_registered_session"] = json!(12)),
            ),
            (
                "unpinned-rulings",
                (|value| value["adjudication_sha256"] = Value::Null),
            ),
            ("fewer-rulings", (|value| value["adjudications"] = json!(2))),
            (
                "unclassified",
                (|value| {
                    value.as_object_mut().unwrap().remove("findings_by_class");
                }),
            ),
        ];
        for (name, edit) in tampered {
            let bytes = adjudicated_dev_comparison(&lab, &record, &edit);
            assert!(verify(&pinned(name, &bytes)).is_err(), "{name}");
        }
        // The same checks hold at each sealing boundary after reexecution.
        let report: Value =
            serde_json::from_slice(&adjudicated_dev_comparison(&lab, &record, &|_| {})).unwrap();
        require_corroborated_derivation(&report).unwrap();
        let mut blocking = report.clone();
        blocking["findings_by_class"]["no_lock"]["blocking"] = json!(1);
        assert!(require_corroborated_derivation(&blocking).is_err());
    }

    #[test]
    fn schema_v6_ranked_dev_recheck_requires_current_conditional_roster_spec_and_driver() {
        let lab = Lab::new();
        let published = Published::new(&lab);
        let mut record = read_precommit(&published.record, &published.pin).unwrap();
        record.schema = PRECOMMIT_SCHEMA_V6.into();
        record.tiers.v6_lite.clean_room_comparison_sha256 = None;
        record.tiers.v6_deep.clean_room_comparison_sha256 = None;
        let roster = companies::load_dev_companies().unwrap().len();
        assert_eq!(roster, 12);
        // Pin each comparison in its own schema-v6 record so only the content differs.
        let verify = |name: &str, dev_bytes: &[u8]| {
            let mut pinned = record.clone();
            let dev = lab.put(&format!("{name}-dev-comparison.json"), dev_bytes);
            pinned.dev_clean_room_comparison_sha256 = Some(protocol::digest(dev_bytes));
            let bytes = pinned.canonical_bytes().unwrap();
            let path = lab.put(&format!("{name}-precommit.json"), &bytes);
            verify_ranked_clean_rooms(
                &lab.root,
                &path,
                &protocol::digest(&bytes),
                &dev,
                None,
                None,
            )
        };
        verify(
            "current",
            &conditional_dev_comparison(&lab, &record, &|_| {}),
        )
        .unwrap();
        // Eleven companies: every count is self-consistent, but the roster is incomplete.
        let eleven = conditional_dev_comparison(&lab, &record, &|value| {
            for field in [
                "companies",
                "sessions",
                "sessions_locked",
                "locks_reproduced_from_session_journals",
                "sessions_verified_endpoint",
                "sessions_matching_endpoint",
                "sessions_matching_live",
                "sessions_matching_outright",
            ] {
                value[field] = json!(roster - 1);
            }
        });
        require_passing_clean_room(&eleven).unwrap();
        assert!(verify("eleven", &eleven).is_err());
        // A legacy-format passing comparison never stands in for conditional-v3.
        let legacy = lab.dev_comparison(&|_| {});
        require_passing_clean_room(&legacy).unwrap();
        assert!(verify("legacy", &legacy).is_err());
        // The report must carry the precommitted spec digest.
        let wrong_spec = conditional_dev_comparison(&lab, &record, &|value| {
            value["conditional_pins"]["spec_sha256"] = json!("4".repeat(64));
        });
        require_passing_clean_room(&wrong_spec).unwrap();
        assert!(verify("wrong-spec", &wrong_spec).is_err());
        // The report must carry the precommitted driver digest.
        let wrong_driver = conditional_dev_comparison(&lab, &record, &|value| {
            value["conditional_pins"]["binary_sha256"] = json!("5".repeat(64));
        });
        assert!(verify("wrong-driver", &wrong_driver).is_err());
        assert!(
            require_current_dev_conditional_comparison(
                &wrong_driver,
                &record.spec_sha256,
                &record.driver_sha256
            )
            .is_err()
        );
        for bytes in [&eleven, &legacy, &wrong_spec] {
            assert!(
                require_current_dev_conditional_comparison(
                    bytes,
                    &record.spec_sha256,
                    &record.driver_sha256
                )
                .is_err()
            );
        }
        // Historical schema-v5 records keep their original Dev recheck.
        let mut historical = record.clone();
        historical.schema = PRECOMMIT_SCHEMA_V5.into();
        historical.tiers = read_precommit(&published.record, &published.pin)
            .unwrap()
            .tiers;
        historical.dev_clean_room_comparison_sha256 = Some(protocol::digest(&legacy));
        let bytes = historical.canonical_bytes().unwrap();
        let path = lab.put("historical-v5-precommit.json", &bytes);
        let dev = lab.put("historical-v5-dev-comparison.json", &legacy);
        verify_ranked_clean_rooms(
            &lab.root,
            &path,
            &protocol::digest(&bytes),
            &dev,
            Some(&lab.at("v6_lite-comparison.json")),
            Some(&lab.at("v6_deep-comparison.json")),
        )
        .unwrap();
    }

    #[test]
    fn prospective_replay_v2_manifest_accepts_only_a_public_dev_corpus() {
        let mut input = json!({
            "schema": "identitybench.v6.prospective-audit-replay.v2",
            "registry": "registry.jsonl",
            "custody": "custody.json",
            "custody_sha256": "pin",
            "dev": {"sessions": "sessions", "locks": "locks", "comparison": "comparison.json"}
        });
        assert!(serde_json::from_value::<ProspectiveAuditInputs>(input.clone()).is_ok());
        input["lite"] = input["dev"].clone();
        assert!(serde_json::from_value::<ProspectiveAuditInputs>(input.clone()).is_err());
        input.as_object_mut().unwrap().remove("lite");
        input["dev"]["pack"] = json!("private-audit-pack.json");
        assert!(serde_json::from_value::<ProspectiveAuditInputs>(input).is_err());
    }

    #[test]
    fn ranked_publication_rechecks_all_pinned_comparisons() {
        let lab = Lab::new();
        let ledger = lab.at("strict-ledger.jsonl");
        let (path, pin) = lab
            .precommitted(lab.precommit_args(false, Some(&ledger)))
            .unwrap();
        let verify = |path: &Path, pin: &str| {
            verify_ranked_clean_rooms(
                &lab.root,
                path,
                pin,
                &lab.at("v6_dev-comparison.json"),
                Some(&lab.at("v6_lite-comparison.json")),
                Some(&lab.at("v6_deep-comparison.json")),
            )
        };
        verify(&path, &pin).unwrap();
        for tier in ["v6_dev", "v6_lite", "v6_deep"] {
            let comparison_path = lab.at(&format!("{tier}-comparison.json"));
            let original = fs::read(&comparison_path).unwrap();
            let mut comparison: Value = serde_json::from_slice(&original).unwrap();
            comparison["passed"] = json!(false);
            let bad = serde_json::to_vec(&comparison).unwrap();
            fs::write(&comparison_path, &bad).unwrap();
            assert!(
                verify(&path, &pin)
                    .unwrap_err()
                    .to_string()
                    .contains("differs from precommit pin")
            );
            // Even a historical precommit that actually pinned the failed bytes is refused.
            let mut record = read_precommit(&path, &pin).unwrap();
            match tier {
                "v6_dev" => record.dev_clean_room_comparison_sha256 = Some(protocol::digest(&bad)),
                "v6_lite" => {
                    record.tiers.v6_lite.clean_room_comparison_sha256 = Some(protocol::digest(&bad))
                }
                _ => {
                    record.tiers.v6_deep.clean_room_comparison_sha256 = Some(protocol::digest(&bad))
                }
            }
            let bytes = record.canonical_bytes().unwrap();
            let altered = lab.put(&format!("{tier}-old-precommit.json"), &bytes);
            assert!(
                verify(&altered, &protocol::digest(&bytes))
                    .unwrap_err()
                    .to_string()
                    .contains("clean-room attestation must pass")
            );
            fs::write(&comparison_path, original).unwrap();
        }
    }

    #[test]
    fn each_corpus_must_pass_before_sealing_precommit() {
        for tier in ["v6_lite", "v6_deep", "v6_dev"] {
            let lab = Lab::new();
            let bytes = if tier == "v6_dev" {
                lab.dev_comparison(&|value| value["passed"] = json!(false))
            } else {
                lab.comparison(&lab.pin(&format!("{tier}-audit-pack.json")), &|value| {
                    value["passed"] = json!(false);
                })
            };
            lab.put(&format!("{tier}-comparison.json"), &bytes);
            let ledger = lab.at("failed-ledger.jsonl");
            let error = lab
                .precommitted(lab.precommit_args(false, Some(&ledger)))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("clean-room attestation must pass"),
                "{tier}: {error}"
            );
        }
    }

    /// Failed comparisons remain available as rehearsal disclosures but cannot certify a seal.
    #[test]
    fn a_failed_clean_room_verdict_blocks_sealing_but_remains_disclosed_in_rehearsal() {
        let lab = Lab::new();
        // The first measured public Dev comparison: 12 sessions locked, none outright.
        lab.put(
            "v6_dev-comparison.json",
            &lab.dev_comparison(&|value| {
                for (field, number) in [
                    ("sessions_matching_outright", 0),
                    ("companies_without_an_outright_boundary_match", 12),
                    ("keys_compared", 1704),
                    ("keys_matched", 1526),
                    ("keys_mismatched", 177),
                    ("keys_missing", 1),
                    ("findings_blocking", 365),
                ] {
                    value[field] = json!(number);
                }
                value["passed"] = json!(false);
            }),
        );
        let lite_corpus = lab.pin("v6_lite-audit-pack.json");
        lab.put(
            "v6_lite-comparison.json",
            &lab.comparison(&lite_corpus, &|value| {
                value["passed"] = json!(false);
                value["companies_without_an_outright_boundary_match"] = json!(3);
                value["sessions_matching_outright"] = json!(21);
                value["findings_blocking"] = json!(7);
            }),
        );
        let ledger = lab.at("failed-verdict-ledger.jsonl");
        let error = lab
            .precommitted(lab.precommit_args(false, Some(&ledger)))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("clean-room attestation must pass"),
            "{error}"
        );

        // A rehearsal over the same comparisons builds, disclosing the verdict.
        let (record_path, pin) = lab.precommitted(lab.precommit_args(true, None)).unwrap();
        let materialized = lab.materialized(&record_path, &pin);
        lab.fresh("build");
        let mut args = lab.build_args("v6_lite", &record_path, &pin, &materialized);
        args.rehearsal = true;
        let coverage_out = args.coverage_out.clone();
        let (report, code) = build(
            &lab.root,
            &lab.exe,
            args,
            None,
            receipts,
            matrix::tests::replayed,
        )
        .unwrap();
        assert_eq!(code, 0, "{report}");
        let coverage: Value = serde_json::from_slice(&fs::read(&coverage_out).unwrap()).unwrap();
        assert_eq!(coverage["clean_room"], "performed");
        assert_eq!(
            coverage["clean_room_attestation_sha256"],
            lab.pin("v6_lite-comparison.json")
        );
        let disclosure = &coverage["clean_room_disclosure"];
        assert_eq!(disclosure["scope"], "disclosure");
        assert_eq!(disclosure["passed"], false);
        assert_eq!(disclosure["companies"], 24);
        assert_eq!(
            disclosure["companies_without_an_outright_boundary_match"],
            3
        );
        assert_eq!(disclosure["findings_blocking"], 7);
        assert_eq!(disclosure["sessions_without_lock"], 0);
        assert_eq!(disclosure["sessions_malformed"], 0);
        assert!(
            !coverage["unmet"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["witness"] == "clean_room_audit")
        );
    }

    /// A Dev registry of `(company index, transport, locked)` registrations, and a
    /// comparison whose counts agree with it, `malformed` of its locks unparsed.
    fn dev_coverage(
        registrations: &[(usize, &str, bool)],
        malformed: usize,
        edit: &dyn Fn(&mut Value),
    ) -> Result<()> {
        use ib_v6::audit::{AuditorTuple, Registry, RegistryEvent};
        let dev = companies::load_dev_companies().unwrap();
        let roster = company_digests(&dev).unwrap();
        let mut bytes = Vec::new();
        let (line, _) = Registry::parse(&bytes)
            .unwrap()
            .next(RegistryEvent::opening())
            .unwrap();
        bytes.extend_from_slice(line.as_bytes());
        for (index, transport, lock) in registrations {
            let company = &dev[*index];
            let event = RegistryEvent::Register {
                corpus: ib_v6::audit::DEV_CORPUS.into(),
                company: company.id.clone(),
                company_sha256: roster[&company.id].clone(),
                auditor: AuditorTuple {
                    vendor: "openai".into(),
                    cli: "codex_cli".into(),
                    model: "auditor-model".into(),
                    effort: "high".into(),
                },
                designer_vendors: ib_v6::audit::DESIGNER_VENDORS
                    .iter()
                    .map(|v| (*v).to_owned())
                    .collect(),
                transport: (*transport).into(),
            };
            if *lock {
                append_locked(&mut bytes, event);
            } else {
                let (line, _) = Registry::parse(&bytes).unwrap().next(event).unwrap();
                bytes.extend_from_slice(line.as_bytes());
            }
        }
        let registry = Registry::parse(&bytes).unwrap();
        let count = |f: &dyn Fn(&(usize, &str, bool)) -> bool| {
            registrations.iter().filter(|r| f(r)).count()
        };
        let locked = count(&|r| r.2);
        let boundary = count(&|r| r.2 && r.1 == "process_boundary");
        let scripted = count(&|r| r.1 == "scripted");
        let sessions = registrations.len();
        let mut comparison = json!({"kind":"audit_comparison","corpus":"v6_dev","passed":false,
            "companies":dev.len(),"companies_without_an_outright_boundary_match":dev.len(),
            "sessions":sessions,"registry_entries":registry.len(),"sessions_of_other_corpora":0,
            "sessions_locked":locked - malformed,"sessions_malformed":malformed,
            "locks_reproduced_from_session_journals":locked,
            "sessions_without_lock":sessions - locked,
            "boundary_sessions_verified_from_process_receipts":boundary,
            "scripted_sessions":{"count":scripted,
                "label":"scripted_rehearsal_not_determinacy_evidence"}});
        edit(&mut comparison);
        covers_registered_sessions(
            &serde_json::to_vec(&comparison).unwrap(),
            &registry,
            ib_v6::audit::DEV_CORPUS,
            &roster,
        )
    }

    /// Owner ruling 2026-12-06: abandoned (registered, never locked) and malformed sessions
    /// are disclosed counts. Every company still needs a locked process-boundary session
    /// verified from its process receipts; scripted sessions never count, and every count
    /// must agree with the registry.
    #[test]
    fn abandoned_and_malformed_sessions_are_disclosed_but_every_company_needs_a_boundary_lock() {
        let all: Vec<(usize, &str, bool)> = (0..12)
            .map(|index| (index, "process_boundary", true))
            .collect();
        let with = |extra: &[(usize, &'static str, bool)]| {
            let mut registrations = all.clone();
            registrations.extend_from_slice(extra);
            registrations
        };
        let replaced = |index: usize, transport: &'static str, lock: bool| {
            let mut registrations = all.clone();
            registrations[index] = (index, transport, lock);
            registrations
        };
        let error = |result: Result<()>| result.unwrap_err().to_string();
        dev_coverage(&all, 0, &|_| {}).unwrap();
        // An abandoned retry beside a locked boundary session is accepted and counted.
        dev_coverage(&with(&[(0, "process_boundary", false)]), 0, &|_| {}).unwrap();
        // An abandoned first attempt followed by a locked retry is accepted too.
        let mut retried = replaced(3, "process_boundary", false);
        retried.push((3, "process_boundary", true));
        dev_coverage(&retried, 0, &|_| {}).unwrap();
        // A company whose only registration is abandoned, or only scripted, is refused.
        for (name, registrations) in [
            ("abandoned-only", replaced(5, "process_boundary", false)),
            ("scripted-only", replaced(5, "scripted", true)),
            (
                "scripted-retry-only",
                with(&[(5, "scripted", true)])
                    .into_iter()
                    .enumerate()
                    .filter(|(position, _)| *position != 5)
                    .map(|(_, registration)| registration)
                    .collect(),
            ),
        ] {
            let message = error(dev_coverage(&registrations, 0, &|_| {}));
            assert!(
                message.contains("no locked process-boundary session verified"),
                "{name}: {message}"
            );
        }
        let message = error(dev_coverage(
            &(0..12)
                .map(|index| (index, "scripted", true))
                .collect::<Vec<_>>(),
            0,
            &|_| {},
        ));
        assert!(message.contains("no locked process-boundary session verified"));
        // Counts that disagree with the registry are refused.
        let abandoned = with(&[(0, "process_boundary", false)]);
        for (name, field, value) in [
            ("unlock-hidden", "sessions_without_lock", json!(0)),
            ("locked-overstated", "sessions_locked", json!(13)),
            (
                "unreproduced",
                "locks_reproduced_from_session_journals",
                json!(11),
            ),
            (
                "unverified",
                "boundary_sessions_verified_from_process_receipts",
                json!(11),
            ),
            ("malformed-unbalanced", "sessions_malformed", json!(1)),
            ("malformed-missing", "sessions_malformed", Value::Null),
        ] {
            let message = error(dev_coverage(&abandoned, 0, &|comparison| {
                comparison[field] = value.clone()
            }));
            assert!(
                message.contains("lock counts differ from the registry"),
                "{name}: {message}"
            );
        }
        // Malformed locks are a disclosed count: a company whose only locked session is
        // malformed still counts as covered, whatever the count, while it balances.
        dev_coverage(&all, 1, &|_| {}).unwrap();
        dev_coverage(&all, 12, &|_| {}).unwrap();
        let doubled: Vec<_> = all.iter().chain(all.iter()).copied().collect();
        dev_coverage(&doubled, 2, &|_| {}).unwrap();
    }

    /// The v6.0 seal: a rehearsal-mode precommit drawn on the fixed public round, built from
    /// the ranked replay summary alone (no coverage matrix, proof panel or clean room) and
    /// a historical signed fixture verifies against its published inputs and can be replayed.
    /// A tampered pack, summary, coverage record or signature is refused.
    #[test]
    fn a_signed_replay_only_rehearsal_mode_seal_verifies_and_is_admitted() {
        use super::super::ranked::{SealPins, load_seal, sealed_companies};
        let lab = Lab::new();
        let mut args = lab.precommit_args(true, None);
        args.lite_clean_room_comparison = None;
        args.deep_clean_room_comparison = None;
        args.dev_clean_room_comparison = None;
        args.audit_session_registry = None;
        let (record_path, pin) = lab.precommitted(args).unwrap();
        let record = read_precommit(&record_path, &pin).unwrap();
        assert!(!record.sealing);
        let materialized = lab.materialized(&record_path, &pin);
        let build_with = |edit: &dyn Fn(&mut BuildArgs)| {
            lab.fresh("build");
            let mut args = lab.build_args("v6_lite", &record_path, &pin, &materialized);
            args.rehearsal = true;
            args.clean_room_attestation = None;
            args.coverage_matrix = None;
            args.receipts.proof_panel_evidence = None;
            args.receipts.proof_panel_evidence_sha256 = None;
            args.receipts.reexecution_receipt = None;
            args.receipts.reexecution_receipt_sha256 = None;
            args.private_key_file = Some(lab.at("operator-key"));
            edit(&mut args);
            let outputs = (args.out.clone(), args.coverage_out.clone());
            let built = build(
                &lab.root,
                &lab.exe,
                args,
                None,
                receipts,
                matrix::tests::replayed,
            );
            (built, outputs)
        };
        // A coverage matrix without its proof-panel evidence is refused.
        let (refused, _) = build_with(&|args| {
            args.coverage_matrix = Some(lab.at("v6_lite-matrix.json"));
        });
        assert!(refused.is_err());
        // The replay summary is pinned: another digest is refused.
        let (refused, _) = build_with(&|args| args.audit_summary_sha256 = "0".repeat(64));
        assert!(refused.is_err());

        let (built, (seal_path, coverage_path)) = build_with(&|_| {});
        let (report, code) = built.unwrap();
        assert_eq!(code, 0, "{report}");
        assert_eq!(report["artifact"], "rehearsal_seal");
        assert_eq!(report["signed"], false);
        // Reconstruct a historical signed rehearsal fixture directly; new build never signs it.
        let rehearsal: Value = read_json(&seal_path, "rehearsal").unwrap();
        let mut payload = rehearsal["payload"].clone();
        payload["precommit_receipt_sha256"] = json!("0".repeat(64));
        let payload: SealPayload = serde_json::from_value(payload).unwrap();
        let signed = attestation::sign_seal(payload, &lab.at("operator-key")).unwrap();
        let seal_path = lab.put(
            "historical-signed-rehearsal.json",
            &pretty(&signed).unwrap(),
        );
        assert_eq!(signed.payload.precommit_receipt_sha256, "0".repeat(64));
        let coverage: Value = serde_json::from_slice(&fs::read(&coverage_path).unwrap()).unwrap();
        assert_eq!(coverage["sealing"], false);
        assert_eq!(coverage["coverage_matrix_sha256"], Value::Null);
        assert_eq!(coverage["proof_panel_evidence_sha256"], Value::Null);
        assert_eq!(coverage["direct_obligations"], Value::Null);
        assert_eq!(coverage["clean_room_attestation_sha256"], Value::Null);

        let public_key = attestation::operator_public_key(&lab.at("operator-key")).unwrap();
        let payload_sha256 =
            attestation::payload_sha256(&attestation::canonical_seal(&signed.payload).unwrap());
        let publication = Lab::no_publication();
        let beacon_record = lab.at("round-1000.json");
        let verify = |seal: &Path, coverage: &Path| {
            verify_public(
                &lab.root,
                &PublicSeal {
                    seal,
                    public_key: &public_key,
                    tier: "v6_lite",
                    payload_sha256: &payload_sha256,
                    precommit: &record_path,
                    precommit_sha256: &pin,
                    beacon_record: &beacon_record,
                    coverage,
                    publication: &publication,
                },
                None,
            )
        };
        let verified = verify(&seal_path, &coverage_path).unwrap();
        assert_eq!(verified["signature_valid"], true);
        assert_eq!(verified["sealing"], false);
        assert_eq!(verified["direct_obligations"]["status"], "not_assessed");

        // Historical preview: the same seal, expectations, key and coverage remain loadable.
        let expectations = lab.put(
            "replay-only-expectations.json",
            &serde_json::to_vec(&SealExpectations {
                tier: "v6_lite".into(),
                scoring_revision: record.scoring_revision.clone(),
                payload_sha256: payload_sha256.clone(),
                precommit_sha256: pin.clone(),
                beacon_sha256: signed.payload.beacon_sha256.clone(),
            })
            .unwrap(),
        );
        let key_file = lab.put("replay-only-operator.pub", &public_key);
        let pins = |seal: &Path, coverage: &Path, pack: &Path| SealPins {
            seal: seal.to_path_buf(),
            seal_coverage: Some(coverage.to_path_buf()),
            seal_public_key_file: key_file.clone(),
            expectations: expectations.clone(),
            operator_pack: pack.to_path_buf(),
        };
        let pack = materialized.join("pack").join("v6_lite.json");
        let good = pins(&seal_path, &coverage_path, &pack);
        let (_, loaded) = load_seal(&lab.root, &good).unwrap();
        sealed_companies(&lab.root, &good, &loaded).unwrap();

        // Tampering: the pack, the coverage record and the signature are each refused.
        let mut pack_bytes = fs::read(&pack).unwrap();
        let last = pack_bytes.iter().rposition(|byte| *byte == b'}').unwrap();
        pack_bytes.insert(last, b' ');
        let tampered_pack = lab.put("replay-only-tampered-pack.json", &pack_bytes);
        assert!(
            sealed_companies(
                &lab.root,
                &pins(&seal_path, &coverage_path, &tampered_pack),
                &loaded
            )
            .is_err()
        );
        let mut edited = coverage.clone();
        edited["sealing"] = json!(true);
        let tampered_coverage = lab.put(
            "replay-only-tampered-coverage.json",
            &pretty(&edited).unwrap(),
        );
        assert!(verify(&seal_path, &tampered_coverage).is_err());
        assert!(load_seal(&lab.root, &pins(&seal_path, &tampered_coverage, &pack)).is_err());
        let mut forged: Value = serde_json::from_slice(&fs::read(&seal_path).unwrap()).unwrap();
        let signature = forged["signature_hex"].as_str().unwrap().to_owned();
        let flipped = if signature.starts_with('0') { "1" } else { "0" };
        forged["signature_hex"] = json!(format!("{flipped}{}", &signature[1..]));
        let forged_path = lab.put(
            "replay-only-forged-seal.json",
            &serde_json::to_vec(&forged).unwrap(),
        );
        assert!(verify(&forged_path, &coverage_path).is_err());
        assert!(load_seal(&lab.root, &pins(&forged_path, &coverage_path, &pack)).is_err());
    }

    #[test]
    fn registry_rosters_reject_unknown_or_changed_members_but_allow_retries() {
        use ib_v6::audit::{AuditorTuple, Registry, RegistryEvent};
        let lab = Lab::new();
        let corpora = lab.expected_corpora();
        let base = lab.registry();
        let complete = BTreeSet::from([ib_v6::audit::DEV_CORPUS.to_owned()]);
        validate_registered_corpora(&base, &corpora, &complete).unwrap();

        let dev = companies::load_dev_companies().unwrap();
        let first = dev.first().unwrap();
        let register = |corpus: &str, id: &str, sha256: String| RegistryEvent::Register {
            corpus: corpus.into(),
            company: id.into(),
            company_sha256: sha256,
            auditor: AuditorTuple {
                vendor: "openai".into(),
                cli: "codex_cli".into(),
                model: "auditor-model".into(),
                effort: "high".into(),
            },
            designer_vendors: ib_v6::audit::DESIGNER_VENDORS
                .iter()
                .map(|v| (*v).to_owned())
                .collect(),
            transport: "process_boundary".into(),
        };
        let append = |registry: &Registry, event: RegistryEvent| {
            let (line, _) = registry.next(event).unwrap();
            let mut bytes = fs::read(lab.at("audit-registry.jsonl")).unwrap();
            bytes.extend_from_slice(line.as_bytes());
            Registry::parse(&bytes).unwrap()
        };
        let retry = append(
            &base,
            register(
                ib_v6::audit::DEV_CORPUS,
                &first.id,
                protocol::digest(serde_json::to_vec(first).unwrap()),
            ),
        );
        validate_registered_corpora(&retry, &corpora, &complete).unwrap();

        let unknown = append(
            &base,
            register(
                &protocol::digest("unknown corpus"),
                "unknown",
                protocol::digest("company"),
            ),
        );
        assert!(
            validate_registered_corpora(&unknown, &corpora, &BTreeSet::new())
                .unwrap_err()
                .to_string()
                .contains("unknown corpus")
        );

        let changed = append(
            &base,
            register(
                ib_v6::audit::DEV_CORPUS,
                &first.id,
                protocol::digest("different company bytes"),
            ),
        );
        assert!(
            validate_registered_corpora(&changed, &corpora, &BTreeSet::new())
                .unwrap_err()
                .to_string()
                .contains("company digest differs")
        );

        // Drop the last registration and its lock.
        let mut truncated = fs::read(lab.at("audit-registry.jsonl")).unwrap();
        for _ in 0..2 {
            truncated.pop();
            let start = truncated.iter().rposition(|byte| *byte == b'\n').unwrap() + 1;
            truncated.truncate(start);
        }
        let missing = Registry::parse(&truncated).unwrap();
        assert!(
            validate_registered_corpora(&missing, &corpora, &complete)
                .unwrap_err()
                .to_string()
                .contains("exactly every company")
        );
    }

    #[test]
    fn precommit_links_only_verified_prior_private_corpora_in_append_only_registry() {
        use ib_v6::audit::{AuditorTuple, Registry, RegistryEvent};

        let lab = Lab::new();
        let old_pack_path = lab.at("v6_lite-audit-pack.json");
        let old_pack_bytes = fs::read(&old_pack_path).unwrap();
        let old_pack_sha256 = protocol::digest(&old_pack_bytes);
        let base_sessions = lab.registry().sessions();
        let mut old_registry_bytes = Vec::new();
        let (line, _) = Registry::parse(&old_registry_bytes)
            .unwrap()
            .next(RegistryEvent::opening())
            .unwrap();
        old_registry_bytes.extend_from_slice(line.as_bytes());
        let mut retained_old_sessions = 0;
        for session in base_sessions {
            if session.corpus == old_pack_sha256 {
                if retained_old_sessions == 5 {
                    continue;
                }
                retained_old_sessions += 1;
            }
            let old_corpus = session.corpus == old_pack_sha256;
            let event = RegistryEvent::Register {
                corpus: session.corpus,
                company: session.company,
                company_sha256: session.company_sha256,
                auditor: session.auditor,
                designer_vendors: session.designer_vendors,
                transport: session.transport,
            };
            // The stopped earlier audit never locked its sessions; current ones are locked.
            if old_corpus {
                let (line, _) = Registry::parse(&old_registry_bytes)
                    .unwrap()
                    .next(event)
                    .unwrap();
                old_registry_bytes.extend_from_slice(line.as_bytes());
            } else {
                append_locked(&mut old_registry_bytes, event);
            }
        }
        assert_eq!(retained_old_sessions, 5);
        let old_registry_entries = Registry::parse(&old_registry_bytes).unwrap().len();
        lab.put("audit-registry.jsonl", &old_registry_bytes);
        let old_registry_head = lab.registry().head();
        let old_driver = lab.driver();
        let old_source = lab.manifest_pin.clone();

        let old_custody_bytes = lab.custody(&|_| {});
        lab.put("custody.json", &old_custody_bytes);

        // The earlier audit stopped after five registered members. Its failed comparison
        // reports all 24 expected companies, five sessions and no outright company match.
        // The partial comparison is history only and cannot credit the successor.
        let mut old_comparison: Value =
            serde_json::from_slice(&lab.comparison(&old_pack_sha256, &|_| {})).unwrap();
        old_comparison["companies"] = json!(24);
        old_comparison["sessions"] = json!(5);
        old_comparison["passed"] = json!(false);
        old_comparison["companies_without_an_outright_boundary_match"] = json!(24);
        old_comparison["findings_blocking"] = json!(5);
        let old_comparison_path = lab.put(
            "prior-lite-comparison.json",
            &serde_json::to_vec(&old_comparison).unwrap(),
        );
        let old_custody_path = lab.at("custody.json");
        let old_custody_sha256 = lab.pin("custody.json");
        assert_eq!(old_comparison["sessions_without_lock"], 5);

        // The successor has a changed opaque core ID and an explicitly declared audit-only
        // supplement. Its production claim is present in the full union index.
        let mut changed_core: Value = serde_json::from_slice(&old_pack_bytes).unwrap();
        let old_company: companies::DevCompany =
            serde_json::from_value(changed_core["companies"][0].clone()).unwrap();
        let repaired_id = format!("repaired-{}", old_company.id);
        let repaired_company: companies::DevCompany = serde_json::from_str(
            &serde_json::to_string(&old_company)
                .unwrap()
                .replace(&old_company.id, &repaired_id),
        )
        .unwrap();
        changed_core["companies"][0] = serde_json::to_value(repaired_company).unwrap();
        let mut repaired_pack_value: Value = serde_json::from_slice(&v2_supplement_pack(
            &serde_json::to_vec(&changed_core).unwrap(),
        ))
        .unwrap();
        repaired_pack_value["audit_supplements"][0]["required_productions"] = json!(["fault/a"]);
        let repaired_pack_bytes = serde_json::to_vec(&repaired_pack_value).unwrap();
        let repaired_pack: audit_pack::Pack = serde_json::from_slice(&repaired_pack_bytes).unwrap();
        assert!(audit_pack::structural(&repaired_pack));
        assert_eq!(repaired_pack.audit_company_count(), 25);
        let repaired_pack_path = lab.put("repaired/v6_lite-audit-pack.json", &repaired_pack_bytes);
        let repaired_pack_sha256 = protocol::digest(&repaired_pack_bytes);
        let repaired_index_path = lab.put(
            &format!("repaired/{}", matrix::production_index_name("v6_lite")),
            &serde_json::to_vec(&json!({"schema":matrix::PRODUCTION_INDEX_SCHEMA,"tier":"v6_lite",
                "pack_sha256":repaired_pack_sha256,"companies":vec![PRODUCTIONS; repaired_pack.companies.len()]}))
                .unwrap(),
        );
        let repaired_productions_path = lab.put(
            "repaired/v6_lite-productions.json",
            &serde_json::to_vec(
                &json!({"schema":matrix::PRODUCTIONS_SCHEMA,"tier":"v6_lite",
                "audit_pack_sha256":repaired_pack_sha256,"productions":PRODUCTIONS}),
            )
            .unwrap(),
        );

        // Register every successor member after the old comparison's pinned prefix.
        let mut registry_bytes = fs::read(lab.at("audit-registry.jsonl")).unwrap();
        let designers: Vec<String> = ib_v6::audit::DESIGNER_VENDORS
            .iter()
            .map(|vendor| (*vendor).to_owned())
            .collect();
        for company in &repaired_pack.companies {
            let event = RegistryEvent::Register {
                corpus: repaired_pack_sha256.clone(),
                company: company.id.clone(),
                company_sha256: protocol::digest(serde_json::to_vec(company).unwrap()),
                auditor: AuditorTuple {
                    vendor: "openai".into(),
                    cli: "codex_cli".into(),
                    model: "synthetic-auditor".into(),
                    effort: "high".into(),
                },
                designer_vendors: designers.clone(),
                transport: "process_boundary".into(),
            };
            append_locked(&mut registry_bytes, event);
        }
        // A successor retry after its first registration remains valid.
        let retry_event = RegistryEvent::Register {
            corpus: repaired_pack_sha256.clone(),
            company: repaired_pack.companies[0].id.clone(),
            company_sha256: protocol::digest(
                serde_json::to_vec(&repaired_pack.companies[0]).unwrap(),
            ),
            auditor: AuditorTuple {
                vendor: "openai".into(),
                cli: "codex_cli".into(),
                model: "synthetic-auditor-retry".into(),
                effort: "high".into(),
            },
            designer_vendors: designers.clone(),
            transport: "process_boundary".into(),
        };
        append_locked(&mut registry_bytes, retry_event);
        lab.put("audit-registry.jsonl", &registry_bytes);
        let current_registry = Registry::parse(&registry_bytes).unwrap();
        assert_ne!(current_registry.head(), old_registry_head);
        assert_eq!(
            current_registry.first_registration_position(&repaired_pack_sha256),
            Some(old_registry_entries)
        );

        // The current source and driver are intentionally different. All current summaries,
        // comparisons and custody bind the new pins, while the prior evidence stays bound
        // to its own original pins.
        let (current_source_path, current_source_bytes, current_source_sha256) =
            lab.repaired_snapshot();
        lab.put("driver", b"synthetic repaired driver executable");
        let current_driver = lab.driver();
        lab.put("bundle/source-manifest.json", &current_source_bytes);

        let repaired_lite_summary = summary(
            "v6_lite",
            repaired_pack.audit_company_count(),
            &repaired_pack_sha256,
            &current_source_sha256,
            &current_driver,
            &[],
        );
        let repaired_lite_audit_dir = lab.at("repaired/v6_lite-audit");
        let repaired_lite_summary_path = lab.put(
            "repaired/v6_lite-audit/summary.json",
            &repaired_lite_summary,
        );
        let repaired_deep_summary = summary(
            "v6_deep",
            72,
            &lab.pin("v6_deep-audit-pack.json"),
            &current_source_sha256,
            &current_driver,
            &[],
        );
        let repaired_deep_summary_path =
            lab.put("v6_deep-audit/summary.json", &repaired_deep_summary);
        lab.put("v6_deep-audit-summary.json", &repaired_deep_summary);
        lab.put(
            "v6_lite-comparison.json",
            &lab.comparison(&repaired_pack_sha256, &|comparison| {
                comparison["companies"] = json!(repaired_pack.companies.len());
            }),
        );
        let deep_pin = lab.pin("v6_deep-audit-pack.json");
        lab.put(
            "v6_deep-comparison.json",
            &lab.comparison(&deep_pin, &|_| {}),
        );
        lab.put("v6_dev-comparison.json", &lab.dev_comparison(&|_| {}));

        let mut current_custody: Value =
            serde_json::from_slice(&fs::read(&old_custody_path).unwrap()).unwrap();
        current_custody["source_manifest"] = json!(current_source_path);
        current_custody["source_manifest_sha256"] = json!(current_source_sha256);
        current_custody["driver_sha256"] = json!(current_driver);
        current_custody["audit_session_registry_head"] = json!(current_registry.head());
        current_custody["lite"]["pack"] = json!(repaired_pack_path);
        current_custody["lite"]["pack_sha256"] = json!(repaired_pack_sha256);
        current_custody["lite"]["audit_dir"] = json!(repaired_lite_audit_dir);
        current_custody["lite"]["summary_sha256"] = json!(protocol::digest(&repaired_lite_summary));
        current_custody["lite"]["productions_sha256"] = json!(protocol::digest(
            fs::read(&repaired_productions_path).unwrap()
        ));
        current_custody["lite"]["audit_production_index_sha256"] =
            json!(protocol::digest(fs::read(&repaired_index_path).unwrap()));
        current_custody["deep"]["summary_sha256"] = json!(protocol::digest(&repaired_deep_summary));
        let current_custody_bytes = serde_json::to_vec(&current_custody).unwrap();
        let current_custody_path = lab.put("repaired-custody.json", &current_custody_bytes);
        let current_custody_sha256 = protocol::digest(&current_custody_bytes);
        assert_ne!(old_driver, current_driver);
        assert_ne!(old_source, current_source_sha256);

        let evidence = lab.put(
            "prior-lite-evidence.json",
            &serde_json::to_vec(&json!({
                "schema":PRIOR_AUDIT_EVIDENCE_SCHEMA,
                "pack":old_pack_path,
                "custody":old_custody_path,
                "custody_sha256":old_custody_sha256,
                "productions":lab.at("v6_lite-productions.json"),
                "comparison":old_comparison_path,
                "comparison_sha256":protocol::digest(fs::read(lab.at("prior-lite-comparison.json")).unwrap()),
                "adjudication":null,
                "replaced_by_pack_sha256":repaired_pack_sha256
            }))
            .unwrap(),
        );
        fs::set_permissions(&evidence, fs::Permissions::from_mode(0o600)).unwrap();

        let prepare_args = |with_evidence: bool| {
            let mut args = lab.precommit_args(true, None);
            args.source_manifest = current_source_path.clone();
            args.source_manifest_sha256 = current_source_sha256.clone();
            args.lite_audit_pack = repaired_pack_path.clone();
            args.lite_audit_summary = repaired_lite_summary_path.clone();
            args.lite_productions = repaired_productions_path.clone();
            args.lite_clean_room_comparison = Some(lab.at("v6_lite-comparison.json"));
            args.deep_audit_summary = repaired_deep_summary_path.clone();
            args.deep_clean_room_comparison = Some(lab.at("v6_deep-comparison.json"));
            args.dev_clean_room_comparison = Some(lab.at("v6_dev-comparison.json"));
            args.audit_session_registry = Some(lab.at("audit-registry.jsonl"));
            args.custody = Some(current_custody_path.clone());
            args.custody_sha256 = Some(current_custody_sha256.clone());
            if with_evidence {
                args.prior_audit_evidence.push(evidence.clone());
            }
            args
        };

        // A claimed predecessor comparison that already contains the successor's first
        // registration is not earlier than that successor, even if the successor has later
        // registrations and therefore a longer final prefix.
        let mut overlapping_registry_bytes = Vec::new();
        for line in registry_bytes
            .split_inclusive(|byte| *byte == b'\n')
            .take(old_registry_entries + 1)
        {
            overlapping_registry_bytes.extend_from_slice(line);
        }
        let overlapping_registry = Registry::parse(&overlapping_registry_bytes).unwrap();
        let mut overlapping_comparison = old_comparison.clone();
        overlapping_comparison["registry_head"] = json!(overlapping_registry.head());
        overlapping_comparison["registry_entries"] = json!(overlapping_registry.len());
        overlapping_comparison["sessions_of_other_corpora"] = json!(
            old_comparison["sessions_of_other_corpora"]
                .as_u64()
                .unwrap()
                + 1
        );
        let overlapping_comparison_bytes = serde_json::to_vec(&overlapping_comparison).unwrap();
        let overlapping_comparison_path = lab.put(
            "prior-lite-overlapping-comparison.json",
            &overlapping_comparison_bytes,
        );
        let mut overlapping_custody: Value = serde_json::from_slice(&old_custody_bytes).unwrap();
        overlapping_custody["audit_session_registry_head"] = json!(overlapping_registry.head());
        let overlapping_custody_bytes = serde_json::to_vec(&overlapping_custody).unwrap();
        let overlapping_custody_path = lab.put(
            "prior-lite-overlapping-custody.json",
            &overlapping_custody_bytes,
        );
        let overlapping_evidence_path = lab.put(
            "prior-lite-overlapping-evidence.json",
            &serde_json::to_vec(&json!({
                "schema":PRIOR_AUDIT_EVIDENCE_SCHEMA,
                "pack":old_pack_path,
                "custody":overlapping_custody_path,
                "custody_sha256":protocol::digest(&overlapping_custody_bytes),
                "productions":lab.at("v6_lite-productions.json"),
                "comparison":overlapping_comparison_path,
                "comparison_sha256":protocol::digest(&overlapping_comparison_bytes),
                "adjudication":null,
                "replaced_by_pack_sha256":repaired_pack_sha256
            }))
            .unwrap(),
        );
        fs::set_permissions(
            &overlapping_evidence_path,
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let mut overlapping_args = prepare_args(true);
        overlapping_args.prior_audit_evidence = vec![overlapping_evidence_path];
        let overlap_out = overlapping_args.out.clone();
        let overlap_error = precommit_for_test(
            &lab.root,
            &lab.exe,
            overlapping_args,
            round_time() - 3 * 3600,
        )
        .unwrap_err()
        .to_string();
        assert!(
            overlap_error
                .contains("successor corpus was registered before the prior comparison prefix"),
            "{overlap_error}"
        );
        assert!(!overlap_out.exists());

        let red_args = prepare_args(false);
        let red_out = red_args.out.clone();
        let error = precommit_for_test(&lab.root, &lab.exe, red_args, round_time() - 3 * 3600)
            .unwrap_err()
            .to_string();
        assert!(error.contains("unknown corpus"), "{error}");
        assert!(!red_out.exists());

        // Supplying the old digest-pinned lineage admits the same registry; the old failed
        // comparison is disclosed but does not replace the required current comparisons.
        let green_args = prepare_args(true);
        let path = green_args.out.clone();
        let (report, code) =
            precommit_for_test(&lab.root, &lab.exe, green_args, round_time() - 3 * 3600).unwrap();
        assert_eq!(code, 0);
        let pin = protocol::digest(fs::read(&path).unwrap());
        assert_eq!(report["precommit_sha256"], pin);
        let record = read_precommit(&path, &pin).unwrap();
        let prior = record.prior_audits.as_ref().unwrap();
        assert_eq!(prior.len(), 1);
        assert_eq!(prior[0].pack_sha256, old_pack_sha256);
        assert_eq!(prior[0].replaced_by_pack_sha256, repaired_pack_sha256);
        assert_eq!(prior[0].company_count, 24);
        assert_eq!(prior[0].session_count, 5);
        assert!(!prior[0].comparison_passed);
        assert_eq!(prior[0].driver_sha256, old_driver);
        assert_eq!(prior[0].source_manifest_sha256, old_source);
        let published = fs::read(&path).unwrap();
        let published_text = String::from_utf8(published).unwrap();
        assert!(!published_text.contains("prior-lite-evidence.json"));
        assert!(!published_text.contains("repaired-source"));
        let report_text = serde_json::to_string(&report).unwrap();
        assert!(!report_text.contains("prior-lite-evidence.json"));
        assert!(!report_text.contains("repaired-source"));

        let mut inaccurate_comparison = old_comparison.clone();
        inaccurate_comparison["companies_without_an_outright_boundary_match"] = json!(18);
        let inaccurate_comparison_bytes = serde_json::to_vec(&inaccurate_comparison).unwrap();
        let inaccurate_comparison_path = lab.put(
            "prior-lite-inaccurate-comparison.json",
            &inaccurate_comparison_bytes,
        );
        let mut inaccurate_evidence: Value =
            serde_json::from_slice(&fs::read(&evidence).unwrap()).unwrap();
        inaccurate_evidence["comparison"] = json!(inaccurate_comparison_path);
        inaccurate_evidence["comparison_sha256"] =
            json!(protocol::digest(&inaccurate_comparison_bytes));
        let inaccurate_evidence_path = lab.put(
            "prior-lite-inaccurate-evidence.json",
            &serde_json::to_vec(&inaccurate_evidence).unwrap(),
        );
        fs::set_permissions(&inaccurate_evidence_path, fs::Permissions::from_mode(0o600)).unwrap();
        let error = verify_prior_audit_evidence(
            &lab.root,
            &inaccurate_evidence_path,
            &registry_bytes,
            &current_registry,
        )
        .err()
        .expect("an inaccurate count of missing old members must be refused")
        .to_string();
        assert!(error.contains("counts differ"), "{error}");

        let mut late_registry_bytes = registry_bytes.clone();
        let old_pack: audit_pack::Pack = serde_json::from_slice(&old_pack_bytes).unwrap();
        let company = &old_pack.companies[0];
        let late_retry = RegistryEvent::Register {
            corpus: old_pack_sha256.clone(),
            company: company.id.clone(),
            company_sha256: protocol::digest(serde_json::to_vec(company).unwrap()),
            auditor: AuditorTuple {
                vendor: "openai".into(),
                cli: "codex_cli".into(),
                model: "synthetic-auditor".into(),
                effort: "high".into(),
            },
            designer_vendors: designers,
            transport: "process_boundary".into(),
        };
        let (line, _) = Registry::parse(&late_registry_bytes)
            .unwrap()
            .next(late_retry)
            .unwrap();
        late_registry_bytes.extend_from_slice(line.as_bytes());
        let late_registry = Registry::parse(&late_registry_bytes).unwrap();
        let error =
            verify_prior_audit_evidence(&lab.root, &evidence, &late_registry_bytes, &late_registry)
                .err()
                .expect("a late prior registration must be refused")
                .to_string();
        assert!(
            error.contains("does not account for every registration and lock"),
            "{error}"
        );
    }

    #[test]
    fn materialize_keeps_only_two_identical_runs_of_the_pinned_generator() {
        let lab = Lab::new();
        let (record, pin) = lab.precommitted(lab.precommit_args(true, None)).unwrap();
        let out = lab.materialized(&record, &pin);
        // One copy of the output remains, with a receipt that lists every file.
        let names: BTreeSet<String> = fs::read_dir(&out)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        let expected = [
            "build-receipt.json",
            "pack",
            "run-1.stderr.log",
            "run-1.stdout.log",
            "run-2.stderr.log",
            "run-2.stdout.log",
        ];
        assert_eq!(names, expected.into_iter().map(str::to_owned).collect());
        assert_eq!(
            fs::metadata(&out).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let receipt_path = out.join("build-receipt.json");
        assert_eq!(
            fs::metadata(&receipt_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let receipt: Value = serde_json::from_slice(&fs::read(receipt_path).unwrap()).unwrap();
        assert_eq!(receipt["schema"], BUILD_RECEIPT_SCHEMA);
        assert_eq!(receipt["precommit_sha256"], pin);
        assert_eq!(receipt["round"], ROUND);
        assert_eq!(receipt["runs"], 2);
        assert_eq!(receipt["identical"], true);
        let round: BeaconRecord = serde_json::from_str(ROUND_1000).unwrap();
        assert_eq!(receipt["beacon_sha256"], round.randomness);
        // The receipt pins every contract output, the production indexes included.
        let file = |name: &str| {
            let bytes = fs::read(lab.at(&format!("fixture/{name}"))).unwrap();
            json!({"path":name,"sha256":protocol::digest(&bytes),"bytes":bytes.len()})
        };
        assert_eq!(receipt["files"], json!(GENERATOR_OUTPUTS.map(file)));
        assert_eq!(
            receipt["files"][4]["path"],
            matrix::production_index_name("v6_lite")
        );
        assert_eq!(
            fs::read(out.join("pack/v6_lite.json")).unwrap(),
            lab.packs[0]
        );

        let refused = |edit: &dyn Fn(&mut MaterializeArgs)| {
            let mut args = lab.materialize_args(&record, &pin, true);
            edit(&mut args);
            let out = args.out.clone();
            let error = materialize(&lab.root, args, None).unwrap_err().to_string();
            assert!(!out.join("build-receipt.json").exists() && !out.join("pack").exists());
            (error, out)
        };
        // Output that depends on the run, here its process ID, is not a materialization.
        let unstable = lab.generator("unstable", "echo $$ > \"$5/run-id\"");
        // A generator the precommit does not pin is refused before it runs.
        let (error, out) = refused(&|args| args.draw.generator = unstable.clone());
        assert!(error.contains("differs from the precommit"), "{error}");
        assert!(!out.exists());
        // Rebind the record to each stand-in to exercise the run comparison itself.
        let rebound = |generator: &Path| {
            let mut args = lab.precommit_args(true, None);
            lab.put("bundle/bin/generator", &fs::read(generator).unwrap());
            args.generator_binary = generator.to_owned();
            lab.precommitted(args).unwrap()
        };
        let (unstable_record, unstable_pin) = rebound(&unstable);
        let mut args = lab.materialize_args(&unstable_record, &unstable_pin, true);
        args.draw.generator = unstable.clone();
        let out = args.out.clone();
        let error = materialize(&lab.root, args, None).unwrap_err().to_string();
        assert!(error.contains("two generator runs differ"), "{error}");
        assert!(!out.join("build-receipt.json").exists() && !out.join("pack").exists());
        // A failed draw leaves no pack and no receipt.
        let failing = lab.generator("failing", "exit 3");
        let (failing_record, failing_pin) = rebound(&failing);
        let mut args = lab.materialize_args(&failing_record, &failing_pin, true);
        args.draw.generator = failing.clone();
        let out = args.out.clone();
        let error = materialize(&lab.root, args, None).unwrap_err().to_string();
        assert!(
            error.contains("generator run failed") && error.contains("void"),
            "{error}"
        );
        assert!(!out.join("build-receipt.json").exists() && !out.join("pack").exists());
        assert!(!out.join("run-2.stdout.log").exists());
        // The private generator copy does not outlive the command.
        assert!(out.join("run-1.stdout.log").exists() && !out.join("generator").exists());
        // A generator that writes a link instead of bytes is refused.
        let linking = lab.generator("linking", "/bin/ln -s /etc/hosts \"$5/extra\"");
        let (linking_record, linking_pin) = rebound(&linking);
        let mut args = lab.materialize_args(&linking_record, &linking_pin, true);
        args.draw.generator = linking;
        assert!(materialize(&lab.root, args, None).is_err());
        // The generator contract fixes the output names: an extra or missing file, or a
        // draw ledger that is a copy of a pack under another name, is not a pack.
        for (name, extra) in [
            ("extra", "echo note > \"$5/notes.json\""),
            ("missing", "/bin/rm \"$5/draw-ledger.json\""),
            ("no-index", "/bin/rm \"$5/v6_lite.production-index.json\""),
            (
                "renamed",
                "/bin/mv \"$5/draw-ledger.json\" \"$5/ledger.json\"",
            ),
        ] {
            let generator = lab.generator(name, extra);
            let (record, pin) = rebound(&generator);
            let mut args = lab.materialize_args(&record, &pin, true);
            args.draw.generator = generator;
            let out = args.out.clone();
            let error = materialize(&lab.root, args, None).unwrap_err().to_string();
            assert!(
                error.contains("generator output must be exactly"),
                "{name}: {error}"
            );
            assert!(!out.join("build-receipt.json").exists() && !out.join("pack").exists());
        }
        lab.put(
            "bundle/bin/generator",
            &fs::read(lab.at("generator")).unwrap(),
        );

        let other_key = lab.put("other-key", &[8u8; 32]);
        fs::set_permissions(&other_key, fs::Permissions::from_mode(0o600)).unwrap();
        let (error, out) = refused(&|args| args.draw.key_file = other_key.clone());
        assert!(error.contains("stream key differs"), "{error}");
        assert!(!out.exists());
        fs::set_permissions(lab.at("stream-key"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(refused(&|_| {}).0.contains("owner-only"));
        fs::set_permissions(lab.at("stream-key"), fs::Permissions::from_mode(0o600)).unwrap();
        // The beacon must be the precommitted round, verified.
        assert!(
            refused(&|args| args.draw.beacon_record = lab.at("round-30m.json"))
                .0
                .contains("round")
        );
        let mut forged: BeaconRecord = serde_json::from_str(ROUND_30M).unwrap();
        forged.round = ROUND;
        let forged = lab.put("forged-round.json", &serde_json::to_vec(&forged).unwrap());
        assert!(
            refused(&|args| args.draw.beacon_record = forged.clone())
                .0
                .contains("does not verify")
        );
        assert!(
            refused(&|args| args.precommit_sha256 = "0".repeat(64))
                .0
                .contains("precommit record")
        );
        // The output directory must be new and outside the checkout.
        assert!(
            refused(&|args| args.out = out_of(&lab.root))
                .0
                .contains("outside the checkout")
        );
        let existing = lab.fresh("existing");
        fs::create_dir(&existing).unwrap();
        let mut args = lab.materialize_args(&record, &pin, true);
        args.out = existing;
        assert!(
            materialize(&lab.root, args, None)
                .unwrap_err()
                .to_string()
                .contains("fresh")
        );
    }

    #[test]
    fn materialize_rejects_a_valid_audit_only_v2_pack_as_a_ranked_draw() {
        let lab = Lab::new();
        let (record, pin) = lab.precommitted(lab.precommit_args(true, None)).unwrap();
        let audit_only = v2_supplement_pack(&lab.packs[0]);
        lab.put("fixture/v6_lite.json", &audit_only);
        let args = lab.materialize_args(&record, &pin, true);
        let out = args.out.clone();
        let error = materialize(&lab.root, args, None).unwrap_err().to_string();
        assert!(
            error.contains("strict core-only ranked v6_lite pack"),
            "{error}"
        );
        assert!(!out.join("build-receipt.json").exists());
    }
    fn out_of(root: &Path) -> PathBuf {
        root.join("inside")
    }

    #[test]
    fn precommit_computes_every_digest_and_refuses_unbound_inputs() {
        let lab = Lab::new();
        let ledger = lab.at("ledger.json");
        let (path, pin) = lab
            .precommitted(lab.precommit_args(false, Some(&ledger)))
            .unwrap();
        let record = read_precommit(&path, &pin).unwrap();
        // The file is the canonical encoding, so its digest is the record's identity.
        assert_eq!(fs::read(&path).unwrap(), record.canonical_bytes().unwrap());
        assert_eq!(record.sha256().unwrap(), pin);
        assert_eq!(record.round, ROUND);
        assert_eq!(record.round_unix_time, round_time());
        assert_eq!(record.chain_hash, beacon::QUICKNET.chain_hash);
        assert_eq!(record.source_manifest_sha256, lab.manifest_pin);
        assert_eq!(record.driver_sha256, lab.driver());
        assert_eq!(record.spec_sha256, protocol::digest(SPEC_PATH));
        assert_eq!(record.generator_binary_sha256, lab.pin("generator"));
        assert_eq!(
            record.key_commitment,
            hex::encode(pack::key_commitment(&[7; 32]).unwrap())
        );
        assert!(
            !String::from_utf8(fs::read(&path).unwrap())
                .unwrap()
                .contains(&hex::encode([7u8; 32]))
        );
        for (tier, committed) in [
            ("v6_lite", &record.tiers.v6_lite),
            ("v6_deep", &record.tiers.v6_deep),
        ] {
            assert_eq!(committed.plan_sha256, lab.pin(&format!("{tier}-plan.json")));
            assert_eq!(
                committed.audit_pack_sha256,
                lab.pin(&format!("{tier}-audit-pack.json"))
            );
            assert_eq!(
                committed.audit_summary_sha256,
                lab.pin(&format!("{tier}-audit-summary.json"))
            );
            assert_eq!(
                committed.pack_commitment_sha256,
                record.pack_commitment(tier).unwrap()
            );
            assert_eq!(
                committed.productions_sha256,
                lab.pin(&format!("{tier}-productions.json"))
            );
        }
        assert_eq!(record.audit_session_registry_head, lab.registry().head());
        let listed = load_ledger(&ledger).unwrap();
        assert_eq!(
            listed.entries,
            vec![LedgerEntry::Precommit(
                LedgerPrecommit::of(&record).unwrap()
            )]
        );
        assert_eq!(listed.admit(&record, &[]), Ok(0));

        // A second sealing precommit cannot be listed while the first is live, and
        // the refusal writes neither a record nor a ledger entry.
        let mut second = lab.precommit_args(false, Some(&ledger));
        second.generator_revision = "generator-2".into();
        let second_out = second.out.clone();
        let error = lab.precommitted(second).unwrap_err().to_string();
        assert!(error.contains("still live"), "{error}");
        assert!(!second_out.exists());
        assert_eq!(load_ledger(&ledger).unwrap().entries.len(), 1);
        // The record file is never overwritten.
        let mut again = lab.precommit_args(true, None);
        again.out = path.clone();
        assert!(
            lab.precommitted(again)
                .unwrap_err()
                .to_string()
                .contains("already exists")
        );
        // A sealing record must be listed, and its round must still be in the future.
        let unlisted = lab.precommit_args(false, None);
        assert!(
            lab.precommitted(unlisted)
                .unwrap_err()
                .to_string()
                .contains("public precommit ledger")
        );
        for (now, admitted) in [
            (round_time() - 1, true),
            (round_time(), false),
            (round_time() + 1, false),
            (u64::MAX, false),
        ] {
            let args = lab.precommit_args(false, Some(&lab.fresh("lead-ledger")));
            assert_eq!(
                precommit_for_test(&lab.root, &lab.exe, args, now).is_ok(),
                admitted,
                "{now}"
            );
        }

        let refused = |edit: &dyn Fn(&mut PrecommitArgs)| {
            let mut args = lab.precommit_args(true, None);
            edit(&mut args);
            let out = args.out.clone();
            let error = lab.precommitted(args).unwrap_err().to_string();
            assert!(!out.exists());
            error
        };
        assert!(refused(&|args| args.round = 0).contains("invalid quicknet round"));
        assert!(
            refused(&|args| args.source_manifest_sha256 = "0".repeat(64))
                .contains("digest mismatch")
        );
        assert!(
            refused(&|args| args.scoring_revision = "https://example.test/rev".into())
                .contains("revision")
        );
        assert!(
            refused(&|args| args.lite_plan = lab.at("v6_deep-plan.json")).contains("tier plan")
        );
        assert!(
            refused(&|args| args.deep_audit_summary = lab.at("v6_lite-audit-summary.json"))
                .contains("audit summary")
        );
        assert!(
            refused(&|args| args.lite_audit_pack = lab.at("v6_deep-audit-pack.json"))
                .contains("custody record lists another audit corpus")
        );
        let inside = lab.root.join("stream-key");
        fs::write(&inside, [7u8; 32]).unwrap();
        fs::set_permissions(&inside, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(refused(&|args| args.key_file = inside.clone()).contains("outside the repository"));
        let short = lab.put("short-key", &[7u8; 31]);
        fs::set_permissions(&short, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(refused(&|args| args.key_file = short.clone()).contains("32 bytes"));
        // Custody must be schema v2 and bind exactly these audit corpora, summaries,
        // source snapshot and driver; its production and registry pins are carried over.
        for (name, edit) in [
            (
                "v1",
                (|value: &mut Value| {
                    value["schema"] = json!("identitybench.v6.pre-beacon-custody.v1");
                }) as fn(&mut Value),
            ),
            ("summary", |value| {
                value["lite"]["summary_sha256"] = json!("0".repeat(64));
            }),
            ("corpus", |value| {
                value["deep"]["pack_sha256"] = json!("0".repeat(64));
            }),
            ("driver", |value| {
                value["driver_sha256"] = json!("0".repeat(64))
            }),
        ] {
            let path = lab.put(&format!("custody-{name}.json"), &lab.custody(&edit));
            let pin = lab.pin(&format!("custody-{name}.json"));
            let error = refused(&|args| {
                args.custody = Some(path.clone());
                args.custody_sha256 = Some(pin.clone());
            });
            assert!(error.contains("custody"), "{name}: {error}");
        }
        assert!(
            refused(&|args| args.custody_sha256 = Some("0".repeat(64))).contains("custody record")
        );
        // The bundle is the exact pack bytes: it holds the manifest and the binary,
        // and any byte of it moves the bundle digest and both pack commitments.
        let bundle_of = |edit: &dyn Fn()| {
            edit();
            let (path, pin) = lab.precommitted(lab.precommit_args(true, None)).unwrap();
            read_precommit(&path, &pin).unwrap()
        };
        let base = bundle_of(&|| {});
        let edited = bundle_of(&|| drop(lab.put("bundle/src/main.rs", b"fn main() { }")));
        assert_ne!(base.generator_bundle_sha256, edited.generator_bundle_sha256);
        assert_ne!(
            base.tiers.v6_lite.pack_commitment_sha256,
            edited.tiers.v6_lite.pack_commitment_sha256
        );
        assert_ne!(
            base.tiers.v6_deep.pack_commitment_sha256,
            edited.tiers.v6_deep.pack_commitment_sha256
        );
        let renamed = bundle_of(&|| {
            fs::rename(lab.at("bundle/src/main.rs"), lab.at("bundle/src/lib.rs")).unwrap();
        });
        assert_ne!(
            edited.generator_bundle_sha256,
            renamed.generator_bundle_sha256
        );
        fs::remove_file(lab.at("bundle/bin/generator")).unwrap();
        assert!(refused(&|_| {}).contains("built generator binary"));
        lab.put(
            "bundle/bin/generator",
            &fs::read(lab.at("generator")).unwrap(),
        );
        fs::remove_file(lab.at("bundle/source-manifest.json")).unwrap();
        assert!(refused(&|_| {}).contains("source snapshot manifest"));
        lab.put(
            "bundle/source-manifest.json",
            &fs::read(&lab.manifest).unwrap(),
        );
        std::os::unix::fs::symlink(lab.at("generator"), lab.at("bundle/link")).unwrap();
        assert!(refused(&|_| {}).contains("generator bundle"));
        fs::remove_file(lab.at("bundle/link")).unwrap();

        // The snapshot must pin the spec and every schema and gate source.
        let all: Vec<&str> = custody::AUDIT_SOURCES
            .into_iter()
            .chain(PACK_SCHEMA_SOURCES)
            .chain(super::super::proof_panel::REQUIRED_SOURCES)
            .chain([SPEC_PATH])
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for (missing, reason) in [
            (SPEC_PATH, "does not pin SPEC-v6.md"),
            (PACK_SCHEMA_SOURCES[2], "pack schema source"),
            (custody::AUDIT_SOURCES[3], "required audit source"),
            (
                "crates/ib-v6/src/replay/workforce_suite.rs",
                "every proof-panel source",
            ),
        ] {
            let kept: Vec<&str> = all
                .iter()
                .copied()
                .filter(|path| *path != missing)
                .collect();
            let pin = lab.snapshot(&kept, "");
            lab.put(
                "bundle/source-manifest.json",
                &fs::read(&lab.manifest).unwrap(),
            );
            let mut args = lab.precommit_args(true, None);
            args.source_manifest_sha256 = pin;
            let error = lab.precommitted(args).unwrap_err().to_string();
            assert!(error.contains(reason), "{missing}: {error}");
        }
        // A changed schema source moves the schema digest and nothing else about the spec.
        let pin = lab.snapshot(&all, "v2:");
        lab.put(
            "bundle/source-manifest.json",
            &fs::read(&lab.manifest).unwrap(),
        );
        let mut args = lab.precommit_args(true, None);
        args.source_manifest_sha256 = pin.clone();
        for tier in ["v6_lite", "v6_deep"] {
            let corpus_pin = lab.pin(&format!("{tier}-audit-pack.json"));
            let count = if tier == "v6_lite" { 24 } else { 72 };
            lab.put(
                &format!("{tier}-audit-summary.json"),
                &summary(tier, count, &corpus_pin, &pin, &lab.driver(), &[]),
            );
        }
        lab.put(
            "custody.json",
            &lab.custody(&|value| value["source_manifest_sha256"] = json!(pin)),
        );
        args.custody_sha256 = Some(lab.pin("custody.json"));
        let (path, record_pin) = lab.precommitted(args).unwrap();
        let moved = read_precommit(&path, &record_pin).unwrap();
        assert_ne!(moved.schema_sha256, base.schema_sha256);
        assert_ne!(moved.spec_sha256, base.spec_sha256);
        assert_eq!(
            moved.spec_sha256,
            protocol::digest(format!("v2:{SPEC_PATH}"))
        );
    }

    #[test]
    fn a_voided_precommit_requires_successor_publication_and_synthetic_sealing_fails_closed() {
        let lab = Lab::new();
        let first = Published::new(&lab);
        let ledger = first.ledger.clone();
        let failing = lab.put("failed-gate.json", br#"{"world_size_pass":false}"#);
        let void_args = |out: PathBuf| VoidArgs {
            precommit: first.record.clone(),
            precommit_sha256: first.pin.clone(),
            failing_receipt: failing.clone(),
            ledger: ledger.clone(),
            out,
        };
        let void_out = lab.fresh("void").with_extension("json");
        let (report, _) = void(&lab.root, void_args(void_out.clone())).unwrap();
        assert_eq!(
            report["failing_receipt_sha256"],
            protocol::digest(br#"{"world_size_pass":false}"#)
        );
        let record: VoidRecord = serde_json::from_slice(&fs::read(&void_out).unwrap()).unwrap();
        assert_eq!(record.precommit_sha256, first.pin);
        assert_eq!(record.round, ROUND);
        assert_eq!(
            load_ledger(&ledger).unwrap().entries[1],
            LedgerEntry::Void(record)
        );
        // A precommit is voided once, and the void record is never overwritten.
        assert!(void(&lab.root, void_args(lab.fresh("void"))).is_err());
        assert_eq!(load_ledger(&ledger).unwrap().entries.len(), 2);

        // The voided precommit can no longer be sealed.
        let witness = first.witness();
        let error = build(
            &lab.root,
            &lab.exe,
            first.build_args(&lab, "v6_lite"),
            Some(&witness),
            receipts,
            matrix::tests::replayed,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("precommit is void"), "{error}");
        // Nor drawn again: materialize needs the same publication evidence a seal does.
        let draw_with = |edit: &dyn Fn(&mut MaterializeArgs)| {
            let mut args = lab.materialize_args(&first.record, &first.pin, false);
            args.publication = lab.publication(&ledger, &first.receipt);
            edit(&mut args);
            let out = args.out.clone();
            let error = materialize(&lab.root, args, Some(&witness))
                .unwrap_err()
                .to_string();
            assert!(!out.exists());
            error
        };
        assert!(draw_with(&|_| {}).contains("precommit is void"));
        // A sealing record listed in no ledger, as one kept unpushed would be, is not drawn.
        let unlisted = lab.put(
            "unlisted-ledger.json",
            br#"{"schema":"identitybench.v6.precommit-ledger.v1","entries":[]}"#,
        );
        assert!(
            draw_with(&|args| args.publication.ledger = Some(unlisted.clone()))
                .contains("not in the public ledger")
        );
        assert!(draw_with(&|args| args.publication.ledger = None).contains("ledger is required"));
        assert!(draw_with(&|args| args.rehearsal = true).contains("sealing record"));

        // A successor must name the void and commit a different generator bundle.
        let mut unnamed = lab.precommit_args(false, Some(&ledger));
        unnamed.generator_revision = "generator-2".into();
        assert!(
            lab.precommitted(unnamed)
                .unwrap_err()
                .to_string()
                .contains("supersede exactly")
        );
        let mut same_bundle = lab.precommit_args(false, Some(&ledger));
        same_bundle.supersedes = vec![first.record.clone()];
        let error = lab.precommitted(same_bundle).unwrap_err().to_string();
        assert!(error.contains("different generator bundle"), "{error}");
        assert_eq!(load_ledger(&ledger).unwrap().entries.len(), 2);
        lab.put("bundle/src/main.rs", b"fn main() { /* repaired */ }");
        let mut successor = lab.precommit_args(false, Some(&ledger));
        successor.supersedes = vec![first.record.clone()];
        let (record, pin) = lab.precommitted(successor).unwrap();
        assert_eq!(
            read_precommit(&record, &pin).unwrap().supersedes,
            vec![first.pin.clone()]
        );

        let second = Published::of(
            &lab,
            record,
            pin,
            ledger.clone(),
            vec![first.record.clone()],
        );
        let witness = second.witness();
        // Without the superseded record the ledger text alone is not trusted.
        let error = build(
            &lab.root,
            &lab.exe,
            second.build_args(&lab, "v6_lite"),
            Some(&witness),
            receipts,
            matrix::tests::replayed,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("superseded precommit record is required"),
            "{error}"
        );
        let mut args = second.build_args(&lab, "v6_lite");
        args.publication.superseded = vec![first.record.clone()];
        let (out, coverage_out) = (args.out.clone(), args.coverage_out.clone());
        let error = build(
            &lab.root,
            &lab.exe,
            args,
            Some(&witness),
            receipts,
            matrix::tests::replayed,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("new real seals require current independently targeted evidence"),
            "{error}"
        );
        assert!(!out.exists() && !coverage_out.exists());

        // The publication boundary still counts the void once the successor names it.
        let successor = read_precommit(&second.record, &second.pin).unwrap();
        let mut publication_args = lab.publication(&ledger, &second.receipt);
        publication_args.superseded = vec![first.record.clone()];
        assert_eq!(
            publication(&lab.root, &successor, &publication_args, Some(&witness))
                .unwrap()
                .voided,
            1
        );
        publication_args.superseded.clear();
        assert!(publication(&lab.root, &successor, &publication_args, Some(&witness)).is_err());
    }

    #[test]
    fn the_plan_is_compared_by_position_with_ids_rewritten_to_ordinals() {
        let lab = Lab::new();
        let pack = |edit: &dyn Fn(&mut Value)| -> audit_pack::Pack {
            let mut value: Value = serde_json::from_slice(&lab.packs[0]).unwrap();
            edit(&mut value);
            serde_json::from_value(value).unwrap()
        };
        let plan: PublicTierPlan =
            serde_json::from_slice(&fs::read(lab.at("v6_lite-plan.json")).unwrap()).unwrap();
        assert!(
            plan.companies
                .iter()
                .all(|entry| entry.id.starts_with("plan-"))
        );
        assert!(plan_matches(&plan, &pack(&|_| {})).unwrap());
        // Company IDs are free; composition and order are not.
        assert!(
            plan_matches(
                &plan,
                &pack(&|pack| pack["companies"][3]["name"] = json!("Renamed"))
            )
            .unwrap()
        );
        assert!(
            !plan_matches(
                &plan,
                &pack(&|pack| pack["companies"].as_array_mut().unwrap().swap(0, 1))
            )
            .unwrap()
        );
        assert!(
            !plan_matches(
                &plan,
                &pack(&|pack| pack["companies"][5]["posture"] = json!("greenfield"))
            )
            .unwrap()
        );
        assert!(
            !plan_matches(
                &plan,
                &pack(&|pack| pack["companies"][5]["active_domains"] = json!([1, 2, 4]))
            )
            .unwrap()
        );
        assert!(
            !plan_matches(
                &plan,
                &pack(&|pack| drop(pack["companies"].as_array_mut().unwrap().pop()))
            )
            .unwrap()
        );
        assert!(!plan_matches(&plan, &pack(&|pack| pack["tier"] = json!("v6_deep"))).unwrap());
    }

    #[test]
    fn openssl_timestamp_text_is_parsed_strictly() {
        assert_eq!(parse_openssl_time("Jan  1 00:00:00 1970 GMT"), Some(0));
        assert_eq!(
            parse_openssl_time("Dec  3 23:04:12 2026 GMT"),
            Some(1_796_339_052)
        );
        assert_eq!(
            parse_openssl_time("Mar 10 08:12:00.500 2030 GMT"),
            Some(1_899_360_720)
        );
        for bad in [
            "",
            "Dec  3 23:04:12 2026",
            "Dec  3 23:04:12 2026 UTC",
            "Dec  3 23:04 2026 GMT",
            "Dec 32 23:04:12 2026 GMT",
            "Dez  3 23:04:12 2026 GMT",
            "Dec  3 24:04:12 2026 GMT",
            "Dec  3 23:04:12 2026 GMT extra",
            "Dec -3 23:04:12 2026 GMT",
        ] {
            assert_eq!(parse_openssl_time(bad), None, "{bad}");
        }
    }

    /// A throwaway timestamp authority made with the local `openssl`.
    fn authority(dir: &Path) -> impl Fn(&str) -> Vec<u8> + '_ {
        let openssl = move |args: &[&str]| {
            let output = Command::new("openssl")
                .args(args)
                .current_dir(dir)
                .output()
                .expect("these tests need the openssl command");
            assert!(
                output.status.success(),
                "openssl {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        fs::write(
            dir.join("tsa.cnf"),
            "[ req ]\ndistinguished_name = dn\nprompt = no\n[ dn ]\nCN = identitybench test timestamp authority\n\
             [ ca_ext ]\nbasicConstraints = critical,CA:TRUE\nkeyUsage = critical,keyCertSign\n\
             [ tsa_ext ]\nbasicConstraints = critical,CA:FALSE\nkeyUsage = critical,digitalSignature\n\
             extendedKeyUsage = critical,timeStamping\n[ tsa ]\ndefault_tsa = tsa_config\n[ tsa_config ]\n\
             serial = ./serial\ncrypto_device = builtin\nsigner_cert = ./tsa.pem\ncerts = ./ca.pem\n\
             signer_key = ./tsa.key\nsigner_digest = sha256\ndefault_policy = 1.2.3.4.1\ndigests = sha256\n\
             accuracy = secs:1\nordering = yes\ntsa_name = yes\ness_cert_id_chain = no\n",
        )
        .unwrap();
        fs::write(dir.join("serial"), "01\n").unwrap();
        for name in ["ca", "other-ca"] {
            let (key, cert) = (format!("{name}.key"), format!("{name}.pem"));
            openssl(&[
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-keyout",
                &key,
                "-out",
                &cert,
                "-days",
                "2",
                "-config",
                "tsa.cnf",
                "-extensions",
                "ca_ext",
            ]);
        }
        openssl(&[
            "req", "-newkey", "rsa:2048", "-nodes", "-keyout", "tsa.key", "-out", "tsa.csr",
            "-config", "tsa.cnf",
        ]);
        openssl(&[
            "x509",
            "-req",
            "-in",
            "tsa.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-out",
            "tsa.pem",
            "-days",
            "2",
            "-extfile",
            "tsa.cnf",
            "-extensions",
            "tsa_ext",
        ]);
        move |digest: &str| {
            openssl(&[
                "ts",
                "-query",
                "-digest",
                digest,
                "-sha256",
                "-cert",
                "-no_nonce",
                "-out",
                "request.tsq",
            ]);
            openssl(&[
                "ts",
                "-reply",
                "-config",
                "tsa.cnf",
                "-queryfile",
                "request.tsq",
                "-out",
                "token.tsr",
            ]);
            fs::read(dir.join("token.tsr")).unwrap()
        }
    }
    fn base64(dir: &Path, bytes: &[u8]) -> String {
        fs::write(dir.join("raw"), bytes).unwrap();
        let output = Command::new("openssl")
            .args(["base64", "-A", "-in", "raw"])
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn a_timestamp_token_is_verified_with_openssl_and_must_precede_the_round() {
        let lab = Lab::new();
        let tsa = tempfile::tempdir().unwrap();
        let stamp = authority(tsa.path());
        let published = Published::new(&lab);
        let before = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let token = stamp(&published.pin);
        let after = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let witness = |ca: &str| OpensslTs {
            openssl: "openssl".into(),
            ca: tsa.path().join(ca),
            untrusted: None,
        };
        // The token verifies for the digest it covers and yields the authority's time.
        let time = witness("ca.pem")
            .token_time(&token, &published.pin)
            .unwrap();
        assert!((before..=after).contains(&time), "{before} {time} {after}");
        // Another digest, another authority, altered bytes and non-tokens all fail.
        assert!(
            witness("ca.pem")
                .token_time(&token, &"0".repeat(64))
                .is_err()
        );
        assert!(
            witness("other-ca.pem")
                .token_time(&token, &published.pin)
                .is_err()
        );
        let mut altered = token.clone();
        let last = altered.len() - 1;
        altered[last] ^= 1;
        assert!(
            witness("ca.pem")
                .token_time(&altered, &published.pin)
                .is_err()
        );
        assert!(
            witness("ca.pem")
                .token_time(&TOKEN, &published.pin)
                .is_err()
        );
        assert!(
            witness("missing.pem")
                .token_time(&token, &published.pin)
                .is_err()
        );
        let absent = OpensslTs {
            openssl: tsa.path().join("no-such-openssl"),
            ca: tsa.path().join("ca.pem"),
            untrusted: None,
        };
        assert!(absent.token_time(&token, &published.pin).is_err());

        // A genuine token issued today is later than a round emitted in 2023, so the
        // precommit does not count as published before its round and no seal is built.
        let receipt = PrecommitReceipt {
            schema: PRECOMMIT_RECEIPT_SCHEMA.into(),
            precommit_sha256: published.pin.clone(),
            commit_id: "0123456789abcdef0123456789abcdef01234567".into(),
            push_unix_time: round_time() - 7_000,
            rfc3161_token_base64: base64(tsa.path(), &token),
        };
        let receipt_path = lab.put(
            "stamped-receipt.json",
            &serde_json::to_vec(&receipt).unwrap(),
        );
        let mut args = published.build_args(&lab, "v6_lite");
        args.publication.receipt = Some(receipt_path.clone());
        args.publication.tsa_ca = Some(tsa.path().join("ca.pem"));
        let record = read_precommit(&published.record, &published.pin).unwrap();
        let real = args.publication.witness(&lab.root).unwrap();
        let error = publication(&lab.root, &record, &args.publication, Some(&real))
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("not earlier than the beacon round"),
            "{error}"
        );
        let out = args.out.clone();
        let error = build(
            &lab.root,
            &lab.exe,
            args,
            Some(&real),
            receipts,
            matrix::tests::replayed,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("not earlier than the beacon round"),
            "{error}"
        );
        assert!(!out.exists());
        // With the wrong authority the same receipt fails on the signature instead.
        let mut args = published.build_args(&lab, "v6_lite");
        args.publication.receipt = Some(receipt_path);
        args.publication.tsa_ca = Some(tsa.path().join("other-ca.pem"));
        let wrong = args.publication.witness(&lab.root).unwrap();
        let error = build(
            &lab.root,
            &lab.exe,
            args,
            Some(&wrong),
            receipts,
            matrix::tests::replayed,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("does not verify"), "{error}");
    }

    /// The whole offline chain on the public synthetic Lite pack, with real workbench
    /// activations and replays and no model call or network: `v6 audit-pack` replay, `v6
    /// proof-panel derive` (twice, byte-identical), `v6 proof-panel`, `v6 coverage` on the
    /// audit corpus against its custody-pinned index, a rehearsal `seal precommit` without
    /// clean-room comparisons, `seal materialize` with a stand-in generator, `v6 coverage`
    /// on the drawn pack and `seal build --rehearsal`, which re-verifies the audit and
    /// re-executes the evidence. It ends in a rehearsal-labelled coverage record.
    ///
    /// The precommit needs a Deep audit corpus too; here it is the public synthetic Deep pack
    /// with a structural audit summary (the precommit checks the summary's shape and pins, not
    /// its slots), so only the Lite tier is built. From this exact checkout, freshly build
    /// `cargo build --release --locked -p ib-cli`, then explicitly set `IDENTITYBENCH_TEST_EXE`
    /// to the resulting fresh release binary (respecting `CARGO_TARGET_DIR` if set) and
    /// `IDENTITYBENCH_H2_JAR` before running
    /// `cargo test --release -p ib-cli --bin identitybench offline_chain -- --ignored
    /// --nocapture`. Source and executable hashes do not attest which source produced the
    /// executable; selecting this fresh build is an operator responsibility.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires explicit IDENTITYBENCH_TEST_EXE freshly built from this checkout and IDENTITYBENCH_H2_JAR; real replays take many minutes"]
    async fn the_offline_chain_runs_on_a_public_fixture() {
        use clap::Parser;
        #[derive(Parser)]
        struct Panel {
            #[command(flatten)]
            args: super::super::proof_panel::ProofPanelArgs,
        }
        #[derive(Parser)]
        struct Cover {
            #[command(flatten)]
            args: matrix::CoverageArgs,
        }
        let started = std::time::Instant::now();
        let exe = std::env::var_os("IDENTITYBENCH_TEST_EXE")
            .map(PathBuf::from)
            .expect("set IDENTITYBENCH_TEST_EXE to identitybench freshly built from this checkout");
        let driver = protocol::digest(fs::read(&exe).unwrap());
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let put = |name: &str, bytes: &[u8]| {
            let path = at(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            (path, protocol::digest(bytes))
        };
        let text = |path: &Path| path.to_str().unwrap().to_owned();

        // A source snapshot of every source the gates, the pack schema and the proof panel
        // require, copied from this checkout.
        let sources = offline_chain_source_paths();
        let rows: Vec<Value> = sources
            .iter()
            .map(|path| {
                let bytes = fs::read(checkout.join(path)).unwrap();
                put(&format!("snapshot/{path}"), &bytes);
                json!({"path":path,"sha256":protocol::digest(&bytes)})
            })
            .collect();
        let (manifest, source_pin) = put(
            "snapshot/source-manifest.json",
            &serde_json::to_vec(&json!({"scope":"public_dev_build_snapshot","files":rows}))
                .unwrap(),
        );
        validate_offline_chain_sources(&manifest, &source_pin, &exe, &driver).unwrap();

        // The audit corpora, as the generator's `audit` mode would write them.
        let packs = [false, true].map(|deep| {
            serde_json::to_vec(&audit_pack::fixture::authored_synthetic_pack(deep)).unwrap()
        });
        let (lite_pack, lite_pin) = put("corpus/v6_lite.json", &packs[0]);
        let (deep_pack, deep_pin) = put("corpus/v6_deep.json", &packs[1]);

        // 1. Replay the Lite corpus.
        let (audited, code) = audit_pack::run(
            &checkout,
            &exe,
            &audit_pack::AuditPackArgs {
                pack: lite_pack.clone(),
                expected_sha256: lite_pin.clone(),
                out: at("lite-audit"),
                mode: audit_pack::AuditMode::Replay,
                jobs: 4,
                index: None,
                source_manifest: Some(manifest.clone()),
                source_manifest_sha256: Some(source_pin.clone()),
            },
        )
        .await
        .unwrap();
        assert_eq!(code, 0, "{audited}");
        let summary_pin = protocol::digest(fs::read(at("lite-audit/summary.json")).unwrap());
        eprintln!("audit-pack replay done at {:?}", started.elapsed());

        // 2. Derive the proof-panel evidence twice: the bytes are identical.
        let derive = |out: &str| {
            let argv = [
                "proof-panel",
                "derive",
                "--pack",
                &text(&lite_pack),
                "--pack-sha256",
                &lite_pin,
                "--source-manifest",
                &text(&manifest),
                "--source-manifest-sha256",
                &source_pin,
                "--driver-sha256",
                &driver,
                "--jobs",
                "4",
                "--out",
                &text(&at(out)),
            ];
            super::super::proof_panel::run(&exe, &Panel::try_parse_from(argv).unwrap().args)
                .unwrap()
        };
        let (derived, _) = derive("evidence");
        eprintln!("derive: {derived}");
        eprintln!("derive done at {:?}", started.elapsed());
        let evidence = at("evidence/evidence.json");
        let evidence_pin = protocol::digest(fs::read(&evidence).unwrap());
        let report: Value =
            serde_json::from_slice(&fs::read(at("evidence/derive-report.json")).unwrap()).unwrap();
        let zero = report["summary"]["arms_with_no_company"].clone();
        // `authoritative_import`'s adverse arm is expected to remain uncredited in this
        // fixture's diagnostic report; this is an outcome check, not an operator-table claim.
        eprintln!("arms with no company: {zero}");
        assert!(
            zero.as_array()
                .unwrap()
                .contains(&json!({"witness":"authoritative_import","arm":"adverse"})),
            "{zero}"
        );
        let (again, _) = derive("evidence-again");
        assert_eq!(again["evidence_sha256"], derived["evidence_sha256"]);
        assert_eq!(
            fs::read(&evidence).unwrap(),
            fs::read(at("evidence-again/evidence.json")).unwrap()
        );

        // 3. Re-execute it.
        let argv = [
            "proof-panel",
            "--pack",
            &text(&lite_pack),
            "--pack-sha256",
            &lite_pin,
            "--evidence",
            &text(&evidence),
            "--evidence-sha256",
            &evidence_pin,
            "--source-manifest",
            &text(&manifest),
            "--source-manifest-sha256",
            &source_pin,
            "--driver-sha256",
            &driver,
            "--out",
            &text(&at("panel")),
        ];
        let (panel, panel_code) =
            super::super::proof_panel::run(&exe, &Panel::try_parse_from(argv).unwrap().args)
                .unwrap();
        eprintln!("proof-panel ({panel_code}): {panel}");
        assert_eq!(
            panel_code,
            u8::from(panel["direct_passed"] != true),
            "{panel}"
        );

        // The generator's production indexes beside both corpora, the committed manifests,
        // a structural Deep summary and schema-v3 custody.
        let index = |tier: &str, pin: &str, count: usize| {
            serde_json::to_vec(
                &json!({"schema":matrix::PRODUCTION_INDEX_SCHEMA,"tier":tier,
                "pack_sha256":pin,"companies":vec![PRODUCTIONS; count]}),
            )
            .unwrap()
        };
        let (_, lite_index_pin) = put(
            "corpus/v6_lite.production-index.json",
            &index("v6_lite", &lite_pin, 24),
        );
        let (_, deep_index_pin) = put(
            "corpus/v6_deep.production-index.json",
            &index("v6_deep", &deep_pin, 72),
        );
        let productions = |tier: &str, pin: &str| {
            serde_json::to_vec(&json!({"schema":matrix::PRODUCTIONS_SCHEMA,"tier":tier,
                "audit_pack_sha256":pin,"productions":PRODUCTIONS}))
            .unwrap()
        };
        let (lite_productions, lite_productions_pin) = put(
            "v6_lite-productions.json",
            &productions("v6_lite", &lite_pin),
        );
        let (deep_productions, deep_productions_pin) = put(
            "v6_deep-productions.json",
            &productions("v6_deep", &deep_pin),
        );
        let (deep_summary, deep_summary_pin) = put(
            "deep-audit-summary.json",
            &summary("v6_deep", 72, &deep_pin, &source_pin, &driver, &[]),
        );
        let registry_head = ib_v6::audit::Registry::parse(b"").unwrap().head();
        let (custody_path, custody_pin) = put(
            "custody.json",
            &serde_json::to_vec(&json!({"schema":custody::SCHEMA_V3,
                "custody_kind":"operator_pre_beacon_corpus","source_manifest":manifest,
                "source_manifest_sha256":source_pin,"driver_sha256":driver,
                "audit_session_registry_head":registry_head,
                "lite":{"pack":lite_pack,"pack_sha256":lite_pin,"audit_dir":at("lite-audit"),
                    "summary_sha256":summary_pin,"productions_sha256":lite_productions_pin,
                    "audit_production_index_sha256":lite_index_pin},
                "deep":{"pack":deep_pack,"pack_sha256":deep_pin,"audit_dir":at("deep-audit"),
                    "summary_sha256":deep_summary_pin,"productions_sha256":deep_productions_pin,
                    "audit_production_index_sha256":deep_index_pin}}))
            .unwrap(),
        );

        // 4. Coverage of the audit corpus itself, against its custody-pinned index.
        let cover = |pack: &Path, pack_pin: &str, out: &str, receipt: Option<(&Path, &str)>| {
            let mut argv: Vec<String> = [
                "coverage",
                "--pack",
                &text(pack),
                "--expected-sha256",
                pack_pin,
                "--audit-dir",
                &text(&at("lite-audit")),
                "--summary-sha256",
                &summary_pin,
                "--source-manifest",
                &text(&manifest),
                "--proof-panel-evidence",
                &text(&evidence),
                "--proof-panel-evidence-sha256",
                &evidence_pin,
                "--productions",
                &text(&lite_productions),
                "--productions-sha256",
                &lite_productions_pin,
                "--custody",
                &text(&custody_path),
                "--custody-sha256",
                &custody_pin,
                "--out",
                &text(&at(out)),
            ]
            .map(str::to_owned)
            .to_vec();
            if let Some((receipt, pin)) = receipt {
                argv.extend([
                    "--build-receipt".into(),
                    text(receipt),
                    "--build-receipt-sha256".into(),
                    pin.into(),
                ]);
            }
            matrix::run(&checkout, &exe, &Cover::try_parse_from(argv).unwrap().args).unwrap()
        };
        let (corpus_coverage, _) = cover(&lite_pack, &lite_pin, "corpus-coverage", None);
        eprintln!("audit corpus coverage: {corpus_coverage}");
        let corpus_matrix: Value =
            serde_json::from_slice(&fs::read(at("corpus-coverage/coverage-matrix.json")).unwrap())
                .unwrap();
        assert_eq!(corpus_matrix["productions"]["is_audit_corpus"], true);
        assert_eq!(
            corpus_matrix["productions"]["production_index"],
            "generator_attested"
        );
        // The public synthetic pack leaves declared arms uncredited (see the proof-panel
        // runbook), so its coverage has gaps and every seal built from it stays refused.
        assert_eq!(corpus_matrix["passed"], false);
        assert!(!corpus_matrix["gaps"].as_array().unwrap().is_empty());

        // 5. A rehearsal precommit with no clean-room comparison.
        let plan = |pack: &[u8], tier: &str| {
            let pack: audit_pack::Pack = serde_json::from_slice(pack).unwrap();
            let mut companies = gates::company_inventory(&pack.companies);
            for (ordinal, entry) in companies.iter_mut().enumerate() {
                entry.id = format!("plan-{ordinal}");
            }
            serde_json::to_vec(&PublicTierPlan {
                schema: "identitybench.v6.public-tier-plan.v1".into(),
                tier: tier.into(),
                companies,
            })
            .unwrap()
        };
        let (lite_plan, _) = put("v6_lite-plan.json", &plan(&packs[0], "v6_lite"));
        let (deep_plan, _) = put("v6_deep-plan.json", &plan(&packs[1], "v6_deep"));
        // The stand-in `ranked` generator draws the corpora again as the ranked packs.
        for (name, bytes) in [
            ("draw/v6_lite.json", packs[0].clone()),
            ("draw/v6_deep.json", packs[1].clone()),
            (
                "draw/v6_lite.production-index.json",
                index("v6_lite", &lite_pin, 24),
            ),
            (
                "draw/v6_deep.production-index.json",
                index("v6_deep", &deep_pin, 72),
            ),
            ("draw/draw-ledger.json", br#"{"draws":"stand-in"}"#.to_vec()),
        ] {
            put(name, &bytes);
        }
        let script = format!(
            "#!/bin/sh\nset -eu\n[ \"$#\" = 5 ] && [ \"$1\" = ranked ] || exit 64\n/bin/mkdir \"$5\"\n/bin/cp \"{}/\"*.json \"$5/\"\n",
            at("draw").display()
        );
        let (generator, _) = put("generator", script.as_bytes());
        fs::set_permissions(&generator, fs::Permissions::from_mode(0o700)).unwrap();
        put("bundle/bin/generator", script.as_bytes());
        put("bundle/source-manifest.json", &fs::read(&manifest).unwrap());
        let (key, _) = put("stream-key", &[9u8; 32]);
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
        let (beacon, _) = put("round-1000.json", ROUND_1000.as_bytes());
        let record = at("PRECOMMIT.json");
        let (committed, code) = precommit_for_test(
            &checkout,
            &exe,
            PrecommitArgs {
                out: record.clone(),
                round: ROUND,
                rehearsal: true,
                ledger: None,
                supersedes: vec![],
                release_calibration_input: None,
                owner_calibration_certification: None,
                release_review: None,
                source_manifest: manifest.clone(),
                source_manifest_sha256: source_pin.clone(),
                generator_bundle: at("bundle"),
                generator_binary: generator.clone(),
                key_file: key.clone(),
                lite_plan: lite_plan.clone(),
                lite_audit_pack: lite_pack.clone(),
                lite_audit_summary: at("lite-audit/summary.json"),
                deep_plan,
                deep_audit_pack: deep_pack,
                deep_audit_summary: deep_summary,
                lite_productions: lite_productions.clone(),
                deep_productions,
                lite_clean_room_comparison: None,
                deep_clean_room_comparison: None,
                dev_clean_room_comparison: None,
                dev_direct_evidence: None,
                dev_direct_evidence_sha256: None,
                lite_proof_panel_evidence: None,
                lite_proof_panel_evidence_sha256: None,
                deep_proof_panel_evidence: None,
                deep_proof_panel_evidence_sha256: None,
                audit_session_registry: None,
                prior_audit_evidence: vec![],
                custody: Some(custody_path.clone()),
                custody_sha256: Some(custody_pin.clone()),
                public_kernel_revision: "public-fixture".into(),
                generator_revision: "stand-in".into(),
                replay_revision: "public-fixture".into(),
                reference_tool_revision: "public-fixture".into(),
                scoring_revision: "public-fixture".into(),
                jobs: 4,
                lite_reexecution_receipt: None,
                lite_reexecution_receipt_sha256: None,
                deep_reexecution_receipt: None,
                deep_reexecution_receipt_sha256: None,
            },
            round_time(),
        )
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            committed["clean_room"],
            json!({"v6_lite":"not_performed","v6_deep":"not_performed","v6_dev":"not_performed"})
        );
        let record_pin = protocol::digest(fs::read(&record).unwrap());

        // 6. Materialize with the stand-in generator.
        let materialized = at("materialized");
        let draw = DrawArgs {
            generator: generator.clone(),
            key_file: key.clone(),
            beacon_record: beacon.clone(),
        };
        let (drawn, _) = materialize(
            &checkout,
            MaterializeArgs {
                precommit: record.clone(),
                precommit_sha256: record_pin.clone(),
                rehearsal: true,
                publication: Lab::no_publication(),
                draw: DrawArgs {
                    generator: generator.clone(),
                    key_file: key.clone(),
                    beacon_record: beacon.clone(),
                },
                out: materialized.clone(),
            },
            None,
        )
        .unwrap();
        assert_eq!(drawn["rehearsal"], true);
        let receipt = materialized.join("build-receipt.json");
        let receipt_pin = protocol::digest(fs::read(&receipt).unwrap());

        // 7. Coverage of the drawn Lite pack, against the index its build receipt pins.
        let ranked = materialized.join("pack/v6_lite.json");
        cover(
            &ranked,
            &lite_pin,
            "ranked-coverage",
            Some((&receipt, &receipt_pin)),
        );

        // 8. Build the rehearsal seal: the audit is re-verified slot by slot and the
        // evidence re-executed; the matrix must be the bytes `v6 coverage` wrote.
        let (built, code) = build(
            &checkout,
            &exe,
            BuildArgs {
                tier: "v6_lite".into(),
                precommit: record.clone(),
                precommit_sha256: record_pin.clone(),
                rehearsal: true,
                publication: Lab::no_publication(),
                draw,
                source_manifest: manifest.clone(),
                build_receipt: receipt.clone(),
                redraw_scratch_dir: None,
                plan: lite_plan,
                audit_dir: at("lite-audit"),
                audit_summary_sha256: summary_pin.clone(),
                coverage_matrix: Some(at("ranked-coverage/coverage-matrix.json")),
                receipts: CoverageReceipts {
                    proof_panel_evidence: Some(evidence.clone()),
                    proof_panel_evidence_sha256: Some(evidence_pin.clone()),
                    productions: Some(lite_productions),
                    productions_sha256: Some(lite_productions_pin),
                    custody: Some(custody_path),
                    custody_sha256: Some(custody_pin),
                    reexecution_receipt: None,
                    reexecution_receipt_sha256: None,
                },
                clean_room_attestation: None,
                private_key_file: None,
                coverage_out: at("rehearsal-coverage.json"),
                out: at("rehearsal-seal.json"),
                jobs: 4,
            },
            None,
            custody::verify_tier,
            super::super::proof_panel::reexecute_for_coverage,
        )
        .unwrap();
        eprintln!("build: {built}");
        eprintln!("chain done at {:?}", started.elapsed());
        assert_eq!(code, 0);
        assert_eq!(built["artifact"], "rehearsal_seal");
        assert_eq!(
            (&built["signed"], &built["sealed"]),
            (&json!(false), &json!(false))
        );
        let coverage: Value =
            serde_json::from_slice(&fs::read(at("rehearsal-coverage.json")).unwrap()).unwrap();
        assert_eq!(
            (&coverage["sealing"], &coverage["rehearsal"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(coverage["clean_room"], "not_performed");
        assert_eq!(coverage["production_index"], "generator_attested");
        let unmet = coverage["unmet"].as_array().unwrap();
        assert!(
            unmet
                .iter()
                .any(|row| row["witness"] == "authoritative_import" && row["arm"] == "adverse")
        );
        assert!(unmet.iter().any(|row| row["witness"] == "clean_room_audit"));
        // Keep the diagnostic obligation-gap row aligned with the earlier matrix for this
        // exact pack and evidence. Independent targeting is a disclosure on a private pack;
        // only absent or stale direct evidence is an unmet row.
        let has_obligation_gap = |rows: &[Value]| {
            rows.iter()
                .any(|row| row["witness"] == "proof_panel" && row["arm"] == "obligations")
        };
        assert_eq!(
            has_obligation_gap(unmet),
            has_obligation_gap(corpus_matrix["gaps"].as_array().unwrap()),
            "{unmet:?}"
        );
        assert_eq!(
            coverage["independent_targeting"],
            corpus_matrix["independent_targeting"]
        );
        assert_eq!(
            unmet.iter().any(|row| row["witness"] == "proof_panel"
                && row["spec_line"] == "L377"
                && row["arm"] == "direct_disclosure"),
            coverage["independent_targeting"]["evidence_current"] != true,
            "{unmet:?}"
        );
        // Ruling R-F: obligations flipped only by arm-declaring operators' mutants (or another
        // domain's) are covered and disclosed as `broad_operator`, in the panel result and in
        // the seal coverage record alike.
        let broad: Vec<&Value> = coverage["coverage_disclosures"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == coverage::BROAD_OPERATOR)
            .collect();
        assert_eq!(
            broad,
            panel["obligation_disclosures"]
                .as_array()
                .unwrap()
                .iter()
                .collect::<Vec<_>>()
        );
        assert!(!broad.is_empty());
        eprintln!("rehearsal coverage unmet: {}", coverage["unmet"]);
        eprintln!(
            "rehearsal coverage disclosures: {}",
            coverage["coverage_disclosures"]
        );
    }
}
