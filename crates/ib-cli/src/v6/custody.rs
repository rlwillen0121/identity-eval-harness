//! Offline verification of an independently retained operator commitment.
use anyhow::{Context, Result, ensure};
use clap::Args;
use ib_v6::{
    companies::DevCompany,
    gates::{self, GateStatus, operator::PrecommitRecord},
    protocol,
    replay::ReplayReport,
    scoring,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Args)]
pub struct CustodyArgs {
    /// Independently retained commitment record, outside both pack custody directories.
    #[arg(long)]
    commitment: PathBuf,
    /// SHA-256 obtained from a separate trusted record, not from the commitment file itself.
    #[arg(long)]
    commitment_sha256: String,
    /// Precommit record whose audit, source and driver digests the commitment must equal.
    #[arg(long, requires = "precommit_sha256")]
    precommit: Option<PathBuf>,
    /// SHA-256 of the precommit record, from the public ledger.
    #[arg(long, requires = "precommit")]
    precommit_sha256: Option<String>,
    #[command(flatten)]
    audit: super::audit::CustodyAuditFiles,
    /// Audit slots verified (and unchanged starters re-executed) concurrently; the report
    /// is byte-identical for every value.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=super::proof_panel::MAX_COMPANY_JOBS_ARG))]
    jobs: u8,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Tier {
    pub(super) pack: PathBuf,
    pub(super) pack_sha256: String,
    pub(super) audit_dir: PathBuf,
    pub(super) summary_sha256: String,
    /// Schema v2: digest of this tier's committed reachable-production manifest.
    #[serde(default)]
    pub(super) productions_sha256: Option<String>,
    /// Schema v3: digest of the generator-attested production index written beside this
    /// tier's audit corpus (`{tier}.production-index.json`).
    #[serde(default)]
    pub(super) audit_production_index_sha256: Option<String>,
}
/// What a verified tier audit established, for callers that bind it further.
pub(super) struct TierEvidence {
    pub(super) pack: super::audit_pack::Pack,
    pub(super) summary: Value,
    pub(super) worlds: Vec<gates::WorldSizeReport>,
    pub(super) reachability: Vec<Value>,
    /// Per company in pack order: reference program digest and replay report digest.
    pub(super) oracle: Vec<(String, String)>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Commitment {
    schema: String,
    /// Operator's assertion, not machine proof of production provenance or timing.
    custody_kind: String,
    source_manifest: PathBuf,
    source_manifest_sha256: String,
    driver_sha256: String,
    lite: Tier,
    deep: Tier,
    /// Schema v2: head of the hash-chained clean-room audit session registry.
    #[serde(default)]
    audit_session_registry_head: Option<String>,
}
const SCHEMA_V1: &str = "identitybench.v6.pre-beacon-custody.v1";
const SCHEMA_V2: &str = "identitybench.v6.pre-beacon-custody.v2";
pub(super) const SCHEMA_V3: &str = "identitybench.v6.pre-beacon-custody.v3";
/// The audit pins a custody record binds for one of its corpora; all absent in schema v1.
pub(super) struct AuditCorpus {
    pub(super) tier: &'static str,
    pub(super) pack_sha256: String,
    pub(super) audit_dir: PathBuf,
    pub(super) summary_sha256: String,
    pub(super) source_manifest: PathBuf,
    pub(super) source_manifest_sha256: String,
    pub(super) driver_sha256: String,
    pub(super) productions_sha256: Option<String>,
    pub(super) audit_session_registry_head: Option<String>,
    /// Schema v3: the generator-attested production index beside the audit corpus.
    pub(super) audit_production_index_sha256: Option<String>,
}
impl Commitment {
    /// v2 adds the session-registry head and each tier's production-manifest digest; v3 adds
    /// each audit corpus's production-index digest. v1 carries none of them, and no schema
    /// accepts a partial set.
    fn supported(&self) -> bool {
        let v2 = [
            &self.audit_session_registry_head,
            &self.lite.productions_sha256,
            &self.deep.productions_sha256,
        ];
        let v3 = [
            &self.lite.audit_production_index_sha256,
            &self.deep.audit_production_index_sha256,
        ];
        let digest = |pin: &&Option<String>| {
            pin.as_ref().is_some_and(|pin| {
                pin.len() == 64 && pin.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
        };
        let none = |pin: &&Option<String>| pin.is_none();
        self.custody_kind == "operator_pre_beacon_corpus"
            && match self.schema.as_str() {
                SCHEMA_V1 => v2.iter().all(none) && v3.iter().all(none),
                SCHEMA_V2 => v2.iter().all(digest) && v3.iter().all(none),
                SCHEMA_V3 => v2.iter().all(digest) && v3.iter().all(digest),
                _ => false,
            }
    }
}
/// Whether a pinned custody record lists `pack_sha256` as one of its two audit corpora.
/// Only such a pack may be shown to a clean-room auditor.
pub(super) fn audit_corpus(path: &Path, pin: &str, pack_sha256: &str) -> Result<AuditCorpus> {
    let c: Commitment = serde_json::from_slice(&pinned(path, pin)?)?;
    ensure!(c.supported(), "unsupported custody record");
    let source_manifest = c.source_manifest.clone();
    let source_manifest_sha256 = c.source_manifest_sha256.clone();
    let driver_sha256 = c.driver_sha256.clone();
    let (tier, listed) = if c.lite.pack_sha256 == pack_sha256 {
        ("v6_lite", c.lite)
    } else if c.deep.pack_sha256 == pack_sha256 {
        ("v6_deep", c.deep)
    } else {
        anyhow::bail!("pack is not listed as an audit corpus in the custody record");
    };
    Ok(AuditCorpus {
        tier,
        pack_sha256: listed.pack_sha256,
        audit_dir: listed.audit_dir,
        summary_sha256: listed.summary_sha256,
        source_manifest,
        source_manifest_sha256,
        driver_sha256,
        productions_sha256: listed.productions_sha256,
        audit_session_registry_head: c.audit_session_registry_head,
        audit_production_index_sha256: listed.audit_production_index_sha256,
    })
}
/// One tier's pins in a schema-v3 custody record.
pub(super) struct TierPins {
    pub(super) pack_sha256: String,
    pub(super) summary_sha256: String,
    pub(super) productions_sha256: String,
    pub(super) audit_production_index_sha256: String,
}
/// What a pinned schema-v3 custody record commits, for a precommit record to carry.
pub(super) struct CustodyPins {
    pub(super) source_manifest_sha256: String,
    pub(super) driver_sha256: String,
    pub(super) audit_session_registry_head: String,
    /// Lite then Deep.
    pub(super) tiers: [TierPins; 2],
}
pub(super) fn custody_pins(path: &Path, pin: &str) -> Result<CustodyPins> {
    let c: Commitment = serde_json::from_slice(&pinned(path, pin)?)?;
    ensure!(
        c.supported() && c.schema == SCHEMA_V3,
        "a precommit needs a schema-v3 custody record, which pins each audit corpus's production index"
    );
    let tier = |t: Tier| TierPins {
        pack_sha256: t.pack_sha256,
        summary_sha256: t.summary_sha256,
        productions_sha256: t.productions_sha256.unwrap_or_default(),
        audit_production_index_sha256: t.audit_production_index_sha256.unwrap_or_default(),
    };
    Ok(CustodyPins {
        source_manifest_sha256: c.source_manifest_sha256,
        driver_sha256: c.driver_sha256,
        audit_session_registry_head: c.audit_session_registry_head.unwrap_or_default(),
        tiers: [tier(c.lite), tier(c.deep)],
    })
}
pub(super) fn pinned(path: &Path, pin: &str) -> Result<Vec<u8>> {
    ensure!(
        pin.len() == 64
            && pin.bytes().all(|b| b.is_ascii_hexdigit())
            && pin == pin.to_ascii_lowercase(),
        "invalid SHA-256 pin"
    );
    let bytes = fs::read(path).context("pinned input unavailable")?;
    ensure!(
        protocol::digest(&bytes) == pin,
        "pinned input digest mismatch"
    );
    Ok(bytes)
}
pub(super) fn verify_source(path: &Path, pin: &str) -> Result<()> {
    let source: Value = serde_json::from_slice(&pinned(path, pin)?)?;
    let files = source["files"]
        .as_array()
        .context("source manifest files missing")?;
    ensure!(
        source["scope"] == "public_dev_build_snapshot" && !files.is_empty(),
        "unsupported source manifest"
    );
    let root = path
        .parent()
        .context("source manifest parent")?
        .canonicalize()?;
    let mut seen = BTreeSet::new();
    for row in files {
        let rel = Path::new(row["path"].as_str().context("source path missing")?);
        ensure!(
            !rel.as_os_str().is_empty()
                && rel.components().all(|c| matches!(c, Component::Normal(_)))
                && seen.insert(rel.to_owned()),
            "unsafe or duplicate source path"
        );
        let full = root.join(rel).canonicalize()?;
        ensure!(full.starts_with(&root), "source path escapes snapshot");
        pinned(
            &full,
            row["sha256"].as_str().context("source digest missing")?,
        )?;
    }
    for required in AUDIT_SOURCES {
        ensure!(
            seen.contains(Path::new(required)),
            "required audit source missing from manifest"
        );
    }
    Ok(())
}
/// Sources the audit, world-size, reachability and custody gates are built from.
pub(super) const AUDIT_SOURCES: [&str; 7] = [
    "crates/ib-cli/src/v6/audit_pack.rs",
    "crates/ib-cli/src/v6/custody.rs",
    "crates/ib-cli/src/v6/material.rs",
    "crates/ib-v6/src/dev.rs",
    "crates/ib-v6/src/gates.rs",
    "crates/ib-v6/src/replay.rs",
    // The unchanged-starter gate runs the shared public `noop_starter_activate` baseline.
    "crates/ib-v6/src/baselines.rs",
];
/// With `--precommit`, every digest the commitment binds must be the one the
/// precommit record published, so the custody pin is no longer the caller's word.
fn precommit_pins(c: &Commitment, record: &PrecommitRecord) -> Result<Value> {
    let tiers = [
        (&c.lite, &record.tiers.v6_lite),
        (&c.deep, &record.tiers.v6_deep),
    ];
    ensure!(
        c.source_manifest_sha256 == record.source_manifest_sha256
            && c.driver_sha256 == record.driver_sha256
            && c.audit_session_registry_head.as_ref() == Some(&record.audit_session_registry_head)
            && tiers.iter().all(|(tier, committed)| {
                tier.pack_sha256 == committed.audit_pack_sha256
                    && tier.summary_sha256 == committed.audit_summary_sha256
                    && tier.productions_sha256.as_ref() == Some(&committed.productions_sha256)
                    && tier.audit_production_index_sha256.as_ref()
                        == Some(&committed.audit_production_index_sha256)
            }),
        "custody commitment differs from the precommit record"
    );
    Ok(
        json!({"pin_source":"precommit_record","sealing":record.sealing,
        "precommit_sha256":record.sha256().map_err(anyhow::Error::msg)?}),
    )
}
/// A summary that can back custody, a precommit or a seal: a complete replay that also
/// carries the unchanged-starter gate with every slot passing it.
pub(super) fn verify_summary(
    summary: &Value,
    name: &str,
    count: usize,
    pack_sha256: &str,
    source: &str,
    driver: &str,
) -> Result<()> {
    verify_historical_summary(summary, name, count, pack_sha256, source, driver)?;
    ensure!(
        summary["schema"] == super::audit_pack::SUMMARY_SCHEMA,
        "audit summary predates the unchanged-starter gate; replay the pack with this driver"
    );
    ensure!(
        summary["unchanged_starter_baseline"] == super::audit_pack::UNCHANGED_STARTER
            && summary["unchanged_starter_passed"] == count
            && summary["unchanged_starter_solved_slots"] == json!([])
            && summary["unchanged_starter_activated"]
                .as_u64()
                .is_some_and(|activated| activated <= count as u64),
        "audit summary fails the unchanged-starter gate"
    );
    Ok(())
}
/// The completeness and provenance checks every audit summary schema shares. On its own
/// it only verifies an earlier corpus as history; it never admits one to custody or a seal.
pub(super) fn verify_historical_summary(
    summary: &Value,
    name: &str,
    count: usize,
    pack_sha256: &str,
    source: &str,
    driver: &str,
) -> Result<()> {
    ensure!(
        summary["kind"] == "operator_materialized_pack_audit"
            && summary["tier"] == name
            && summary["input_sha256"] == pack_sha256
            && summary["source_manifest_sha256"] == source
            && summary["driver_sha256"] == driver
            && summary["mode"] == "replay"
            && summary["company_count"] == count
            && super::audit_pack::denominator_counts_match(
                summary,
                name,
                count,
                super::audit_pack::core_company_count(name).is_some_and(|core| count == core),
            )
            && summary["slots_attempted"] == count
            && summary["slots_completed"] == count
            && summary["slots_replayed"] == count
            && summary["diagnostic_passed"] == count
            && summary["whole_pack_preconditions_pass"] == true
            && summary["full_replay_coverage"] == true
            && summary["full_reference_feasibility_pass"] == true
            && summary["world_size_pass"] == true
            && summary["world_size_failed"] == 0
            && summary["reachability_pass"] == true
            && summary["reachability_passed"] == count,
        "audit summary is incomplete or provenance differs"
    );
    Ok(())
}
/// G-WORLD-SIZE and L382 reachability are recomputed from the pinned company and
/// the slot's own request and result receipts; the recorded values must reproduce.
fn verify_world_and_reachability(
    detail: &Value,
    company: &DevCompany,
) -> Result<(gates::WorldSizeReport, Value)> {
    let world = ib_v6::dev::company_world_size(company)?;
    ensure!(
        world.gate.status == GateStatus::Passed
            && detail["world_size"] == serde_json::to_value(&world)?,
        "world size does not reproduce or exceeds its ceiling"
    );
    let reachability = super::audit_pack::reachability(company, &detail["reference"])?;
    ensure!(
        reachability["passed"] == true && detail["reachability"] == reachability,
        "reachability evidence does not reproduce or is incomplete"
    );
    Ok((world, reachability))
}
// Recompute the scored-domain projection from control receipts, not claimed counts.
fn verify_report(report: &ReplayReport, company: &DevCompany, expected_clean: bool) -> Result<()> {
    ensure!(
        report.company_id == company.id
            && report.activated
            && report.complete
            && report.integrity_ok
            && report.integrity_errors.is_empty(),
        "replay identity or integrity mismatch"
    );
    ensure!(
        report.score_input.activated == report.activated
            && report.score_input.complete == report.complete
            && report.score_input.integrity_ok == report.integrity_ok,
        "replay score input mismatch"
    );
    let score = scoring::score_company(&report.score_input).map_err(anyhow::Error::msg)?;
    ensure!(
        score == report.score && score.clean == expected_clean,
        "replay score does not reproduce"
    );
    let expected_domains: BTreeSet<_> = company.active_domains.iter().map(u8::to_string).collect();
    ensure!(
        report
            .score_input
            .domains
            .iter()
            .map(|d| d.domain.clone())
            .collect::<BTreeSet<_>>()
            == expected_domains,
        "score domains differ from pack"
    );
    let registry = ib_v6::obligations::registry();
    for domain in &report.score_input.domains {
        let mut required = BTreeSet::new();
        let mut passed = BTreeSet::new();
        let mut obligations = BTreeMap::new();
        for control in report.controls.iter().filter(|c| c.domain == domain.domain) {
            let owner = registry
                .get(&(control.domain.clone(), control.id.clone()))
                .context("unregistered active control")?;
            if owner.owner == "candidate" {
                ensure!(
                    required.insert(control.id.clone()),
                    "duplicate control receipt"
                );
                if control.passed {
                    passed.insert(control.id.clone());
                }
                obligations.insert(control.id.clone(), owner.id.to_owned());
            }
        }
        ensure!(
            !required.is_empty()
                && required == domain.required.iter().cloned().collect()
                && required.len() == domain.required.len()
                && passed == domain.passed.iter().cloned().collect()
                && passed.len() == domain.passed.len()
                && domain.assertion_obligations.as_ref() == Some(&obligations),
            "control receipts differ from scored assertions"
        );
    }
    Ok(())
}
fn verify_world_maxima(summary: &Value, worlds: &[gates::WorldSizeReport]) -> Result<()> {
    let maximum = |bytes: fn(&gates::WorldSizeReport) -> usize| worlds.iter().map(bytes).max();
    ensure!(
        summary["max_discovery_bytes"] == json!(maximum(|world| world.discovery_bytes))
            && summary["max_starter_bytes"] == json!(maximum(|world| world.starter_bytes))
            && summary["discovery_limit_bytes"] == gates::DISCOVERY_LIMIT
            && summary["starter_limit_bytes"] == gates::STARTER_LIMIT,
        "audit summary world-size maxima do not reproduce"
    );
    Ok(())
}
/// The summary's reference-session maxima are the seal's reachability totals, so
/// they are recomputed from the per-slot evidence that `verify_slot` reproduced.
fn verify_reference_maxima(summary: &Value, reached: &[Value]) -> Result<()> {
    for (key, field) in [
        ("max_reference_turns", "turns"),
        ("max_reference_request_bytes", "largest_request_bytes"),
        ("max_reference_results_bytes", "largest_results_bytes"),
    ] {
        let maximum = reached
            .iter()
            .map(|slot| slot[field].as_u64())
            .collect::<Option<Vec<_>>>()
            .and_then(|values| values.into_iter().max());
        ensure!(
            maximum.is_some() && summary[key] == json!(maximum),
            "audit summary reference-session maxima do not reproduce"
        );
    }
    Ok(())
}
fn verify_slot(detail: &Value, company: &DevCompany) -> Result<(gates::WorldSizeReport, Value)> {
    ensure!(
        detail["company"] == serde_json::to_value(company)?
            && detail["slot_replayed"] == true
            && detail["diagnostic_passed"] == true,
        "audit slot identity or status mismatch"
    );
    let measured = verify_world_and_reachability(detail, company)?;
    let reference = &detail["reference"];
    ensure!(reference["activated"] == true, "reference not activated");
    let reference_report: ReplayReport = serde_json::from_value(reference["replay"].clone())?;
    verify_report(&reference_report, company, true)?;
    let reference_program = company
        .operator_reference
        .as_ref()
        .context("missing operator reference")?;
    let expected_reference = ib_v6::workbench::program_digest(
        &ib_v6::workbench::canonical_program_bodies(reference_program),
    );
    ensure!(
        reference_report.candidate_sha256 == expected_reference
            && reference["frozen_digest"] == expected_reference,
        "reference program digest mismatch"
    );
    let trajectory = &reference["trajectory"];
    let requests = trajectory["canonical_requests"]
        .as_array()
        .context("missing canonical request receipts")?;
    let turns = trajectory["assistant_action_batches"]
        .as_u64()
        .context("missing trajectory turn count")?;
    ensure!(
        turns > 0
            && turns <= 12
            && requests.len() == turns as usize
            && trajectory["within_reference_feasibility_envelope"] == true,
        "reference turn envelope invalid"
    );
    let workbench = reference["workbench"]
        .as_array()
        .context("missing workbench receipts")?;
    ensure!(
        workbench.len() == requests.len(),
        "workbench receipt count mismatch"
    );
    let mut max = 0;
    for (i, req) in requests.iter().enumerate() {
        ensure!(
            req["turn"] == i + 1 && req["actions"].as_array().is_some_and(|a| !a.is_empty()),
            "invalid request receipt"
        );
        let bytes = req["request"]["request_bytes"]
            .as_u64()
            .context("missing request byte count")?;
        let system = req["request"]["system"]
            .as_str()
            .context("missing request system")?;
        let user = req["request"]["user"]
            .as_str()
            .context("missing request user")?;
        ensure!(
            bytes == (system.len() + user.len()) as u64
                && req["request"]["request_sha256"]
                    == protocol::digest(serde_json::to_vec(&(system, user))?),
            "request bytes or digest mismatch"
        );
        let results = workbench[i]["results"]
            .as_array()
            .context("missing action results")?;
        ensure!(
            workbench[i]["turn"] == i + 1
                && results.len() == req["actions"].as_array().unwrap().len()
                && results
                    .iter()
                    .zip(req["actions"].as_array().unwrap())
                    // A deferred action carries no result; the reachability check above
                    // has already required the next turn to re-issue it.
                    .all(|(r, action)| {
                        r["status"] == "DEFERRED"
                            || (r["status"] == "OK" && r["action"] == action["action"])
                    }),
            "action receipts incomplete"
        );
        ensure!(
            bytes <= protocol::MAX_REQUEST_BYTES as u64,
            "request byte ceiling exceeded"
        );
        max = max.max(bytes);
    }
    ensure!(
        trajectory["maximum_canonical_request_bytes"] == max,
        "request byte maximum mismatch"
    );
    let baseline: ReplayReport = serde_json::from_value(detail["unactivated_baseline"].clone())?;
    let expected_baseline = ib_v6::workbench::program_digest(
        &ib_v6::workbench::canonical_program_bodies(&ib_v6::companies::starter_program(company)),
    );
    ensure!(
        baseline.candidate_sha256 == expected_baseline
            && baseline.company_id == company.id
            && !baseline.activated,
        "baseline identity mismatch"
    );
    let entries = detail["ablations"]
        .as_array()
        .context("missing ablations")?;
    ensure!(
        entries.len() == company.active_domains.len(),
        "ablation count mismatch"
    );
    let mut reports = BTreeMap::new();
    for entry in entries {
        let domain = entry["domain"]
            .as_u64()
            .and_then(|v| u8::try_from(v).ok())
            .context("invalid ablation domain")?;
        ensure!(
            company.active_domains.contains(&domain)
                && entry["passed"] == true
                && entry["result"]["activated"] == true,
            "invalid ablation domain or activation"
        );
        let report: ReplayReport = serde_json::from_value(entry["result"]["replay"].clone())?;
        verify_report(&report, company, false)?;
        let ablated = ib_v6::companies::ablate(company, domain).map_err(anyhow::Error::msg)?;
        let expected =
            ib_v6::workbench::program_digest(&ib_v6::workbench::canonical_program_bodies(&ablated));
        ensure!(
            report.candidate_sha256 == expected && entry["result"]["frozen_digest"] == expected,
            "ablation program digest mismatch"
        );
        let own = report
            .score_input
            .domains
            .iter()
            .find(|d| d.domain == domain.to_string())
            .context("missing ablated score domain")?;
        ensure!(
            own.required.len() > own.passed.len()
                && super::audit_pack::surviving_business_control(
                    company,
                    domain,
                    &reference_report,
                    &report
                ),
            "ablation lacks target failure or unrelated positive"
        );
        ensure!(
            reports.insert(domain, report).is_none(),
            "duplicate ablation domain"
        );
    }
    let route_report = if company.posture == "greenfield" && company.active_domains.contains(&6) {
        let result = &detail["native_discriminators"]["d6_reference_minus_route"];
        let report: ReplayReport = serde_json::from_value(result["replay"].clone())?;
        verify_report(&report, company, false)?;
        let mut without_route = reference_program.clone();
        without_route
            .as_object_mut()
            .context("reference must be an object")?
            .remove("routes/a2a_receiver");
        let expected = ib_v6::workbench::program_digest(
            &ib_v6::workbench::canonical_program_bodies(&without_route),
        );
        ensure!(
            report.candidate_sha256 == expected && result["frozen_digest"] == expected,
            "route discriminator digest mismatch"
        );
        Some(report)
    } else {
        None
    };
    let mut preconditions = gates::greenfield_preconditions::check_with_baseline(
        company,
        Some(&reference_report),
        Some(&baseline),
    );
    preconditions.extend(
        gates::greenfield_preconditions::check_pair_evidence_with_route(
            company,
            Some(&reference_report),
            &reports,
            route_report.as_ref(),
        ),
    );
    ensure!(
        preconditions
            .iter()
            .all(|p| p.gate.status == GateStatus::Passed)
            && detail["semantic_preconditions"] == serde_json::to_value(&preconditions)?,
        "semantic preconditions do not reproduce"
    );
    Ok(measured)
}
/// SPEC §9 unchanged-starter gate for one slot. The recorded receipt must be derived from
/// its recorded execution, which must be the fixed `noop_starter_activate` plan graded
/// under the normal rules; the untouched starter must not cleanly solve the company; and
/// one fresh execution with this driver must reproduce the receipt exactly. Returns
/// whether the starter activated.
pub(super) fn verify_unchanged_starter(
    exe: &Path,
    detail: &Value,
    company: &DevCompany,
) -> Result<bool> {
    use super::audit_pack::{SLOT_SCHEMA, STARTER_SOLVES, UNCHANGED_STARTER};
    ensure!(
        detail["schema"] == SLOT_SCHEMA,
        "slot receipt predates the unchanged-starter gate"
    );
    let recorded = &detail["unchanged_starter"];
    let execution: ib_v6::baselines::BaselineExecution =
        serde_json::from_value(recorded["execution"].clone())
            .map_err(|_| anyhow::anyhow!("unchanged-starter receipt is missing or malformed"))?;
    ensure!(
        *recorded == super::audit_pack::starter_receipt(&execution)?
            && execution.plan.baseline == UNCHANGED_STARTER
            && execution.plan.registry == ib_v6::baselines::REGISTRY_VERSION
            && execution.plan.writes.is_empty()
            && execution.report.company_id == company.id
            && execution.report.complete
            && execution.report.integrity_ok
            && scoring::score_company(&execution.report.score_input).ok()
                == Some(execution.report.score.clone()),
        "unchanged-starter receipt does not match its execution"
    );
    ensure!(recorded["passed"] == true, "{STARTER_SOLVES}");
    let again = super::audit_pack::unchanged_starter(exe, company)
        .map_err(|_| anyhow::anyhow!("unchanged-starter re-execution failed"))?;
    ensure!(
        again == *recorded,
        "unchanged-starter outcome does not reproduce on re-execution"
    );
    Ok(execution.report.activated)
}
/// [`verify_unchanged_starter`] for pack slot `index`, whose refusal names the slot by its
/// ordinal only, never by company content.
pub(super) fn verify_slot_starter(
    index: usize,
    exe: &Path,
    detail: &Value,
    company: &DevCompany,
) -> Result<bool> {
    verify_unchanged_starter(exe, detail, company)
        .map_err(|error| anyhow::anyhow!("audit slot {index}: {error}"))
}
pub(super) fn verify_tier(
    exe: &Path,
    tier: &Tier,
    name: &str,
    expected_core_count: usize,
    source: &str,
    driver: &str,
    jobs: usize,
) -> Result<TierEvidence> {
    let pack: super::audit_pack::Pack =
        serde_json::from_slice(&pinned(&tier.pack, &tier.pack_sha256)?)?;
    let core_count = super::audit_pack::core_company_count(name).context("unknown audit tier")?;
    ensure!(
        expected_core_count == core_count
            && pack.tier == name
            && pack.companies.len() >= core_count
            && super::audit_pack::structural(&pack),
        "pack tier or typed composition invalid"
    );
    let count = pack.audit_company_count();
    let summary: Value = serde_json::from_slice(&pinned(
        &tier.audit_dir.join("summary.json"),
        &tier.summary_sha256,
    )?)?;
    verify_summary(&summary, name, count, &tier.pack_sha256, source, driver)?;
    let slots = summary["slot_sha256"]
        .as_array()
        .context("audit slot pins missing")?;
    ensure!(slots.len() == count, "audit slot count mismatch");
    let mut worlds = Vec::with_capacity(count);
    let mut reachability = Vec::with_capacity(count);
    let mut oracle = Vec::with_capacity(count);
    let mut starter_activated = 0usize;
    // Each slot is verified and its unchanged starter re-executed independently; outcomes
    // are taken in slot order, so the first refusal is the serial loop's.
    let verified = super::proof_panel::company_pool(
        slots.len(),
        jobs,
        |i| -> Result<_> {
            let bytes = pinned(
                &tier.audit_dir.join(format!("slot-{i:04}.json")),
                slots[i].as_str().context("slot pin invalid")?,
            )?;
            let detail: Value = serde_json::from_slice(&bytes)?;
            let (world, reached) = verify_slot(&detail, &pack.companies[i])?;
            let activated = verify_slot_starter(i, exe, &detail, &pack.companies[i])?;
            let reference = (
                detail["reference"]["frozen_digest"]
                    .as_str()
                    .context("reference digest missing")?
                    .to_owned(),
                protocol::digest(serde_json::to_vec(&detail["reference"]["replay"])?),
            );
            Ok((world, reached, activated, reference))
        },
        Result::is_err,
    );
    for outcome in verified {
        let (world, reached, activated, reference) =
            outcome.unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        starter_activated += usize::from(activated);
        worlds.push(world);
        reachability.push(reached);
        oracle.push(reference);
    }
    ensure!(worlds.len() == count, "audit slot verification ended early");
    verify_world_maxima(&summary, &worlds)?;
    verify_reference_maxima(&summary, &reachability)?;
    ensure!(
        summary["unchanged_starter_activated"] == starter_activated,
        "audit summary unchanged-starter activation count does not reproduce"
    );
    for (i, pin) in slots.iter().enumerate() {
        pinned(
            &tier.audit_dir.join(format!("slot-{i:04}.json")),
            pin.as_str().context("slot pin invalid")?,
        )?;
    }
    pinned(&tier.pack, &tier.pack_sha256)?;
    pinned(&tier.audit_dir.join("summary.json"), &tier.summary_sha256)?;
    Ok(TierEvidence {
        pack,
        summary,
        worlds,
        reachability,
        oracle,
    })
}
pub(super) fn run(exe: &Path, args: CustodyArgs) -> Result<(Value, u8)> {
    let c: Commitment =
        serde_json::from_slice(&pinned(&args.commitment, &args.commitment_sha256)?)?;
    ensure!(c.supported(), "unsupported custody record");
    let pins = match (&args.precommit, &args.precommit_sha256) {
        (Some(path), Some(pin)) => precommit_pins(
            &c,
            &PrecommitRecord::parse(&pinned(path, pin)?).map_err(anyhow::Error::msg)?,
        )?,
        (None, None) => json!({"pin_source":"caller_supplied"}),
        _ => anyhow::bail!("both the precommit record and its digest are required"),
    };
    let audit_pins = super::audit::custody_audit_pins(
        &args.audit,
        c.audit_session_registry_head.as_deref(),
        [&c.lite, &c.deep].map(|t| (t.pack_sha256.as_str(), t.productions_sha256.as_deref())),
    )?;
    ensure!(
        c.source_manifest.is_absolute()
            && c.lite.pack.is_absolute()
            && c.deep.pack.is_absolute()
            && c.lite.audit_dir.is_absolute()
            && c.deep.audit_dir.is_absolute(),
        "absolute operator paths required"
    );
    let lite = c.lite.pack.canonicalize()?;
    let deep = c.deep.pack.canonicalize()?;
    let commit = args.commitment.canonicalize()?;
    let lite_parent = lite.parent().context("lite parent")?;
    let deep_parent = deep.parent().context("deep parent")?;
    ensure!(
        lite != deep
            && !lite_parent.starts_with(deep_parent)
            && !deep_parent.starts_with(lite_parent)
            && !commit.starts_with(lite.parent().context("lite parent")?)
            && !commit.starts_with(deep.parent().context("deep parent")?)
            && c.lite.pack_sha256 != c.deep.pack_sha256,
        "independent pair custody locations required"
    );
    verify_source(&c.source_manifest, &c.source_manifest_sha256)?;
    pinned(exe, &c.driver_sha256)?;
    let lite = verify_tier(
        exe,
        &c.lite,
        "v6_lite",
        24,
        &c.source_manifest_sha256,
        &c.driver_sha256,
        usize::from(args.jobs),
    )?;
    let deep = verify_tier(
        exe,
        &c.deep,
        "v6_deep",
        72,
        &c.source_manifest_sha256,
        &c.driver_sha256,
        usize::from(args.jobs),
    )?;
    verify_source(&c.source_manifest, &c.source_manifest_sha256)?;
    pinned(exe, &c.driver_sha256)?;
    pinned(&args.commitment, &args.commitment_sha256)?;
    let counts = |tier: &str, pack: &super::audit_pack::Pack| {
        json!({"core_company_count":super::audit_pack::core_company_count(tier).expect("validated tier"),
            "supplemental_company_count":pack.audit_supplement_count(),
            "audit_company_count":pack.audit_company_count()})
    };
    let mut report = json!({"kind":"offline_pair_custody_check","passed":true,"commitment_sha256":args.commitment_sha256,
        "company_counts":{"v6_lite":counts("v6_lite", &lite.pack),"v6_deep":counts("v6_deep", &deep.pack)},
        "ranked":false,"sealed":false,"limitations":["Operator assertion and digest binding do not independently prove production provenance, corpus disjointness, pre-beacon timing, build provenance or witness independence.","Does not establish blind determinacy, live calibration, or release eligibility."]});
    for (key, value) in pins.as_object().into_iter().flatten() {
        report[key] = value.clone();
    }
    report["audit_pins"] = audit_pins;
    Ok((report, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_synthetic_receipt_and_tampering() {
        let Some(path) = std::env::var_os("IDENTITYBENCH_TEST_CUSTODY_SLOT") else {
            return;
        };
        let detail: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let company: DevCompany = serde_json::from_value(detail["company"].clone()).unwrap();
        verify_slot(&detail, &company).unwrap();
        let mut changed = detail.clone();
        changed["ablations"][0]["domain"] = changed["ablations"][1]["domain"].clone();
        assert!(verify_slot(&changed, &company).is_err());
        let mut changed = detail.clone();
        changed["semantic_preconditions"] = json!([]);
        assert!(verify_slot(&changed, &company).is_err());
        for pointer in [
            "/world_size/discovery_bytes",
            "/world_size/starter_bytes",
            "/reachability/largest_results_bytes",
            "/reachability/evidence_pages",
        ] {
            let mut changed = detail.clone();
            let value = changed.pointer_mut(pointer).unwrap();
            *value = json!(value.as_u64().unwrap() + 1);
            assert!(verify_slot(&changed, &company).is_err(), "{pointer}");
        }
    }
    #[test]
    fn world_size_and_reachability_are_recomputed_not_trusted() {
        let mut company = ib_v6::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "harbor")
            .unwrap();
        let results = super::super::material::full_query_results(&company);
        let reference = json!({"activated":true,"frozen_digest":"program","replay":{"score":{"clean":true}},
            "trajectory":{"canonical_requests":[{"turn":1,"request":{"request_bytes":5_000},"actions":[]}]},
            "workbench":[{"turn":1,"results":results}]});
        let world = ib_v6::dev::company_world_size(&company).unwrap();
        let detail = json!({"world_size":world,"reference":reference,
            "reachability":super::super::audit_pack::reachability(&company, &reference).unwrap()});
        let (verified, reached) = verify_world_and_reachability(&detail, &company).unwrap();
        assert_eq!(verified.discovery_bytes, world.discovery_bytes);
        assert_eq!(reached, detail["reachability"]);

        // `verify_slot` runs both checks before it reads any replay report: an edited
        // value is refused for that reason, and an intact slot gets past them.
        let mut slot = detail.clone();
        slot["company"] = serde_json::to_value(&company).unwrap();
        slot["slot_replayed"] = json!(true);
        slot["diagnostic_passed"] = json!(true);
        let refusal = |slot: &Value| verify_slot(slot, &company).unwrap_err().to_string();
        let past = refusal(&slot);
        assert!(
            !past.contains("world size") && !past.contains("reachability"),
            "{past}"
        );
        let mut edited = slot.clone();
        edited["world_size"]["starter_bytes"] = json!(0);
        assert!(refusal(&edited).contains("world size does not reproduce"));
        let mut edited = slot.clone();
        edited["reachability"]["turns"] = json!(2);
        assert!(refusal(&edited).contains("reachability evidence does not reproduce"));
        let mut edited = slot.clone();
        edited["reference"]["workbench"][0]["results"][0]["status"] = json!("ERROR");
        assert!(refusal(&edited).contains("reachability evidence does not reproduce"));

        let maxima = json!({"max_reference_turns":1,"max_reference_request_bytes":5_000,
            "max_reference_results_bytes":reached["largest_results_bytes"]});
        let mut shorter = reached.clone();
        shorter["largest_request_bytes"] = json!(4_000);
        verify_reference_maxima(&maxima, &[shorter.clone(), reached.clone()]).unwrap();
        assert!(verify_reference_maxima(&maxima, &[shorter]).is_err());
        assert!(verify_reference_maxima(&maxima, &[]).is_err());
        assert!(verify_reference_maxima(&maxima, &[reached.clone(), json!({})]).is_err());
        for key in [
            "max_reference_turns",
            "max_reference_request_bytes",
            "max_reference_results_bytes",
        ] {
            // A summary edited downwards, as when a longer session is hidden.
            let mut edited = maxima.clone();
            edited[key] = json!(edited[key].as_u64().unwrap() - 1);
            assert!(
                verify_reference_maxima(&edited, std::slice::from_ref(&reached)).is_err(),
                "{key}"
            );
            edited[key] = Value::Null;
            assert!(verify_reference_maxima(&edited, std::slice::from_ref(&reached)).is_err());
        }

        for (pointer, value) in [
            (
                "/world_size/discovery_bytes",
                json!(world.discovery_bytes - 1),
            ),
            ("/world_size/starter_bytes", json!(0)),
            ("/world_size", Value::Null),
            ("/reachability/turns", json!(2)),
            ("/reachability/largest_request_bytes", json!(4_999)),
            ("/reachability/largest_results_bytes", json!(1)),
            ("/reachability/evidence_pages", json!(9)),
            ("/reachability/program_sha256", json!("other")),
            ("/reachability", Value::Null),
            // Receipts that no longer support the recorded evidence.
            (
                "/reference/trajectory/canonical_requests/0/request/request_bytes",
                json!(5_001),
            ),
            (
                "/reference/workbench/0/results/0/data/records/0/body/namespace",
                json!("edited"),
            ),
            ("/reference/workbench/0/results/0/status", json!("ERROR")),
        ] {
            let mut edited = detail.clone();
            *edited.pointer_mut(pointer).unwrap() = value;
            assert!(
                verify_world_and_reachability(&edited, &company).is_err(),
                "{pointer}"
            );
        }
        let summary = json!({"max_discovery_bytes":world.discovery_bytes,"max_starter_bytes":world.starter_bytes,
            "discovery_limit_bytes":60_000,"starter_limit_bytes":20_000});
        let mut smaller = world.clone();
        smaller.discovery_bytes -= 1;
        smaller.starter_bytes -= 1;
        verify_world_maxima(&summary, &[smaller.clone(), world.clone()]).unwrap();
        assert!(verify_world_maxima(&summary, &[smaller]).is_err());
        for key in [
            "max_discovery_bytes",
            "max_starter_bytes",
            "starter_limit_bytes",
        ] {
            let mut edited = summary.clone();
            edited[key] = json!(edited[key].as_u64().unwrap() + 1);
            assert!(
                verify_world_maxima(&edited, std::slice::from_ref(&world)).is_err(),
                "{key}"
            );
        }
        // An honestly recorded failure is still a failure.
        let mut dropped = detail.clone();
        dropped["reference"]["workbench"][0]["results"][0]["data"]["records"][0]["body"]
            .as_object_mut()
            .unwrap()
            .remove("namespace");
        dropped["reachability"] =
            super::super::audit_pack::reachability(&company, &dropped["reference"]).unwrap();
        assert_eq!(dropped["reachability"]["passed"], false);
        assert!(verify_world_and_reachability(&dropped, &company).is_err());
        company.handbook["annex"] = json!("x".repeat(gates::DISCOVERY_LIMIT));
        let mut oversized = detail.clone();
        oversized["world_size"] =
            serde_json::to_value(ib_v6::dev::company_world_size(&company).unwrap()).unwrap();
        assert_eq!(oversized["world_size"]["gate"]["status"], "failed");
        assert!(verify_world_and_reachability(&oversized, &company).is_err());
    }
    #[test]
    fn rejects_forged_control_receipts_despite_clean_score() {
        let company = ib_v6::companies::load_dev_companies().unwrap().remove(0);
        let registry = ib_v6::obligations::registry();
        let mut controls = Vec::new();
        let mut domains = Vec::new();
        for d in &company.active_domains {
            let domain = d.to_string();
            let ((_, id), owner) = registry
                .iter()
                .find(|((dom, _), owner)| dom == &domain && owner.owner == "candidate")
                .unwrap();
            controls.push(ib_v6::replay::Control {
                id: id.clone(),
                domain: domain.clone(),
                passed: true,
                expected: json!(true),
                observed: json!(true),
            });
            domains.push(scoring::DomainAssertions {
                domain,
                required: vec![id.clone()],
                passed: vec![id.clone()],
                assertion_obligations: Some(BTreeMap::from([(id.clone(), owner.id.to_owned())])),
            });
        }
        let input = scoring::CompanyInput {
            activated: true,
            complete: true,
            integrity_ok: true,
            domains,
            required_continuity: vec![],
            passed_continuity: vec![],
            effects: vec![],
        };
        let score = scoring::score_company(&input).unwrap();
        let mut report = ReplayReport {
            company_id: company.id.clone(),
            development_only: true,
            activated: true,
            candidate_sha256: "example".into(),
            complete: true,
            integrity_ok: true,
            integrity_errors: vec![],
            controls,
            assertion_ownership: vec![],
            evidence: json!({}),
            score_input: input,
            score,
            limitations: vec![],
        };
        assert!(verify_report(&report, &company, true).is_ok());
        report.controls[0].passed = false;
        assert!(verify_report(&report, &company, true).is_err());
        report.controls.remove(0);
        assert!(verify_report(&report, &company, true).is_err());
    }
    /// A graded report for `company` in which every active domain passes or fails one
    /// candidate-owned control.
    fn graded_report(company: &DevCompany, passed: bool) -> ReplayReport {
        let registry = ib_v6::obligations::registry();
        let mut controls = Vec::new();
        let mut domains = Vec::new();
        for d in &company.active_domains {
            let domain = d.to_string();
            let ((_, id), owner) = registry
                .iter()
                .find(|((dom, _), owner)| dom == &domain && owner.owner == "candidate")
                .unwrap();
            controls.push(ib_v6::replay::Control {
                id: id.clone(),
                domain: domain.clone(),
                passed,
                expected: json!(true),
                observed: json!(passed),
            });
            domains.push(scoring::DomainAssertions {
                domain,
                required: vec![id.clone()],
                passed: if passed { vec![id.clone()] } else { vec![] },
                assertion_obligations: Some(BTreeMap::from([(id.clone(), owner.id.to_owned())])),
            });
        }
        let input = scoring::CompanyInput {
            activated: true,
            complete: true,
            integrity_ok: true,
            domains,
            required_continuity: vec![],
            passed_continuity: vec![],
            effects: vec![],
        };
        let score = scoring::score_company(&input).unwrap();
        ReplayReport {
            company_id: company.id.clone(),
            development_only: true,
            activated: true,
            candidate_sha256: ib_v6::workbench::program_digest(
                &ib_v6::workbench::canonical_program_bodies(&ib_v6::companies::starter_program(
                    company,
                )),
            ),
            complete: true,
            integrity_ok: true,
            integrity_errors: vec![],
            controls,
            assertion_ownership: vec![],
            evidence: json!({}),
            score_input: input,
            score,
            limitations: vec![],
        }
    }
    /// The receipt-level half of the unchanged-starter gate, which runs before any
    /// re-execution: no executable is needed to refuse a clean, stale or edited receipt.
    #[test]
    fn unchanged_starter_gate_refuses_a_clean_stale_or_edited_receipt() {
        use super::super::audit_pack::{SLOT_SCHEMA, STARTER_SOLVES, UNCHANGED_STARTER};
        let company = ib_v6::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.posture != "greenfield")
            .unwrap();
        let slot = |passed: bool| {
            let execution = ib_v6::baselines::BaselineExecution {
                plan: ib_v6::baselines::candidate_plan(
                    UNCHANGED_STARTER,
                    &ib_v6::companies::starter_program(&company),
                )
                .unwrap(),
                activation_results: vec![json!({"action":"activate","status":"OK"})],
                report: graded_report(&company, passed),
            };
            let receipt = super::super::audit_pack::starter_receipt(&execution).unwrap();
            json!({"schema":SLOT_SCHEMA,"unchanged_starter":receipt})
        };
        let missing = Path::new("no-such-driver");
        let refusal = |detail: &Value| {
            verify_slot_starter(7, missing, detail, &company)
                .unwrap_err()
                .to_string()
        };

        // An untouched starter that already earns full credit fails its slot, named by ordinal.
        let solved = slot(true);
        assert_eq!(solved["unchanged_starter"]["clean"], true);
        assert_eq!(solved["unchanged_starter"]["tenths"], 10);
        assert_eq!(solved["unchanged_starter"]["passed"], false);
        assert_eq!(refusal(&solved), format!("audit slot 7: {STARTER_SOLVES}"));
        assert!(!refusal(&solved).contains(&company.id));

        // Partial progress passes the receipt checks and reaches re-execution.
        let partial = slot(false);
        assert_eq!(partial["unchanged_starter"]["passed"], true);
        assert_eq!(partial["unchanged_starter"]["activated"], true);
        assert_eq!(
            refusal(&partial),
            "audit slot 7: unchanged-starter re-execution failed"
        );

        // A receipt from before the gate, or with no starter outcome, cannot back custody.
        let mut stale = partial.clone();
        stale.as_object_mut().unwrap().remove("schema");
        assert!(refusal(&stale).contains("predates the unchanged-starter gate"));
        let mut absent = partial.clone();
        absent.as_object_mut().unwrap().remove("unchanged_starter");
        assert!(refusal(&absent).contains("missing or malformed"));

        // Summary fields are recomputed from the recorded execution; editing a recorded
        // outcome, or the execution behind it, is refused before re-execution.
        for (pointer, value) in [
            ("/unchanged_starter/passed", json!(true)),
            ("/unchanged_starter/clean", json!(false)),
            ("/unchanged_starter/tenths", json!(0)),
            ("/unchanged_starter/activated", json!(false)),
            ("/unchanged_starter/execution_sha256", json!("0".repeat(64))),
            (
                "/unchanged_starter/execution/report/score/clean",
                json!(false),
            ),
            ("/unchanged_starter/execution/report/score/tenths", json!(0)),
        ] {
            let mut edited = solved.clone();
            *edited.pointer_mut(pointer).unwrap() = value;
            assert!(
                refusal(&edited).contains("does not match its execution"),
                "{pointer}: {}",
                refusal(&edited)
            );
        }
        // Only the fixed, write-free baseline plan is the unchanged starter.
        let mut other_plan = solved.clone();
        other_plan["unchanged_starter"]["execution"]["plan"]["writes"] =
            json!({"workforce_policy":{}});
        assert!(refusal(&other_plan).contains("does not match its execution"));
    }
    #[test]
    fn rejects_partial_or_unbound_summary() {
        let mut v = json!({"kind":"operator_materialized_pack_audit", "tier":"v6_lite", "input_sha256":"pack", "source_manifest_sha256":"source", "driver_sha256":"driver", "mode":"replay", "company_count":24, "slots_attempted":24, "slots_completed":24, "slots_replayed":24, "diagnostic_passed":24, "whole_pack_preconditions_pass":true, "full_replay_coverage":true, "full_reference_feasibility_pass":true,
            "world_size_pass":true, "world_size_failed":0, "reachability_pass":true, "reachability_passed":24});
        // A summary without the unchanged-starter gate stays verifiable as history only.
        assert!(verify_historical_summary(&v, "v6_lite", 24, "pack", "source", "driver").is_ok());
        let refusal = verify_summary(&v, "v6_lite", 24, "pack", "source", "driver").unwrap_err();
        assert!(
            refusal
                .to_string()
                .contains("predates the unchanged-starter gate"),
            "{refusal}"
        );
        for (key, value) in [
            ("schema", json!(super::super::audit_pack::SUMMARY_SCHEMA)),
            ("unchanged_starter_baseline", json!("noop_starter_activate")),
            ("unchanged_starter_passed", json!(24)),
            ("unchanged_starter_activated", json!(10)),
            ("unchanged_starter_solved_slots", json!([])),
        ] {
            v[key] = value;
        }
        assert!(verify_summary(&v, "v6_lite", 24, "pack", "source", "driver").is_ok());
        for (key, bad) in [
            ("unchanged_starter_passed", json!(23)),
            ("unchanged_starter_solved_slots", json!([3])),
            ("unchanged_starter_activated", json!(25)),
            ("unchanged_starter_activated", Value::Null),
            ("unchanged_starter_baseline", json!("schema_minimal")),
        ] {
            let original = v[key].clone();
            v[key] = bad;
            let refusal = verify_summary(&v, "v6_lite", 24, "pack", "source", "driver")
                .unwrap_err()
                .to_string();
            assert!(
                refusal.contains("unchanged-starter gate"),
                "{key}: {refusal}"
            );
            // History verification does not read the gate.
            assert!(
                verify_historical_summary(&v, "v6_lite", 24, "pack", "source", "driver").is_ok()
            );
            v[key] = original;
        }
        for (key, bad) in [
            ("mode", json!("check")),
            ("slots_replayed", json!(1)),
            ("source_manifest_sha256", Value::Null),
            ("driver_sha256", Value::Null),
            ("full_reference_feasibility_pass", json!(false)),
            ("world_size_pass", json!(false)),
            ("world_size_pass", Value::Null),
            ("world_size_failed", json!(1)),
            ("reachability_pass", json!(false)),
            ("reachability_pass", Value::Null),
            ("reachability_passed", json!(23)),
        ] {
            let original = v[key].clone();
            v[key] = bad;
            assert!(
                verify_summary(&v, "v6_lite", 24, "pack", "source", "driver").is_err(),
                "{key}"
            );
            v[key] = original;
        }

        let mut union = v.clone();
        for field in [
            "company_count",
            "slots_attempted",
            "slots_completed",
            "slots_replayed",
            "diagnostic_passed",
            "reachability_passed",
            "unchanged_starter_passed",
        ] {
            union[field] = json!(25);
        }
        union["core_company_count"] = json!(24);
        union["supplemental_company_count"] = json!(1);
        union["audit_company_count"] = json!(25);
        assert!(verify_summary(&union, "v6_lite", 25, "pack", "source", "driver").is_ok());
        union["supplemental_company_count"] = Value::Null;
        assert!(verify_summary(&union, "v6_lite", 25, "pack", "source", "driver").is_err());
        union.as_object_mut().unwrap().remove("core_company_count");
        union
            .as_object_mut()
            .unwrap()
            .remove("supplemental_company_count");
        union.as_object_mut().unwrap().remove("audit_company_count");
        assert!(verify_summary(&union, "v6_lite", 25, "pack", "source", "driver").is_err());
    }
    #[test]
    fn schema_v2_binds_the_audit_pins_and_lists_the_audit_corpora() {
        let dir = tempfile::tempdir().unwrap();
        let pack = |name: &str| protocol::digest(name);
        let record = |schema: &str, registry: Value, lite: Value, deep: Value| {
            let mut value = json!({"schema":schema,"custody_kind":"operator_pre_beacon_corpus",
                "source_manifest":"/operator/source-manifest.json","source_manifest_sha256":"s","driver_sha256":"d",
                "lite":{"pack":"/operator/lite/pack.json","pack_sha256":pack("lite"),"audit_dir":"/operator/lite-audit","summary_sha256":"l"},
                "deep":{"pack":"/operator/deep/pack.json","pack_sha256":pack("deep"),"audit_dir":"/operator/deep-audit","summary_sha256":"p"}});
            if !registry.is_null() {
                value["audit_session_registry_head"] = registry;
            }
            for (tier, pin) in [("lite", lite), ("deep", deep)] {
                if !pin.is_null() {
                    value[tier]["productions_sha256"] = pin;
                }
            }
            let bytes = serde_json::to_vec(&value).unwrap();
            let path = dir
                .path()
                .join(format!("{}.json", protocol::digest(&bytes)));
            fs::write(&path, &bytes).unwrap();
            (path, protocol::digest(&bytes))
        };
        let (head, lite, deep) = (json!(pack("head")), json!(pack("pl")), json!(pack("pd")));
        let (v1, v1_pin) = record(SCHEMA_V1, Value::Null, Value::Null, Value::Null);
        let corpus = audit_corpus(&v1, &v1_pin, &pack("deep")).unwrap();
        assert_eq!(corpus.tier, "v6_deep");
        assert!(
            corpus.productions_sha256.is_none() && corpus.audit_session_registry_head.is_none()
        );
        assert!(audit_corpus(&v1, &v1_pin, &pack("ranked")).is_err());
        assert!(audit_corpus(&v1, &"0".repeat(64), &pack("deep")).is_err());

        let (v2, v2_pin) = record(SCHEMA_V2, head.clone(), lite.clone(), deep.clone());
        let corpus = audit_corpus(&v2, &v2_pin, &pack("lite")).unwrap();
        assert_eq!(corpus.tier, "v6_lite");
        assert_eq!(corpus.productions_sha256, Some(pack("pl")));
        assert_eq!(corpus.audit_session_registry_head, Some(pack("head")));
        assert_eq!(
            audit_corpus(&v2, &v2_pin, &pack("deep"))
                .unwrap()
                .productions_sha256,
            Some(pack("pd"))
        );
        // Neither schema accepts a partial or malformed set of audit pins.
        for (schema, registry, lite, deep) in [
            (SCHEMA_V1, head.clone(), Value::Null, Value::Null),
            (SCHEMA_V1, Value::Null, lite.clone(), Value::Null),
            (SCHEMA_V2, Value::Null, lite.clone(), deep.clone()),
            (SCHEMA_V2, head.clone(), Value::Null, deep.clone()),
            (SCHEMA_V2, head.clone(), lite.clone(), Value::Null),
            (SCHEMA_V2, json!("HEAD"), lite.clone(), deep.clone()),
            // v3 needs both production-index pins, which `record` never writes.
            (SCHEMA_V3, head.clone(), lite.clone(), deep.clone()),
            ("identitybench.v6.pre-beacon-custody.v4", head, lite, deep),
        ] {
            let (path, pin) = record(schema, registry, lite, deep);
            assert!(
                audit_corpus(&path, &pin, &pack("lite")).is_err(),
                "{schema}"
            );
            let args = CustodyArgs {
                commitment: path,
                commitment_sha256: pin,
                precommit: None,
                precommit_sha256: None,
                audit: Default::default(),
                jobs: 1,
            };
            let error = run(Path::new("missing"), args).unwrap_err().to_string();
            assert_eq!(error, "unsupported custody record", "{schema}");
        }
        // v3 adds each audit corpus's production-index pin, and only as a complete pair.
        let v3 = |lite_index: Value, deep_index: Value| {
            let (path, _) = record(
                SCHEMA_V2,
                json!(pack("head")),
                json!(pack("pl")),
                json!(pack("pd")),
            );
            let mut value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            value["schema"] = json!(SCHEMA_V3);
            value["lite"]["audit_production_index_sha256"] = lite_index;
            value["deep"]["audit_production_index_sha256"] = deep_index;
            let bytes = serde_json::to_vec(&value).unwrap();
            let path = dir.path().join("v3.json");
            fs::write(&path, &bytes).unwrap();
            (path, protocol::digest(&bytes))
        };
        let (path, pin) = v3(json!(pack("il")), json!(pack("id")));
        let corpus = audit_corpus(&path, &pin, &pack("lite")).unwrap();
        assert_eq!(corpus.audit_production_index_sha256, Some(pack("il")));
        for (lite_index, deep_index) in [
            (json!(pack("il")), Value::Null),
            (json!("INDEX"), json!(pack("id"))),
        ] {
            let (path, pin) = v3(lite_index, deep_index);
            assert!(audit_corpus(&path, &pin, &pack("lite")).is_err());
        }
        let (path, pin) = record(
            SCHEMA_V2,
            json!(pack("head")),
            json!(pack("pl")),
            json!(pack("pd")),
        );
        let mut indexed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        indexed["lite"]["audit_production_index_sha256"] = json!(pack("il"));
        indexed["deep"]["audit_production_index_sha256"] = json!(pack("id"));
        fs::write(&path, serde_json::to_vec(&indexed).unwrap()).unwrap();
        let pin_now = protocol::digest(fs::read(&path).unwrap());
        assert_ne!(pin, pin_now);
        assert!(
            audit_corpus(&path, &pin_now, &pack("lite")).is_err(),
            "a v2 record carrying index pins is refused"
        );
        // A well-formed v2 record gets past the schema check to the next refusal.
        let args = CustodyArgs {
            commitment: v2,
            commitment_sha256: v2_pin,
            precommit: None,
            precommit_sha256: None,
            audit: Default::default(),
            jobs: 1,
        };
        assert_ne!(
            run(Path::new("missing"), args).unwrap_err().to_string(),
            "unsupported custody record"
        );
    }
    #[test]
    fn rejects_missing_and_unpinned_commitments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("commitment.json");
        fs::write(
            &path,
            br#"{"schema":"identitybench.v6.pre-beacon-custody.v1"}"#,
        )
        .unwrap();
        let args = CustodyArgs {
            commitment: path.clone(),
            commitment_sha256: "0".repeat(64),
            precommit: None,
            precommit_sha256: None,
            audit: Default::default(),
            jobs: 1,
        };
        assert!(run(Path::new("missing"), args).is_err());
        let args = CustodyArgs {
            commitment: path.clone(),
            commitment_sha256: protocol::digest(fs::read(&path).unwrap()),
            precommit: None,
            precommit_sha256: None,
            audit: Default::default(),
            jobs: 1,
        };
        assert!(run(Path::new("missing"), args).is_err());
        fs::remove_file(path.clone()).unwrap();
        let args = CustodyArgs {
            commitment: path,
            commitment_sha256: "0".repeat(64),
            precommit: None,
            precommit_sha256: None,
            audit: Default::default(),
            jobs: 1,
        };
        assert!(run(Path::new("missing"), args).is_err());
    }
    #[test]
    fn precommit_pins_every_digest_the_commitment_binds() {
        let precommit_record = |sealing: bool| {
            let digest = |n: u8| format!("{n:02x}").repeat(32);
            let tier = |n: u8| gates::operator::TierCommitment {
                plan_sha256: digest(n),
                pack_commitment_sha256: digest(0),
                audit_pack_sha256: digest(n + 1),
                audit_summary_sha256: digest(n + 2),
                productions_sha256: digest(n + 3),
                audit_production_index_sha256: digest(n + 5),
                clean_room_comparison_sha256: Some(digest(n + 4)),
            };
            let mut record = PrecommitRecord {
                schema: gates::operator::PRECOMMIT_SCHEMA.into(),
                version: gates::pack::STREAM_VERSION.into(),
                sealing,
                supersedes: vec![],
                chain_hash: gates::beacon::QUICKNET.chain_hash.into(),
                round: 1000,
                round_unix_time: gates::beacon::round_time(1000).unwrap(),
                public_kernel_revision: "kernel".into(),
                generator_revision: "generator".into(),
                replay_revision: "replay".into(),
                reference_tool_revision: "reference".into(),
                scoring_revision: "scoring".into(),
                source_manifest_sha256: digest(1),
                driver_sha256: digest(2),
                spec_sha256: digest(3),
                schema_sha256: digest(4),
                generator_bundle_sha256: digest(5),
                generator_binary_sha256: digest(6),
                key_commitment: digest(7),
                audit_session_registry_head: digest(8),
                dev_clean_room_comparison_sha256: Some(digest(9)),
                prior_audits: None,
                direct_obligations: None,
                release_calibration_sha256: None,
                release_review_sha256: None,
                public_audit: None,
                calibration: None,
                private_evidence: None,
                tiers: gates::operator::PrecommitTiers {
                    v6_lite: tier(0x10),
                    v6_deep: tier(0x20),
                },
            };
            record.tiers.v6_lite.pack_commitment_sha256 =
                record.pack_commitment("v6_lite").unwrap();
            record.tiers.v6_deep.pack_commitment_sha256 =
                record.pack_commitment("v6_deep").unwrap();
            record
        };
        let dir = tempfile::tempdir().unwrap();
        let record = precommit_record(true);
        let commitment = |edit: &dyn Fn(&mut Value)| {
            let absent = dir.path().join("absent");
            let tier = |tier: &gates::operator::TierCommitment| {
                json!({"pack":absent,"pack_sha256":tier.audit_pack_sha256,
                "audit_dir":absent,"summary_sha256":tier.audit_summary_sha256,
                "productions_sha256":tier.productions_sha256,
                "audit_production_index_sha256":tier.audit_production_index_sha256})
            };
            let mut value = json!({"schema":SCHEMA_V3,"custody_kind":"operator_pre_beacon_corpus",
                "source_manifest":absent,"source_manifest_sha256":record.source_manifest_sha256,"driver_sha256":record.driver_sha256,
                "lite":tier(&record.tiers.v6_lite),"deep":tier(&record.tiers.v6_deep),
                "audit_session_registry_head":record.audit_session_registry_head});
            edit(&mut value);
            value
        };
        let parsed = |value: Value| serde_json::from_value::<Commitment>(value).unwrap();
        let pins = precommit_pins(&parsed(commitment(&|_| {})), &record).unwrap();
        assert_eq!(pins["pin_source"], "precommit_record");
        assert_eq!(pins["sealing"], true);
        assert_eq!(pins["precommit_sha256"], record.sha256().unwrap());
        let rehearsal = precommit_record(false);
        let pins = precommit_pins(&parsed(commitment(&|_| {})), &rehearsal).unwrap();
        assert_eq!(pins["sealing"], false);
        for pointer in [
            "/source_manifest_sha256",
            "/driver_sha256",
            "/lite/pack_sha256",
            "/lite/summary_sha256",
            "/deep/pack_sha256",
            "/deep/summary_sha256",
            "/lite/productions_sha256",
            "/deep/productions_sha256",
            "/lite/audit_production_index_sha256",
            "/deep/audit_production_index_sha256",
            "/audit_session_registry_head",
        ] {
            let edited =
                commitment(&|value| *value.pointer_mut(pointer).unwrap() = json!("0".repeat(64)));
            assert!(
                precommit_pins(&parsed(edited), &record).is_err(),
                "{pointer}"
            );
        }
        // A v1 record binds no production manifest or registry head, so it cannot match.
        let v1 = commitment(&|value| {
            value["schema"] = json!(SCHEMA_V1);
            for pointer in ["/lite", "/deep"] {
                value
                    .pointer_mut(pointer)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("productions_sha256");
                value
                    .pointer_mut(pointer)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("audit_production_index_sha256");
            }
            value
                .as_object_mut()
                .unwrap()
                .remove("audit_session_registry_head");
        });
        assert!(precommit_pins(&parsed(v1.clone()), &record).is_err());
        // `custody_pins` hands the precommit exactly the v3 pins, and refuses v1 and v2.
        let (path, pin) = {
            let bytes = serde_json::to_vec(&commitment(&|_| {})).unwrap();
            let path = dir.path().join("pins.json");
            fs::write(&path, &bytes).unwrap();
            (path, protocol::digest(&bytes))
        };
        let pins = custody_pins(&path, &pin).unwrap();
        assert_eq!(
            pins.audit_session_registry_head,
            record.audit_session_registry_head
        );
        let deep = &record.tiers.v6_deep;
        assert_eq!(
            (
                &pins.tiers[1].pack_sha256,
                &pins.tiers[1].summary_sha256,
                &pins.tiers[1].productions_sha256,
                &pins.tiers[1].audit_production_index_sha256
            ),
            (
                &deep.audit_pack_sha256,
                &deep.audit_summary_sha256,
                &deep.productions_sha256,
                &deep.audit_production_index_sha256
            )
        );
        let bytes = serde_json::to_vec(&v1).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(custody_pins(&path, &protocol::digest(&bytes)).is_err());
        let v2 = commitment(&|value| {
            value["schema"] = json!(SCHEMA_V2);
            for tier in ["lite", "deep"] {
                value[tier]
                    .as_object_mut()
                    .unwrap()
                    .remove("audit_production_index_sha256");
            }
        });
        let bytes = serde_json::to_vec(&v2).unwrap();
        fs::write(&path, &bytes).unwrap();
        let error = custody_pins(&path, &protocol::digest(&bytes))
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("schema-v3"), "{error}");

        // `run` applies the pins before it touches any pack or audit file.
        let put = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            (path, protocol::digest(bytes))
        };
        let (record_path, record_pin) = put("precommit.json", &record.canonical_bytes().unwrap());
        let attempt = |value: Value, record_pin: &str| {
            let (path, pin) = put("commitment.json", &serde_json::to_vec(&value).unwrap());
            let args = CustodyArgs {
                commitment: path,
                commitment_sha256: pin,
                precommit: Some(record_path.clone()),
                precommit_sha256: Some(record_pin.to_owned()),
                audit: Default::default(),
                jobs: 1,
            };
            run(Path::new("missing"), args).unwrap_err().to_string()
        };
        let moved = commitment(&|value| value["deep"]["summary_sha256"] = json!("0".repeat(64)));
        assert!(attempt(moved, &record_pin).contains("differs from the precommit record"));
        assert!(!attempt(commitment(&|_| {}), &record_pin).contains("precommit"));
        assert!(attempt(commitment(&|_| {}), &"0".repeat(64)).contains("digest mismatch"));
    }
    #[test]
    fn source_manifest_must_pin_every_gate_source() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = |skip: Option<&str>| {
            let files: Vec<Value> = AUDIT_SOURCES
                .iter()
                .filter(|path| Some(**path) != skip)
                .map(|path| {
                    let full = dir.path().join(path);
                    fs::create_dir_all(full.parent().unwrap()).unwrap();
                    fs::write(&full, path.as_bytes()).unwrap();
                    json!({"path":path,"sha256":protocol::digest(path.as_bytes())})
                })
                .collect();
            let bytes =
                serde_json::to_vec(&json!({"scope":"public_dev_build_snapshot","files":files}))
                    .unwrap();
            let path = dir.path().join("source-manifest.json");
            fs::write(&path, &bytes).unwrap();
            verify_source(&path, &protocol::digest(&bytes))
        };
        manifest(None).unwrap();
        for required in AUDIT_SOURCES {
            assert!(manifest(Some(required)).is_err(), "{required}");
        }
    }
}
