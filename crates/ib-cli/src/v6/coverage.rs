//! Aggregate coverage matrix of one operator pack, from its replay receipts and its
//! re-executed proof panel. No model call, no seal. The proof-panel evidence is replayed
//! offline here, as `v6 proof-panel` does, so no recorded panel result is read as a claim.
//! The production index is the generator's own output, pinned by the materialize build
//! receipt for a drawn pack, or, for an audit corpus, by the schema-v3 custody record that
//! lists it. Either way it is generator-attested, and every output says so. `v6 seal build`
//! recomputes the same matrix with [`compute`] from its own draw and accepts only the exact
//! bytes this command writes.
use super::{
    audit_pack::{Pack, denominator_counts_match, fresh_private, private_write, structural},
    custody::AuditCorpus,
    proof_panel::{self, PanelInputs},
};
use crate::paths::resolve;
use anyhow::{Context, Result, ensure};
use clap::Args;
use ib_v6::{
    coverage::{self, CompanyCoverage, Flip, Gap},
    protocol,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const PRODUCTIONS_SCHEMA: &str = "identitybench.v6.reachable-productions.v1";
pub const PRODUCTION_INDEX_SCHEMA: &str = "identitybench.v6.production-index.v1";
/// How every output labels the production index: the generator wrote it, and nothing in the
/// public kernel re-derives which productions a company reaches.
pub const PRODUCTION_INDEX_BASIS: &str = "generator_attested";

#[derive(Debug, Args)]
pub struct CoverageArgs {
    /// Materialized operator-company pack.
    #[arg(long)]
    pack: PathBuf,
    /// Independently obtained SHA-256 of the exact pack bytes.
    #[arg(long)]
    expected_sha256: String,
    /// Output directory of `v6 audit-pack --mode replay` for this pack.
    #[arg(long)]
    audit_dir: PathBuf,
    /// Independently retained SHA-256 of that directory's summary.json.
    #[arg(long)]
    summary_sha256: String,
    /// Source snapshot manifest the audit summary pins; the proof-panel evidence is
    /// re-executed against it with this driver.
    #[arg(long)]
    source_manifest: PathBuf,
    /// `build-receipt.json` that `seal materialize` wrote for the draw holding `--pack`.
    /// The production index is read from beside the pack, pinned by this receipt. Without
    /// it, `--pack` must be the audit corpus the production manifest names, and the index
    /// beside it is pinned by the schema-v3 custody record.
    #[arg(long, requires = "build_receipt_sha256")]
    build_receipt: Option<PathBuf>,
    /// SHA-256 that `seal materialize` reported for its build receipt.
    #[arg(long, requires = "build_receipt")]
    build_receipt_sha256: Option<String>,
    #[command(flatten)]
    receipts: CoverageReceipts,
    /// Companies whose proof-panel evidence is re-executed concurrently; the output is
    /// byte-identical for every value.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=proof_panel::MAX_COMPANY_JOBS_ARG))]
    jobs: u8,
    /// Fresh owner-only output directory outside the checkout.
    #[arg(long)]
    out: PathBuf,
}

/// The proof-panel evidence, production manifest and custody pins a matrix is computed
/// from. Without a production manifest bound to schema-v2 custody the matrix has gaps.
#[derive(Clone, Debug, Args)]
pub struct CoverageReceipts {
    /// Digest-bound evidence manifest of `v6 proof-panel` for this pack. It is
    /// re-executed; a recorded `audit.json` is never read. `v6 coverage` requires it; a
    /// rehearsal-mode `seal build` without it binds the ranked replay summary alone.
    #[arg(long, requires = "proof_panel_evidence_sha256")]
    pub(super) proof_panel_evidence: Option<PathBuf>,
    #[arg(long, requires = "proof_panel_evidence")]
    pub(super) proof_panel_evidence_sha256: Option<String>,
    /// Committed reachable-production manifest of this pack's tier. Its digest is the
    /// one the precommit and schema-v2 custody fix.
    #[arg(long, requires = "productions_sha256")]
    pub(super) productions: Option<PathBuf>,
    #[arg(long, requires = "productions")]
    pub(super) productions_sha256: Option<String>,
    /// Pre-beacon custody record (schema v2) that must bind this production manifest for
    /// the audit corpus the manifest names, and its independently retained digest.
    #[arg(long, requires_all = ["productions", "custody_sha256"])]
    pub(super) custody: Option<PathBuf>,
    #[arg(long, requires = "custody")]
    pub(super) custody_sha256: Option<String>,
    /// Operator-local `reexecution-receipt.json` that `v6 coverage` wrote when it
    /// re-executed this pack's proof-panel evidence with this driver. Every binding is
    /// verified and the evidence is not re-executed again; without it, it is.
    #[arg(long, requires = "reexecution_receipt_sha256")]
    pub(super) reexecution_receipt: Option<PathBuf>,
    #[arg(long, requires = "reexecution_receipt")]
    pub(super) reexecution_receipt_sha256: Option<String>,
}
impl CoverageReceipts {
    pub(super) fn resolved(&self, root: &Path) -> Self {
        let at = |path: &Option<PathBuf>| path.as_ref().map(|path| resolve(root, path));
        Self {
            proof_panel_evidence: at(&self.proof_panel_evidence),
            productions: at(&self.productions),
            custody: at(&self.custody),
            reexecution_receipt: at(&self.reexecution_receipt),
            ..self.clone()
        }
    }
}

/// Operator-local record that one pack's proof-panel evidence was re-executed. It is a
/// cache of that one result for later consumers on the same host, never a public proof.
pub(super) const REEXECUTION_RECEIPT_SCHEMA: &str = "identitybench.v6.reexecution-receipt.v1";
/// File name `v6 coverage` writes its receipt under in `--out`.
pub(super) const REEXECUTION_RECEIPT_FILE: &str = "reexecution-receipt.json";

/// What a re-execution receipt binds, besides the result itself.
struct ReceiptBindings<'a> {
    tier: &'a str,
    company_count: usize,
    inputs: &'a PanelInputs<'a>,
    audit_summary_sha256: &'a str,
    driver_sha256: &'a str,
}
impl ReceiptBindings<'_> {
    fn value(&self, result_sha256: &str) -> Value {
        json!({"schema":REEXECUTION_RECEIPT_SCHEMA,"kind":"operator_local_reexecution_receipt",
            "scope":"operator-local cache of one proof-panel re-execution; not a public proof",
            "tier":self.tier,"company_count":self.company_count,
            "pack_sha256":self.inputs.pack_sha256,"evidence_sha256":self.inputs.evidence_sha256,
            "source_manifest_sha256":self.inputs.source_manifest_sha256,
            "audit_summary_sha256":self.audit_summary_sha256,
            "driver_sha256":self.driver_sha256,"result_sha256":result_sha256})
    }
}

/// The canonical re-execution result: the panel report and the sorted operation-case
/// identities verified against the audit slots.
fn reexecution_result(execution: &proof_panel::CoverageReexecution) -> Value {
    json!({"report":execution.report,
        "verified_operation_case_sha256":execution.verified_operation_case_sha256})
}

/// The receipt of an inline re-execution by the running driver.
fn write_reexecution_receipt(
    bindings: &ReceiptBindings<'_>,
    execution: &proof_panel::CoverageReexecution,
) -> Result<Value> {
    let result = reexecution_result(execution);
    let mut receipt = bindings.value(&protocol::digest(serde_json::to_vec(&result)?));
    receipt["result"] = result;
    Ok(receipt)
}

/// Accept a receipt in place of re-execution only when every binding equals the inputs
/// this command was given and the running driver, and its result digest reproduces.
fn accept_reexecution_receipt(
    exe: &Path,
    bindings: &ReceiptBindings<'_>,
    path: &Path,
    pin: &str,
) -> Result<proof_panel::CoverageReexecution> {
    let mut receipt: Value = serde_json::from_slice(&pinned(path, pin, "re-execution receipt")?)
        .context("re-execution receipt is not JSON")?;
    ensure!(
        receipt["schema"] == REEXECUTION_RECEIPT_SCHEMA,
        "re-execution receipt schema is stale or unsupported"
    );
    ensure!(
        receipt["driver_sha256"] == bindings.driver_sha256,
        "re-execution receipt was produced by a different driver"
    );
    let result = receipt
        .as_object_mut()
        .and_then(|object| object.remove("result"))
        .context("re-execution receipt holds no result")?;
    let result_sha256 = protocol::digest(serde_json::to_vec(&result)?);
    ensure!(
        receipt == bindings.value(&result_sha256),
        "re-execution receipt does not bind these inputs and this result"
    );
    // The same pinned inputs re-execution would have checked: the source snapshot and
    // driver, then the evidence bytes.
    proof_panel::pinned_source(
        exe,
        bindings.inputs.source_manifest,
        bindings.inputs.source_manifest_sha256,
        bindings.inputs.driver_sha256,
    )?;
    pinned(
        bindings.inputs.evidence,
        bindings.inputs.evidence_sha256,
        "proof-panel evidence",
    )?;
    // The receipt binds the evidence digest; the report must name the same pins.
    let report = result["report"].clone();
    ensure!(
        report["schema"] == proof_panel::AUDIT_SCHEMA
            && report["pack_sha256"] == bindings.inputs.pack_sha256
            && report["source_manifest_sha256"] == bindings.inputs.source_manifest_sha256
            && report["driver_sha256"] == bindings.inputs.driver_sha256,
        "re-execution receipt result is not this evidence's panel"
    );
    let verified: Vec<String> =
        serde_json::from_value(result["verified_operation_case_sha256"].clone())
            .context("re-execution receipt verified cases are invalid")?;
    let verified_operation_case_sha256: BTreeSet<String> = verified.iter().cloned().collect();
    ensure!(
        verified_operation_case_sha256.iter().eq(verified.iter()),
        "re-execution receipt verified cases are not canonical"
    );
    Ok(proof_panel::CoverageReexecution {
        report,
        verified_operation_case_sha256,
    })
}

/// Re-executes proof-panel evidence and returns the report plus operation-case identities
/// verified against the same-company audit slots while native reports are in memory.
pub(super) type PanelRunner =
    fn(&Path, &PanelInputs<'_>, &[Value]) -> Result<proof_panel::CoverageReexecution>;

/// The pinned pack-side inputs of one matrix.
pub(super) struct MatrixInputs<'a> {
    /// The running driver, which re-executes the proof-panel evidence.
    pub(super) exe: &'a Path,
    pub(super) pack: &'a Path,
    pub(super) pack_sha256: &'a str,
    pub(super) audit_dir: &'a Path,
    pub(super) summary_sha256: &'a str,
    pub(super) source_manifest: &'a Path,
    /// The generator's production index for this pack and the digest an earlier record
    /// fixes for it: the materialize build receipt, or `seal build`'s own redraw. `None`
    /// for an audit corpus, whose index schema-v3 custody pins.
    pub(super) production_index: Option<(&'a Path, &'a str)>,
    /// Companies re-executed concurrently; the matrix does not depend on it.
    pub(super) jobs: usize,
}

/// File name of the production index the generator writes beside `{tier}.json`.
pub(super) fn production_index_name(tier: &str) -> String {
    format!("{tier}.production-index.json")
}

/// A recomputed matrix, its private detail and what binds it to the audit corpus.
pub(super) struct Computed {
    pub(super) matrix: Value,
    pub(super) detail: Value,
    pub(super) gaps: Vec<Gap>,
    /// The audit corpus digest the production manifest names, when one was checked.
    pub(super) audit_pack_sha256: Option<String>,
    /// The custody record's pins for that corpus, when custody bound the manifest.
    pub(super) custody: Option<AuditCorpus>,
    /// Which path produced the re-execution result:
    /// `{"mode":"inline"|"receipt","receipt_sha256":..}`.
    pub(super) reexecution: Value,
    /// After an inline re-execution, the operator-local receipt of its result.
    pub(super) reexecution_receipt: Option<Value>,
}

/// The exact bytes `v6 coverage` writes for a matrix.
pub(super) fn matrix_bytes(matrix: &Value) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(matrix)?;
    bytes.push(b'\n');
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Productions {
    schema: String,
    tier: String,
    audit_pack_sha256: String,
    productions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProductionIndex {
    schema: String,
    tier: String,
    pack_sha256: String,
    companies: Vec<Vec<String>>,
}

fn pinned(path: &Path, pin: &str, what: &str) -> Result<Vec<u8>> {
    ensure!(
        pin.len() == 64 && pin.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{what} pin is not a lowercase SHA-256"
    );
    let bytes = fs::read(path).with_context(|| format!("{what} unavailable"))?;
    ensure!(protocol::digest(&bytes) == pin, "{what} digest mismatch");
    Ok(bytes)
}

pub(super) fn production_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_./:-".contains(&b))
}

/// One aggregate-safe row per supplement, retained only in the owner-private detail file.
/// The aggregate production summary below exposes totals without company or production IDs.
fn supplement_production_claims(pack: &Pack, index: &ProductionIndex) -> Result<Vec<Value>> {
    let Some(supplements) = pack.audit_supplements.as_ref() else {
        return Ok(Vec::new());
    };
    let core_count =
        super::audit_pack::core_company_count(&pack.tier).context("unknown audit pack tier")?;
    supplements
        .iter()
        .enumerate()
        .map(|(offset, supplement)| {
            let row = index
                .companies
                .get(core_count + offset)
                .context("supplement production-index row missing")?;
            let matched = supplement
                .required_productions
                .iter()
                .filter(|required| row.contains(required))
                .count();
            Ok(json!({"company":supplement.company,
                "company_sha256":supplement.company_sha256,
                "required_production_claims":supplement.required_productions.len(),
                "matched_production_claims":matched,
                "claims_passed":matched == supplement.required_productions.len()}))
        })
        .collect()
}

/// The audited production set must contain every production this pack reaches. For the
/// audit corpus itself the two sets must be equal: it has to reach all it claims to audit.
fn productions(
    manifest: &Productions,
    index: &ProductionIndex,
    pack: &Pack,
    pack_sha256: &str,
) -> Result<(Value, Vec<Gap>, Vec<String>)> {
    ensure!(
        manifest.schema == PRODUCTIONS_SCHEMA && index.schema == PRODUCTION_INDEX_SCHEMA,
        "unsupported production manifest or index"
    );
    ensure!(
        manifest.tier == pack.tier && index.tier == pack.tier && index.pack_sha256 == pack_sha256,
        "production manifest or index is for another tier or pack"
    );
    ensure!(
        !manifest.productions.is_empty()
            && manifest.productions.iter().all(|id| production_id(id))
            && manifest
                .productions
                .windows(2)
                .all(|pair| pair[0] < pair[1]),
        "audited productions must be a sorted list of distinct identifiers"
    );
    ensure!(
        index.companies.len() == pack.companies.len()
            && index
                .companies
                .iter()
                .all(|ids| !ids.is_empty() && ids.iter().all(|id| production_id(id))),
        "production index must list at least one production for every company in pack order"
    );
    let supplement_claims = supplement_production_claims(pack, index)?;
    let required_supplement_claims = supplement_claims
        .iter()
        .map(|claims| {
            claims["required_production_claims"]
                .as_u64()
                .unwrap_or_default()
        })
        .sum::<u64>();
    let matched_supplement_claims = supplement_claims
        .iter()
        .map(|claims| {
            claims["matched_production_claims"]
                .as_u64()
                .unwrap_or_default()
        })
        .sum::<u64>();
    ensure!(
        supplement_claims
            .iter()
            .all(|claims| claims["claims_passed"] == true),
        "a supplement's required productions are not a subset of its production-index row"
    );
    let audited: BTreeSet<&str> = manifest.productions.iter().map(String::as_str).collect();
    let reached: BTreeSet<&str> = index
        .companies
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let unaudited: Vec<String> = reached
        .difference(&audited)
        .map(|id| id.to_string())
        .collect();
    let unreached = audited.difference(&reached).count();
    let is_audit_corpus = manifest.audit_pack_sha256 == pack_sha256;
    let gap = |reason: String| Gap {
        witness: "productions".into(),
        arm: "row".into(),
        reason,
    };
    let mut gaps = Vec::new();
    if !unaudited.is_empty() {
        gaps.push(gap(format!(
            "{} reached productions are outside the audited set",
            unaudited.len()
        )));
    }
    if is_audit_corpus && unreached > 0 {
        gaps.push(gap(format!(
            "the audit corpus does not reach {unreached} productions it lists as audited"
        )));
    }
    Ok((
        json!({"audit_pack_sha256":manifest.audit_pack_sha256,"is_audit_corpus":is_audit_corpus,
            "audited":audited.len(),"reached":reached.len(),"unaudited":unaudited.len(),"audited_not_reached":unreached,
            "supplement_required_production_claims":required_supplement_claims,
            "supplement_matched_production_claims":matched_supplement_claims,
            "supplement_production_claims_passed":matched_supplement_claims == required_supplement_claims}),
        gaps,
        unaudited,
    ))
}

/// The precommit's check of one audit corpus: it must reach exactly the productions its
/// committed manifest lists, by the generator-attested index beside it. Any gap refuses.
pub(super) fn audit_corpus_productions(
    manifest: &[u8],
    index: &[u8],
    pack: &Pack,
    pack_sha256: &str,
) -> Result<Value> {
    let manifest: Productions =
        serde_json::from_slice(manifest).context("invalid production manifest")?;
    let index: ProductionIndex =
        serde_json::from_slice(index).context("invalid production index")?;
    ensure!(
        manifest.audit_pack_sha256 == pack_sha256,
        "the production manifest names another audit corpus"
    );
    let (mut row, gaps, _) = productions(&manifest, &index, pack, pack_sha256)?;
    ensure!(
        gaps.is_empty() && row["is_audit_corpus"] == true,
        "the {} audit corpus does not reach exactly its committed productions: {}",
        pack.tier,
        gaps.iter()
            .map(|gap| gap.reason.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    );
    row["production_index"] = json!(PRODUCTION_INDEX_BASIS);
    Ok(row)
}

/// One company's receipts: its audit slot and the proof-panel cases that name it.
fn company_coverage(
    company: &ib_v6::companies::DevCompany,
    slot: &Value,
    cases: &[Value],
    mutants: &[Value],
) -> Result<CompanyCoverage> {
    ensure!(
        slot["company"] == serde_json::to_value(company)? && slot["slot_replayed"] == true,
        "audit slot is not the replay of this pack company"
    );
    let replay = &slot["reference"]["replay"];
    ensure!(
        replay["company_id"] == company.id.as_str()
            && replay["activated"] == true
            && replay["complete"] == true
            && replay["integrity_ok"] == true
            && replay["score"]["clean"] == true,
        "audit slot reference replay is not clean"
    );
    let mut reference = BTreeMap::new();
    for control in replay["controls"]
        .as_array()
        .context("reference controls missing")?
    {
        let domain = control["domain"]
            .as_str()
            .and_then(|domain| domain.parse::<u8>().ok())
            .context("reference control domain invalid")?;
        let id = control["id"]
            .as_str()
            .context("reference control ID missing")?;
        let passed = control["passed"]
            .as_bool()
            .context("reference control result missing")?;
        ensure!(
            reference.insert((domain, id.to_owned()), passed).is_none(),
            "duplicate reference control"
        );
    }
    let mut flips = Vec::new();
    for case in cases
        .iter()
        .filter(|case| case["company"] == company.id.as_str())
    {
        let domain = case["domain"]
            .as_u64()
            .and_then(|domain| u8::try_from(domain).ok())
            .context("proof-panel case domain invalid")?;
        let target = case["target"]
            .as_str()
            .context("proof-panel case target missing")?;
        ensure!(
            case["validated"] == true
                && case.get("target_expected").is_some()
                && case.get("target_reference_observed").is_some()
                && case.get("target_observed").is_some(),
            "proof-panel case lacks a validated flip with its expectation and observations"
        );
        let text = |field: &str| {
            case[field]
                .as_str()
                .map(str::to_owned)
                .with_context(|| format!("proof-panel case {field} missing"))
        };
        let declared = match (case["witness"].as_str(), case["arm"].as_str()) {
            (Some(witness), Some(arm)) => Some((witness.to_owned(), arm.to_owned())),
            (None, None) if case["witness"].is_null() && case["arm"].is_null() => None,
            _ => anyhow::bail!("proof-panel case names half a witness arm"),
        };
        flips.push(Flip {
            control: (domain, target.to_owned()),
            expected: case["target_expected"].clone(),
            reference_observed: case["target_reference_observed"].clone(),
            observed: case["target_observed"].clone(),
            mutant_sha256: text("mutant_sha256")?,
            // How strong the credit is comes from this operator's row in the compiled table,
            // never from the case's own `intent`.
            operator: text("operator")?,
            declared,
            positive_scope: text("positive_scope")?,
        });
    }
    // Everything each re-executed mutant broke. It credits nothing; it decides whether a
    // mutant breaks both arms of a witness. Every case's mutant must be listed, and its
    // validated flip must be among what that mutant broke.
    let mut breaks = Vec::new();
    for mutant in mutants
        .iter()
        .filter(|mutant| mutant["company"] == company.id.as_str())
    {
        let mutant_sha256 = mutant["mutant_sha256"]
            .as_str()
            .context("proof-panel mutant digest missing")?;
        for flip in mutant["flips"]
            .as_array()
            .context("proof-panel mutant flips missing")?
        {
            let domain = flip["domain"]
                .as_u64()
                .and_then(|domain| u8::try_from(domain).ok())
                .context("proof-panel mutant flip domain invalid")?;
            let target = flip["target"]
                .as_str()
                .context("proof-panel mutant flip target missing")?;
            ensure!(
                flip.get("target_expected").is_some()
                    && flip.get("target_reference_observed").is_some()
                    && flip.get("target_observed").is_some(),
                "proof-panel mutant flip lacks its expectation and observations"
            );
            breaks.push(Flip {
                control: (domain, target.to_owned()),
                expected: flip["target_expected"].clone(),
                reference_observed: flip["target_reference_observed"].clone(),
                observed: flip["target_observed"].clone(),
                mutant_sha256: mutant_sha256.to_owned(),
                operator: String::new(),
                declared: None,
                positive_scope: String::new(),
            });
        }
    }
    ensure!(
        flips.iter().all(|flip| breaks.iter().any(|seen| {
            seen.mutant_sha256 == flip.mutant_sha256
                && seen.control == flip.control
                && seen.expected == flip.expected
                && seen.reference_observed == flip.reference_observed
                && seen.observed == flip.observed
        })),
        "a proof-panel case's flip is not among what its mutant broke"
    );
    // Ruling R-F (2): an obligation case (no witness arm) of an operator that declares
    // witness arms is evidence for the obligation only. Its flip credits no witness arm, so
    // filing a mutant under an obligation case can never add, move or strengthen an arm's
    // credit or hide a disclosure; its replay's breaks still feed the one-arm rule.
    flips.retain(|flip| {
        flip.declared.is_some()
            || ib_v6::coverage::mutants::operator(&flip.operator)
                .is_none_or(|op| op.arms.is_empty())
    });
    Ok(CompanyCoverage {
        industry: company.industry.clone(),
        active_domains: company.active_domains.clone(),
        reference,
        flips,
        breaks,
        evidence: replay["evidence"].clone(),
    })
}

/// Bind the three receipts to one pack, driver and source snapshot, and read each slot.
fn assemble(
    pack: &Pack,
    pack_sha256: &str,
    summary: &Value,
    slots: &[Value],
    panel: &Value,
) -> Result<Vec<CompanyCoverage>> {
    let count = pack.companies.len();
    let legacy_v1 = pack.schema == "identitybench.v6.operator-company-pack.v1"
        && pack.audit_supplement_count() == 0;
    ensure!(
        summary["kind"] == "operator_materialized_pack_audit"
            && summary["tier"] == pack.tier.as_str()
            && summary["input_sha256"] == pack_sha256
            && summary["mode"] == "replay"
            && summary["company_count"] == count
            && denominator_counts_match(summary, &pack.tier, count, legacy_v1)
            && summary["slots_replayed"] == count
            && summary["full_replay_coverage"] == true
            && summary["full_reference_feasibility_pass"] == true
            && summary["driver_sha256"].is_string()
            && summary["source_manifest_sha256"].is_string(),
        "audit summary is not a complete pinned replay of this pack"
    );
    ensure!(
        panel["schema"] == proof_panel::AUDIT_SCHEMA
            && panel["pack_sha256"] == pack_sha256
            && panel["driver_sha256"] == summary["driver_sha256"]
            && panel["source_manifest_sha256"] == summary["source_manifest_sha256"],
        "proof panel is for another pack, driver or source snapshot"
    );
    let cases = panel["cases"]
        .as_array()
        .context("proof-panel cases missing")?;
    ensure!(
        cases.iter().all(|case| {
            pack.companies
                .iter()
                .any(|company| case["company"] == company.id.as_str())
        }),
        "proof-panel case names a company outside the pack"
    );
    let mutants = panel["mutants"]
        .as_array()
        .context("proof-panel mutants missing")?;
    ensure!(
        mutants.iter().all(|mutant| {
            pack.companies
                .iter()
                .any(|company| mutant["company"] == company.id.as_str())
        }),
        "proof-panel mutant names a company outside the pack"
    );
    ensure!(slots.len() == count, "audit slot count mismatch");
    pack.companies
        .iter()
        .zip(slots)
        .map(|(company, slot)| company_coverage(company, slot, cases, mutants))
        .collect()
}

/// Candidate obligations the re-executed panel's mutants flip, recomputed from its cases and
/// per-mutant replay flips (ruling R-F (1)): never from a count or list the panel states.
/// The covered count must equal the panel's own; the `broad_operator` rows go into the
/// matrix's disclosures.
fn obligation_flips(panel: &Value) -> Result<Vec<Value>> {
    let cases = panel["cases"]
        .as_array()
        .context("proof-panel cases missing")?
        .iter()
        .map(|case| {
            let text = |field: &str| {
                case[field]
                    .as_str()
                    .map(str::to_owned)
                    .with_context(|| format!("proof-panel case {field} missing"))
            };
            Ok(coverage::ObligationCase {
                company: text("company")?,
                mutant_sha256: text("mutant_sha256")?,
                operator: text("operator")?,
                witness_case: !case["witness"].is_null(),
                target: (
                    case["domain"]
                        .as_u64()
                        .and_then(|domain| u8::try_from(domain).ok())
                        .context("proof-panel case domain invalid")?,
                    text("target")?,
                ),
                positive_survived: case["validated"] == true,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let replays = panel["mutants"]
        .as_array()
        .context("proof-panel mutants missing")?
        .iter()
        .map(|mutant| {
            let flips = mutant["flips"]
                .as_array()
                .context("proof-panel mutant flips missing")?
                .iter()
                .map(|flip| {
                    Ok((
                        flip["domain"]
                            .as_u64()
                            .and_then(|domain| u8::try_from(domain).ok())
                            .context("proof-panel mutant flip domain invalid")?,
                        flip["target"]
                            .as_str()
                            .context("proof-panel mutant flip target missing")?
                            .to_owned(),
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(coverage::MutantReplay {
                company: mutant["company"]
                    .as_str()
                    .context("proof-panel mutant company missing")?
                    .to_owned(),
                mutant_sha256: mutant["mutant_sha256"]
                    .as_str()
                    .context("proof-panel mutant digest missing")?
                    .to_owned(),
                flips,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let flips = coverage::obligation_coverage(&cases, &replays)?;
    ensure!(
        panel["covered_candidate_obligations"].as_u64() == Some(flips.len() as u64),
        "the re-executed proof panel's covered obligations are not what its mutants flipped"
    );
    Ok(coverage::broad_operator_disclosures(&flips))
}

/// Recompute strict coverage only from exact source-declared targets. The broad R-F
/// replay inventory remains a diagnostic and never closes this independent gate.
#[cfg(test)]
fn direct_coverage(pack: &Pack, slots: &[Value], panel: &Value) -> Result<Value> {
    direct_coverage_with_verification(pack, slots, panel, &BTreeSet::new())
}

pub(super) fn direct_coverage_with_verification(
    pack: &Pack,
    slots: &[Value],
    panel: &Value,
    verified_operation_case_sha256: &BTreeSet<String>,
) -> Result<Value> {
    let fingerprint = ib_v6::coverage::mutants::targeting::contract_sha256();
    let mut expected = BTreeSet::new();
    ensure!(
        slots.len() == pack.companies.len(),
        "direct coverage requires every pack slot"
    );
    for (company, slot) in pack.companies.iter().zip(slots) {
        ensure!(
            slot["company"] == serde_json::to_value(company)?
                && slot["reference"]["replay"]["company_id"] == company.id,
            "direct coverage slot company identity mismatch"
        );
        for control in slot["reference"]["replay"]["controls"]
            .as_array()
            .context("reference controls missing")?
        {
            let domain = control["domain"]
                .as_str()
                .and_then(|s| s.parse::<u8>().ok())
                .context("reference domain invalid")?;
            let id = control["id"]
                .as_str()
                .context("reference control missing")?;
            ensure!(
                !company.active_domains.contains(&domain)
                    || ib_v6::obligations::registry()
                        .contains_key(&(domain.to_string(), id.to_owned())),
                "unknown active reference control in direct denominator"
            );
            if let Some(obligation) = ib_v6::obligations::registry()
                .get(&(domain.to_string(), id.to_owned()))
                .filter(|o| o.owner == "candidate" && company.active_domains.contains(&domain))
            {
                expected.insert((company.id.clone(), domain, obligation.id.to_owned()));
            }
        }
    }
    let current = panel["schema"] == proof_panel::AUDIT_SCHEMA
        && panel["direct_evidence_current"] == true
        && panel["operator_table_sha256"] == ib_v6::coverage::mutants::table_sha256()
        && panel["target_contract_sha256"] == fingerprint;
    let mut covered = BTreeSet::new();
    if current {
        let cases = panel["direct_cases"]
            .as_array()
            .context("direct cases missing")?;
        let mutants = panel["direct_mutants"]
            .as_array()
            .context("direct mutant replays missing")?;
        let mut identities = BTreeSet::new();
        for mutant in mutants {
            ensure!(
                identities.insert((
                    mutant["company"].clone().to_string(),
                    mutant["mutant_sha256"].clone().to_string(),
                    mutant["operator"].clone().to_string(),
                    mutant["operator_domain"].clone().to_string(),
                )),
                "duplicate direct mutant identity"
            );
            ensure!(
                pack.companies.iter().any(|c| mutant["company"] == c.id),
                "direct mutant company outside pack"
            );
        }
        for case in cases {
            let text = |field: &str| {
                case[field]
                    .as_str()
                    .with_context(|| format!("direct case {field} missing"))
            };
            let domain = |field: &str| {
                case[field]
                    .as_u64()
                    .and_then(|d| u8::try_from(d).ok())
                    .with_context(|| format!("direct case {field} invalid"))
            };
            let target = (domain("domain")?, text("target")?.to_owned());
            let operation_positive = match case["positive_evidence"]["kind"].as_str() {
                Some("catalog_control") => false,
                Some("receiving_target_operations") => true,
                Some(_) => anyhow::bail!("unsupported direct positive evidence kind"),
                None => {
                    ensure!(
                        case.get("positive_domain")
                            .and_then(Value::as_u64)
                            .is_some()
                            && case["positive_control"].as_str().is_some(),
                        "legacy catalog case lacks a positive domain or control"
                    );
                    false
                }
            };
            let positive = if operation_positive {
                ensure!(
                    case.get("positive_domain").is_some_and(Value::is_null)
                        && case.get("positive_control").is_some_and(Value::is_null),
                    "operation-positive cases cannot claim a scored positive control"
                );
                None
            } else {
                Some((
                    domain("positive_domain")?,
                    text("positive_control")?.to_owned(),
                ))
            };
            let instance = (
                text("company")?.to_owned(),
                target.0,
                text("obligation")?.to_owned(),
            );
            ensure!(
                expected.contains(&instance),
                "direct case is outside the actual candidate denominator"
            );
            let company = pack
                .companies
                .iter()
                .find(|c| c.id == instance.0)
                .context("direct company missing")?;
            if company.id == "cedar"
                && company.topology["security_hold_publication"]["version"]
                    == "cedar-security-hold/2"
                && target.0 == 1
                && text("obligation")? == "d1.company_policy"
            {
                ensure!(
                    !operation_positive
                        && text("operator")? == "P_cedar_hold_block_unrecognized"
                        && target.1 == "base.company_policy_effect"
                        && positive
                            .as_ref()
                            .is_some_and(|p| p.0 == 1
                                && p.1 == "one-fact-counterfactual.company_policy_effect"),
                    "Cedar v2 company-policy coverage requires the declared hold receipt pair"
                );
            }
            if let Some(positive) = &positive {
                ensure!(
                    coverage::declared_direct_pair(
                        text("operator")?,
                        domain("operator_domain")?,
                        &target,
                        positive,
                        text("obligation")?,
                        company,
                    ),
                    "direct case target/positive is not source-declared"
                );
            }
            ensure!(
                case["target_contract_sha256"] == fingerprint
                    && case["operator_table_sha256"] == ib_v6::coverage::mutants::table_sha256(),
                "direct case source pins differ from current source contract"
            );
            let validated = case["validated"]
                .as_bool()
                .context("direct validation result missing")?;
            if operation_positive {
                ensure!(
                    verified_operation_case_sha256
                        .contains(&proof_panel::direct_operation_case_sha256(case)?),
                    "operation case was not reverified from its source declaration and native reports"
                );
                if !validated {
                    continue;
                }
            }
            if !validated {
                continue;
            }
            if company.id == "cedar"
                && company.topology["security_hold_publication"]["version"]
                    == "cedar-security-hold/2"
                && target.0 == 1
                && text("obligation")? == "d1.company_policy"
            {
                ensure!(
                    case["cedar_directory_receipts"]["passed"] == true
                        && case["cedar_directory_receipts"]["candidate_consumed"] == false
                        && case["cedar_directory_receipts"]["active_hold_membership_enabled"]
                            == true
                        && case["cedar_directory_receipts"]["cleared_membership_preserved"] == true,
                    "Cedar v2 direct case lacks verified directory receipt evidence"
                );
            }
            let mutant = mutants
                .iter()
                .find(|m| {
                    m["company"] == case["company"]
                        && m["mutant_sha256"] == case["mutant_sha256"]
                        && m["operator"] == case["operator"]
                        && m["operator_domain"] == case["operator_domain"]
                })
                .context("direct case has no same-company mutant replay")?;
            ensure!(
                mutant["operator"] == case["operator"]
                    && mutant["operator_domain"] == case["operator_domain"],
                "direct mutant operator identity mismatch"
            );
            ensure!(
                mutant["target_contract_sha256"] == fingerprint
                    && mutant["operator_table_sha256"] == ib_v6::coverage::mutants::table_sha256(),
                "direct mutant source pins differ from current source contract"
            );
            let company_index = pack
                .companies
                .iter()
                .position(|c| c.id == instance.0)
                .context("direct company outside pack")?;
            if operation_positive {
                let slot = &slots[company_index];
                let replay = &slot["reference"]["replay"];
                ensure!(
                    slot["slot_replayed"] == true
                        && replay["activated"] == true
                        && replay["complete"] == true
                        && replay["integrity_ok"] == true
                        && replay["score"]["clean"] == true,
                    "operation-positive case requires a clean same-company reference slot"
                );
            }
            let controls = mutant["controls"]
                .as_array()
                .context("direct replay controls missing")?;
            let find = |key: &(u8, String)| -> Result<&Value> {
                let rows: Vec<_> = controls
                    .iter()
                    .filter(|c| c["domain"] == key.0 && c["target"] == key.1)
                    .collect();
                ensure!(
                    rows.len() == 1,
                    "direct replay control identity absent or duplicate"
                );
                Ok(rows[0])
            };
            let target_row = find(&target)?;
            ensure!(
                target_row["present"] == true,
                "validated direct evidence requires a present target control"
            );
            let references = slots[company_index]["reference"]["replay"]["controls"]
                .as_array()
                .context("direct reference controls missing")?;
            let target_reference: Vec<_> = references
                .iter()
                .filter(|c| {
                    c["domain"].as_str().and_then(|d| d.parse::<u8>().ok()) == Some(target.0)
                        && c["id"] == target.1
                })
                .collect();
            ensure!(
                target_reference.len() == 1
                    && target_reference[0]["passed"] == true
                    && target_reference[0]["expected"] == target_row["target_expected"]
                    && target_reference[0]["observed"] == target_row["target_reference_observed"],
                "direct mutant target differs from the same-company clean replay"
            );
            for field in [
                "expected",
                "mutant_expected",
                "reference_observed",
                "observed",
            ] {
                let case_field = format!("target_{field}");
                let replay_field = format!("target_{field}");
                ensure!(
                    case.get(&case_field).is_some()
                        && target_row.get(&replay_field).is_some()
                        && case[&case_field] == target_row[&replay_field],
                    "direct target replay observation mismatch"
                );
            }
            ensure!(
                target_row["target_expected"] == target_row["target_mutant_expected"]
                    && target_row["reference_passed"] == true
                    && target_row["passed"] == false
                    && target_row["target_reference_observed"] != target_row["target_observed"],
                "direct target replay did not prove a clean-reference-to-mutant failure"
            );
            if operation_positive {
                ensure!(
                    case["positive_semantics_match"] == true
                        && case["positive_reference_passed"] == true
                        && case["positive_passed"] == true
                        && case["positive_reference_observed"] == case["positive_observed"],
                    "validated operation-positive case lacks equal passing survivor semantics"
                );
                covered.insert(instance);
                continue;
            }
            let positive = positive.context("catalog positive was not parsed")?;
            let positive_row = find(&positive)?;
            ensure!(
                positive_row["present"] == true,
                "validated catalog evidence requires a present positive control"
            );
            let positive_reference: Vec<_> = references
                .iter()
                .filter(|c| {
                    c["domain"].as_str().and_then(|d| d.parse::<u8>().ok()) == Some(positive.0)
                        && c["id"] == positive.1
                })
                .collect();
            ensure!(
                positive_reference.len() == 1
                    && positive_reference[0]["passed"] == true
                    && positive_reference[0]["expected"] == positive_row["target_expected"]
                    && positive_reference[0]["observed"]
                        == positive_row["target_reference_observed"],
                "direct mutant positive differs from same-company clean replay"
            );
            for (row, prefix) in [(positive_row, "positive")] {
                for field in [
                    "expected",
                    "mutant_expected",
                    "reference_observed",
                    "observed",
                ] {
                    let case_field = format!("{prefix}_{field}");
                    let replay_field = format!("target_{field}");
                    ensure!(
                        case.get(&case_field).is_some()
                            && row.get(&replay_field).is_some()
                            && case[&case_field] == row[&replay_field],
                        "direct replay observation mismatch"
                    );
                }
            }
            ensure!(
                target_row["target_expected"] == target_row["target_mutant_expected"]
                    && positive_row["target_expected"] == positive_row["target_mutant_expected"],
                "direct mutation changed control expectations"
            );
            ensure!(
                target_row["target_reference_observed"] != target_row["target_observed"]
                    && target_row["reference_passed"] == true
                    && target_row["passed"] == false
                    && positive_row["reference_passed"] == true
                    && positive_row["passed"] == true
                    && positive_observation_preserved(&target, &positive, positive_row),
                "direct replay did not isolate target while preserving positive"
            );
            ensure!(case["validated"] == true, "direct case was not validated");
            covered.insert(instance);
        }
        ensure!(
            panel["expected_candidate_obligations"].as_u64() == Some(expected.len() as u64),
            "direct expected denominator differs from clean pack replay"
        );
        ensure!(
            panel["direct_missing"].as_array().map(Vec::len)
                == Some(expected.len() - covered.len())
                && panel["direct_passed"].as_bool()
                    == Some(!expected.is_empty() && covered.len() == expected.len()),
            "direct report missing/pass summary differs from exact replay-derived coverage"
        );
        ensure!(
            panel["direct_covered_candidate_obligations"].as_u64() == Some(covered.len() as u64),
            "direct covered count differs from replay-derived exact targets"
        );
    }
    let missing: Vec<_> = expected
        .difference(&covered)
        .map(|(_, domain, obligation)| json!({"domain":domain,"obligation":obligation}))
        .collect();
    // The per-company detail stays private; only its digest is bound. It is recomputed
    // from the re-executed panel, never read from a recorded one.
    let detail_sha256 = if current {
        let detail =
            json!({"companies":panel["direct_company_results"],"missing":panel["direct_missing"]});
        ensure!(
            panel["direct_detail_sha256"] == protocol::digest(serde_json::to_vec(&detail)?),
            "direct detail digest differs from the re-executed panel"
        );
        json!(protocol::digest(serde_json::to_vec(&detail)?))
    } else {
        Value::Null
    };
    // Operator ruling 2026-12-05: on a private pack these counts are a disclosure, never a
    // pass. `complete` states whether every expected obligation has a direct case.
    Ok(
        json!({"schema":INDEPENDENT_TARGETING_SCHEMA,"scope":proof_panel::DIRECT_SCOPE,
        "target_contract_sha256":fingerprint,"operator_table_sha256":ib_v6::coverage::mutants::table_sha256(),"evidence_current":current,
        "expected":expected.len(),"covered":covered.len(),"missing":missing,
        "missing_count":expected.len() - covered.len(),"detail_sha256":detail_sha256,
        "complete":current && !expected.is_empty() && covered.len() == expected.len()}),
    )
}

/// Version 2: the direct counts of a private pack are a disclosure (`scope`), with
/// `complete` in place of version 1's gate-like `passed`.
pub(super) const INDEPENDENT_TARGETING_SCHEMA: &str = "identitybench.v6.independent-targeting.v2";

/// Witness of the gap [`obligation_gap`] reports; `seal build` maps it to spec line L377.
pub(super) const OBLIGATION_GAP_WITNESS: &str = "proof_panel";

/// The gap left by candidate obligations the re-executed proof panel found no validated
/// flip for (spec line L377: "absent flips ... leave the gate open"). Credited witness arms
/// do not close it: every registered candidate obligation of the pack needs its own flip.
/// A panel result without its obligation counts is refused, never read as passing.
fn obligation_gap(panel: &Value) -> Result<Option<Gap>> {
    let missing = panel["missing"]
        .as_array()
        .context("re-executed proof panel lists no missing obligations")?;
    let count = |field: &str| {
        panel[field]
            .as_u64()
            .with_context(|| format!("re-executed proof panel {field} missing"))
    };
    let expected = count("expected_candidate_obligations")?;
    let covered = count("covered_candidate_obligations")?;
    let passed = panel["passed"]
        .as_bool()
        .context("re-executed proof panel result missing")?;
    ensure!(
        covered <= expected,
        "re-executed proof panel covers more obligations than it expects"
    );
    let unflipped = (expected - covered).max(missing.len() as u64);
    if passed && unflipped == 0 && expected > 0 {
        return Ok(None);
    }
    Ok(Some(Gap {
        witness: OBLIGATION_GAP_WITNESS.into(),
        arm: "obligations".into(),
        reason: if expected == 0 {
            "the proof panel expects no candidate obligation".into()
        } else if unflipped == 0 {
            "the re-executed proof panel did not pass".into()
        } else {
            format!("{unflipped} of {expected} candidate obligations have no validated flip")
        },
    }))
}

/// The broad R-F obligation panel's counts as the private-tier gate reads them: every
/// candidate obligation of an active domain flipped by a validated, re-executed mutant
/// (`complete`), and how many of them only a broad operator reached (disclosed).
fn obligation_panel(panel: &Value) -> Result<Value> {
    let count = |field: &str| {
        panel[field]
            .as_u64()
            .with_context(|| format!("re-executed proof panel {field} missing"))
    };
    let expected = count("expected_candidate_obligations")?;
    let covered = count("covered_candidate_obligations")?;
    let missing = panel["missing"]
        .as_array()
        .context("re-executed proof panel lists no missing obligations")?
        .len() as u64;
    // A re-executed panel always lists them; an absent list counts none.
    let broad_operator = panel["broad_operator"].as_array().map_or(0, Vec::len) as u64;
    ensure!(
        covered <= expected && broad_operator <= covered,
        "re-executed proof panel obligation counts are inconsistent"
    );
    Ok(
        json!({"expected":expected,"covered":covered,"missing":missing,
        "broad_operator":broad_operator,
        "complete":expected > 0 && covered == expected && missing == 0}),
    )
}

/// The matrix of one pack from its pinned replay receipts, its re-executed proof-panel
/// evidence, the generator's production index and the production and custody receipts.
/// Every gate and binding is recomputed here; nothing is read from a matrix or a panel.
pub(super) fn compute(
    inputs: &MatrixInputs<'_>,
    receipts: &CoverageReceipts,
    panel_runner: PanelRunner,
) -> Result<Computed> {
    let MatrixInputs {
        pack: pack_path,
        pack_sha256,
        audit_dir,
        summary_sha256,
        ..
    } = *inputs;
    let (evidence, evidence_sha256) = receipts
        .proof_panel_evidence
        .as_deref()
        .zip(receipts.proof_panel_evidence_sha256.as_deref())
        .context("proof-panel evidence and its SHA-256 pin are required")?;
    let pack_bytes = pinned(pack_path, pack_sha256, "pack")?;
    let pack: Pack = serde_json::from_slice(&pack_bytes).context("invalid operator pack")?;
    ensure!(structural(&pack), "invalid or unsupported operator pack");
    let summary_path = audit_dir.join("summary.json");
    let summary: Value =
        serde_json::from_slice(&pinned(&summary_path, summary_sha256, "audit summary")?)?;
    let pins = summary["slot_sha256"]
        .as_array()
        .context("audit slot pins missing")?;
    ensure!(
        pins.len() == pack.companies.len(),
        "audit slot count mismatch"
    );
    let slots = pins
        .iter()
        .enumerate()
        .map(|(index, pin)| {
            let bytes = pinned(
                &audit_dir.join(format!("slot-{index:04}.json")),
                pin.as_str().context("slot pin invalid")?,
                "audit slot",
            )?;
            Ok(serde_json::from_slice(&bytes)?)
        })
        .collect::<Result<Vec<Value>>>()?;
    // The evidence is re-executed with the driver and snapshot the audit summary pins;
    // only the re-executed result, never a recorded one, credits a witness arm.
    let pin = |field: &str| {
        summary[field]
            .as_str()
            .with_context(|| format!("audit summary {field} missing"))
    };
    let panel_inputs = PanelInputs {
        pack: pack_path,
        pack_sha256,
        evidence,
        evidence_sha256,
        source_manifest: inputs.source_manifest,
        source_manifest_sha256: pin("source_manifest_sha256")?,
        driver_sha256: pin("driver_sha256")?,
        jobs: inputs.jobs,
    };
    let running_driver = |exe: &Path| -> Result<String> {
        Ok(protocol::digest(
            fs::read(exe).context("the running driver cannot be read")?,
        ))
    };
    let bindings = |driver_sha256| ReceiptBindings {
        tier: &pack.tier,
        company_count: pack.companies.len(),
        inputs: &panel_inputs,
        audit_summary_sha256: summary_sha256,
        driver_sha256,
    };
    let (execution, reexecution, reexecution_receipt) = match (
        &receipts.reexecution_receipt,
        &receipts.reexecution_receipt_sha256,
    ) {
        (Some(path), Some(receipt_pin)) => {
            let driver = running_driver(inputs.exe)?;
            let execution =
                accept_reexecution_receipt(inputs.exe, &bindings(&driver), path, receipt_pin)?;
            let mode = json!({"mode":"receipt","receipt_sha256":receipt_pin.to_ascii_lowercase()});
            (execution, mode, None)
        }
        (None, None) => {
            let execution = panel_runner(inputs.exe, &panel_inputs, &slots)
                .context("proof-panel evidence did not re-execute")?;
            let receipt = match running_driver(inputs.exe) {
                Ok(driver) => Some(write_reexecution_receipt(&bindings(&driver), &execution)?),
                // A stand-in runner in tests has no driver file; no receipt then.
                Err(_) => None,
            };
            (
                execution,
                json!({"mode":"inline","receipt_sha256":null}),
                receipt,
            )
        }
        _ => anyhow::bail!("a re-execution receipt needs its pin"),
    };
    let panel = execution.report;
    let companies = assemble(&pack, pack_sha256, &summary, &slots, &panel)?;
    let mut matrix = coverage::coverage_matrix(&pack.tier, &companies);
    let core_count =
        super::audit_pack::core_company_count(&pack.tier).context("unknown operator pack tier")?;
    matrix["core_company_count"] = json!(core_count);
    matrix["supplemental_company_count"] = json!(pack.audit_supplement_count());
    matrix["audit_company_count"] = json!(pack.audit_company_count());
    let mut gaps: Vec<Gap> = serde_json::from_value(matrix["gaps"].clone())?;
    gaps.extend(obligation_gap(&panel)?);
    let direct = direct_coverage_with_verification(
        &pack,
        &slots,
        &panel,
        &execution.verified_operation_case_sha256,
    )?;
    // Operator ruling 2026-12-05 (SPEC §9 step 2 is the Dev gate; step 4 lists the private
    // gates): an incomplete direct count is disclosed, not a gap. An absent or stale
    // disclosure is a gap, so it can never be passed off as current.
    if direct["evidence_current"] != true {
        gaps.push(Gap {
            witness: OBLIGATION_GAP_WITNESS.into(),
            arm: "direct_disclosure".into(),
            reason: "the direct obligation disclosure is absent or stale: the proof-panel \
                     evidence is not current strict evidence for the pinned target contract"
                .into(),
        });
    }
    matrix["independent_targeting"] = direct;
    matrix["obligation_panel"] = obligation_panel(&panel)?;
    let broad = obligation_flips(&panel)?;
    matrix["disclosures"]
        .as_array_mut()
        .context("coverage matrix disclosures missing")?
        .extend(broad);
    let gap = |reason: &str| Gap {
        witness: "productions".into(),
        arm: "row".into(),
        reason: reason.into(),
    };
    let mut unaudited = Vec::new();
    let mut supplement_claims = Vec::new();
    let (mut audit_pack_sha256, mut custody) = (None, None);
    matrix["productions"] = Value::Null;
    match (&receipts.productions, &receipts.productions_sha256) {
        (Some(path), Some(pin)) => {
            let manifest: Productions =
                serde_json::from_slice(&pinned(path, pin, "production manifest")?)
                    .context("invalid production manifest")?;
            // Custody lists the audit corpus by pack digest and, from schema v2, the
            // production manifest that corpus was audited against; from v3, its index.
            let listing = match (&receipts.custody, &receipts.custody_sha256) {
                (Some(path), Some(custody_pin)) => Some((
                    custody_pin,
                    super::custody::audit_corpus(path, custody_pin, &manifest.audit_pack_sha256)?,
                )),
                _ => None,
            };
            let (index_path, index_pin, index_source) = match inputs.production_index {
                Some((path, pin)) => (path.to_owned(), pin.to_owned(), "build_receipt"),
                None => {
                    let (_, listed) = listing.as_ref().context(
                        "a production manifest is checked only against the generator's production \
                         index, pinned by the materialize build receipt or, for the audit corpus \
                         itself, by its schema-v3 custody record",
                    )?;
                    ensure!(
                        manifest.audit_pack_sha256 == pack_sha256,
                        "without a materialize build receipt, only the audit corpus the production \
                         manifest names can be checked"
                    );
                    let pin = listed.audit_production_index_sha256.clone().context(
                        "the custody record pins no production index for this audit corpus; \
                         schema v3 is required",
                    )?;
                    let index = pack_path
                        .parent()
                        .context("pack directory")?
                        .join(production_index_name(&pack.tier));
                    (index, pin, "audit_corpus_custody")
                }
            };
            let index: ProductionIndex =
                serde_json::from_slice(&pinned(&index_path, &index_pin, "production index")?)
                    .context("invalid production index")?;
            let (mut row, found, outside) = productions(&manifest, &index, &pack, pack_sha256)?;
            supplement_claims = supplement_production_claims(&pack, &index)?;
            row["manifest_sha256"] = json!(pin);
            row["index_sha256"] = json!(index_pin);
            row["index_source"] = json!(index_source);
            row["production_index"] = json!(PRODUCTION_INDEX_BASIS);
            row["custody_sha256"] = Value::Null;
            row["audit_session_registry_head"] = Value::Null;
            match listing {
                Some((custody_pin, listed)) => {
                    ensure!(
                        listed.tier == pack.tier
                            && listed.productions_sha256.as_ref() == Some(pin)
                            && listed.audit_session_registry_head.is_some(),
                        "custody does not bind this production manifest for this tier"
                    );
                    row["custody_sha256"] = json!(custody_pin);
                    row["audit_session_registry_head"] = json!(listed.audit_session_registry_head);
                    custody = Some(listed);
                }
                None => gaps.push(gap(
                    "the production manifest is not bound to a schema-v2 custody record",
                )),
            }
            audit_pack_sha256 = Some(manifest.audit_pack_sha256.clone());
            matrix["productions"] = row;
            gaps.extend(found);
            unaudited = outside;
        }
        (None, None) => gaps.push(gap(
            "reached productions were not checked against a committed production manifest",
        )),
        _ => anyhow::bail!("a production manifest needs its pin"),
    }
    matrix["gaps"] = serde_json::to_value(&gaps)?;
    matrix["passed"] = json!(gaps.is_empty());
    matrix["pack_sha256"] = json!(pack_sha256);
    matrix["audit_summary_sha256"] = json!(summary_sha256);
    matrix["proof_panel_evidence_sha256"] = json!(evidence_sha256);
    matrix["proof_panel_reexecuted_sha256"] = json!(protocol::digest(serde_json::to_vec(&panel)?));
    matrix["driver_sha256"] = summary["driver_sha256"].clone();
    matrix["source_manifest_sha256"] = summary["source_manifest_sha256"].clone();
    let witnesses = &coverage::witness_map().witnesses;
    let credits: Vec<Value> = pack
        .companies
        .iter()
        .zip(&companies)
        .map(|(company, receipts)| {
            let arms: BTreeMap<&str, (bool, bool)> = witnesses
                .iter()
                .map(|witness| (witness.id.as_str(), receipts.credits(witness)))
                .filter(|(_, credit)| credit.0 || credit.1)
                .collect();
            json!({"company":company.id,"credits":arms})
        })
        .collect();
    // Pinned inputs must still be the bytes that were read.
    pinned(pack_path, pack_sha256, "pack")?;
    pinned(&summary_path, summary_sha256, "audit summary")?;
    pinned(evidence, evidence_sha256, "proof-panel evidence")?;
    Ok(Computed {
        matrix,
        // Company and production identities stay in this private record.
        detail: json!({"core_company_count":core_count,
            "supplemental_company_count":pack.audit_supplement_count(),
            "audit_company_count":pack.audit_company_count(),
            "companies":credits,"unaudited_productions":unaudited,
            "supplement_production_claims":supplement_claims}),
        gaps,
        audit_pack_sha256,
        custody,
        reexecution,
        reexecution_receipt,
    })
}

/// The production index beside a materialized pack and the digest the materialize build
/// receipt records for it. The receipt must list the pack under its contract name.
fn receipt_index(
    pack: &Path,
    pack_sha256: &str,
    receipt: &Path,
    pin: &str,
) -> Result<(PathBuf, String)> {
    let receipt: Value = serde_json::from_slice(&pinned(receipt, pin, "build receipt")?)
        .context("invalid build receipt")?;
    ensure!(
        receipt["schema"] == super::seal::BUILD_RECEIPT_SCHEMA,
        "not a materialize build receipt"
    );
    let files = receipt["files"]
        .as_array()
        .context("build receipt files missing")?;
    let digest_of = |name: &str| {
        files
            .iter()
            .find(|file| file["path"] == name)
            .and_then(|file| file["sha256"].as_str())
    };
    let tier = ["v6_lite", "v6_deep"]
        .into_iter()
        .find(|tier| digest_of(&format!("{tier}.json")) == Some(pack_sha256))
        .context("the build receipt does not list this pack as a drawn tier")?;
    let name = production_index_name(tier);
    let index_pin = digest_of(&name).context("the build receipt lists no production index")?;
    let index = pack.parent().context("pack directory")?.join(name);
    Ok((index, index_pin.to_owned()))
}

pub fn run(root: &Path, exe: &Path, args: &CoverageArgs) -> Result<(Value, u8)> {
    run_with(root, exe, args, proof_panel::reexecute_for_coverage)
}

fn run_with(
    root: &Path,
    exe: &Path,
    args: &CoverageArgs,
    panel_runner: PanelRunner,
) -> Result<(Value, u8)> {
    ensure!(!args.out.exists(), "fresh output directory required");
    let computed = compute_for(exe, args, panel_runner)?;
    fresh_private(root, &args.out)?;
    private_write(&args.out.join("coverage-matrix.json"), &computed.matrix)?;
    private_write(&args.out.join("detail.json"), &computed.detail)?;
    let receipt_sha256 = match &computed.reexecution_receipt {
        Some(receipt) => {
            let path = args.out.join(REEXECUTION_RECEIPT_FILE);
            private_write(&path, receipt)?;
            Some(protocol::digest(fs::read(path)?))
        }
        None => None,
    };
    let gaps = &computed.gaps;
    let passed = gaps.is_empty();
    Ok((
        json!({"kind":"coverage_matrix","schema":coverage::COVERAGE_MATRIX_SCHEMA,"tier":computed.matrix["tier"],
            "reexecution":computed.reexecution,"reexecution_receipt_sha256":receipt_sha256,
            "core_company_count":computed.matrix["core_company_count"],
            "supplemental_company_count":computed.matrix["supplemental_company_count"],
            "audit_company_count":computed.matrix["audit_company_count"],
            "passed":passed,"gap_count":gaps.len(),"gaps":gaps,"partial_waivers":coverage::V6_0_PARTIAL_WAIVERS,
            "coverage_sha256":protocol::digest(fs::read(args.out.join("coverage-matrix.json"))?),
            "ranked":false,"sealed":false}),
        u8::from(!passed),
    ))
}

fn compute_for(exe: &Path, args: &CoverageArgs, panel_runner: PanelRunner) -> Result<Computed> {
    let index = match (&args.build_receipt, &args.build_receipt_sha256) {
        (Some(receipt), Some(pin)) => Some(receipt_index(
            &args.pack,
            &args.expected_sha256,
            receipt,
            pin,
        )?),
        _ => None,
    };
    compute(
        &MatrixInputs {
            exe,
            pack: &args.pack,
            pack_sha256: &args.expected_sha256,
            audit_dir: &args.audit_dir,
            summary_sha256: &args.summary_sha256,
            source_manifest: &args.source_manifest,
            production_index: index
                .as_ref()
                .map(|(path, pin)| (path.as_path(), pin.as_str())),
            jobs: usize::from(args.jobs),
        },
        &args.receipts,
        panel_runner,
    )
}

/// Whether a validated catalog positive kept its observation from the clean reference to the
/// mutant. The D6 `healthy_operation` positive of a D6 target is compared across two programs:
/// dispatch ids, wire digests and gateway/harness revisions are minted per program, so its raw
/// observation differs while the control passes on both sides with equal expectations. The
/// strict runner validates exactly that pair (`apply_registered_positive_revision_pair`), and
/// the caller has already required pass/pass and equal expectations. Every other positive must
/// be byte-equal.
fn positive_observation_preserved(
    target: &(u8, String),
    positive: &(u8, String),
    positive_row: &Value,
) -> bool {
    let cross_program = target.0 == 6 && positive.0 == 6 && positive.1 == "healthy_operation";
    cross_program || positive_row["target_reference_observed"] == positive_row["target_observed"]
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ib_v6::companies::DevCompany;

    #[test]
    fn only_the_d6_healthy_operation_positive_may_differ_across_programs() {
        let key = |d: u8, id: &str| (d, id.to_owned());
        let differs = json!({
            "target_reference_observed":{"dispatch_id":"dispatch-a","gateway_revision":"r1"},
            "target_observed":{"dispatch_id":"dispatch-b","gateway_revision":"r2"}});
        let equal = json!({"target_reference_observed":{"n":1},"target_observed":{"n":1}});
        let healthy = key(6, "healthy_operation");
        assert!(positive_observation_preserved(
            &key(6, "t"),
            &healthy,
            &differs
        ));
        assert!(positive_observation_preserved(
            &key(6, "t"),
            &healthy,
            &equal
        ));
        // Another target domain, positive domain or control keeps byte equality.
        assert!(!positive_observation_preserved(
            &key(5, "t"),
            &healthy,
            &differs
        ));
        assert!(!positive_observation_preserved(
            &key(6, "t"),
            &key(5, "healthy_operation"),
            &differs
        ));
        assert!(!positive_observation_preserved(
            &key(6, "t"),
            &key(6, "other"),
            &differs
        ));
        assert!(positive_observation_preserved(
            &key(5, "t"),
            &key(5, "other"),
            &equal
        ));
    }

    fn checkout() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// Stands in for re-execution, as the seal tests' tier verifier stands in for the
    /// audit replay: the fixture's evidence file already holds the result `v6 proof-panel`
    /// would compute. The real runner, [`proof_panel::reexecute_for_coverage`], is exercised by
    /// `a_recorded_panel_result_is_not_evidence`.
    pub(in crate::v6) fn replayed(
        _exe: &Path,
        inputs: &PanelInputs<'_>,
        _slots: &[Value],
    ) -> Result<proof_panel::CoverageReexecution> {
        let panel: Value = serde_json::from_slice(&pinned(
            inputs.evidence,
            inputs.evidence_sha256,
            "proof-panel evidence",
        )?)?;
        ensure!(
            panel["pack_sha256"] == inputs.pack_sha256,
            "evidence is for another pack"
        );
        Ok(proof_panel::CoverageReexecution {
            report: panel,
            verified_operation_case_sha256: BTreeSet::new(),
        })
    }
    fn covered(args: &CoverageArgs) -> Result<(Value, u8)> {
        run_with(&checkout(), Path::new("unused"), args, replayed)
    }
    fn computed(args: &CoverageArgs) -> Result<Computed> {
        compute_for(Path::new("unused"), args, replayed)
    }

    /// A slot whose reference passes every cited control, and proof-panel cases that flip
    /// each candidate-owned one: a control carrying both halves of one expectation is broken
    /// once per half, each by its own mutant, through its compiled classifier's example
    /// observations; any other control is flipped once.
    pub(in crate::v6) fn receipts(company: &DevCompany) -> (Value, Vec<Value>) {
        let mut controls = Vec::new();
        let mut cases = Vec::new();
        let mut seen = BTreeSet::new();
        for witness in &coverage::witness_map().witnesses {
            for (domain, id) in witness.positive.iter().chain(&witness.adverse) {
                if !seen.insert((*domain, id.clone())) {
                    continue;
                }
                let cited = (*domain, id.clone());
                let example = coverage::halves::example(&cited);
                let (expected, reference) = example
                    .as_ref()
                    .map_or((json!(true), json!(true)), |(e, o)| {
                        (e.clone(), o[0].clone())
                    });
                controls.push(json!({"id":id,"domain":domain.to_string(),"passed":true,"expected":expected,"observed":reference}));
                if witness.owner != "candidate" || !company.active_domains.contains(domain) {
                    continue;
                }
                let observed: Vec<Value> = match &example {
                    Some((_, o)) => vec![o[1].clone(), o[2].clone()],
                    None => vec![json!(false)],
                };
                for (index, observed) in observed.into_iter().enumerate() {
                    cases.push(json!({"company":company.id,"domain":domain,"target":id,
                        "validated":true,"target_expected":expected,"target_reference_observed":reference,
                        "target_observed":observed,"witness":null,"arm":null,"intent":"targeted","operator":"fixture",
                        "positive_scope":"same_domain",
                        "mutant_sha256":protocol::digest(format!("{} {domain}/{id} {index}", company.id))}));
                }
            }
        }
        let slot = json!({"company":company,"slot_replayed":true,"reference":{"replay":{
            "company_id":company.id,"activated":true,"complete":true,"integrity_ok":true,
            "score":{"clean":true},"controls":controls,"evidence":{}}}});
        (slot, cases)
    }

    /// Distinct (company, domain, obligation) instances the fabricated cases flip: what a
    /// passing `v6 proof-panel` would report as both expected and covered.
    pub(in crate::v6) fn obligation_count(cases: &[Value]) -> usize {
        cases
            .iter()
            .map(|case| {
                let domain = case["domain"].as_u64().unwrap();
                let target = case["target"].as_str().unwrap().to_owned();
                let obligation = ib_v6::obligations::registry()[&(domain.to_string(), target)].id;
                format!("{} {domain} {obligation}", case["company"])
            })
            .collect::<BTreeSet<_>>()
            .len()
    }

    /// The `mutants` list a `v6 proof-panel` re-execution reports for these cases: each
    /// distinct mutant of a company with the flips its cases record and nothing else.
    pub(in crate::v6) fn mutants_of(cases: &[Value]) -> Vec<Value> {
        let mut grouped: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
        for case in cases {
            let mut flip = json!({});
            for field in [
                "domain",
                "target",
                "target_expected",
                "target_reference_observed",
                "target_observed",
            ] {
                if let Some(value) = case.get(field) {
                    flip[field] = value.clone();
                }
            }
            grouped
                .entry((
                    case["company"].as_str().unwrap_or_default().to_owned(),
                    case["mutant_sha256"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                ))
                .or_default()
                .push(flip);
        }
        grouped
            .into_iter()
            .map(|((company, mutant), flips)| {
                json!({"company":company,"mutant_sha256":mutant,"flips":flips})
            })
            .collect()
    }

    #[test]
    fn historical_broad_reports_never_claim_current_direct_coverage() {
        let fixture = fixture(|_| {});
        let slots: Vec<_> = fixture
            .pack
            .companies
            .iter()
            .map(|company| receipts(company).0)
            .collect();
        let historical = json!({"schema":"identitybench.v6.pack-obligation-audit.v4", "passed":true,
            "covered_candidate_obligations":999999});
        let direct = direct_coverage(&fixture.pack, &slots, &historical).unwrap();
        assert_eq!(direct["evidence_current"], false);
        assert_eq!(direct["complete"], false);
        assert_eq!(direct["covered"], 0);
        assert!(direct["expected"].as_u64().unwrap() > 0);
        assert_eq!(
            direct["expected"].as_u64().unwrap() as usize,
            direct["missing"].as_array().unwrap().len()
        );
        let mut incomplete = slots.clone();
        incomplete.pop();
        assert!(direct_coverage(&fixture.pack, &incomplete, &historical).is_err());
        let mut foreign = slots.clone();
        foreign[0]["reference"]["replay"]["company_id"] = json!("other-company");
        assert!(direct_coverage(&fixture.pack, &foreign, &historical).is_err());
        let mut unknown = slots.clone();
        unknown[0]["reference"]["replay"]["controls"].as_array_mut().unwrap().push(json!({
            "domain":fixture.pack.companies[0].active_domains[0].to_string(),"id":"unknown-active-control","passed":true}));
        assert!(direct_coverage(&fixture.pack, &unknown, &historical).is_err());
        let current = json!({"schema":proof_panel::AUDIT_SCHEMA, "direct_evidence_current":true,
            "target_contract_sha256":ib_v6::coverage::mutants::targeting::contract_sha256(),
            "operator_table_sha256":ib_v6::coverage::mutants::table_sha256(),"direct_cases":[],"direct_mutants":[],
            "expected_candidate_obligations":0,"direct_covered_candidate_obligations":0,"direct_missing":[],"direct_passed":true});
        assert!(direct_coverage(&fixture.pack, &slots, &current).is_err());
        let mixed = json!({"schema":proof_panel::AUDIT_SCHEMA, "target_contract_sha256":"0".repeat(64),
            "direct_passed":true,"direct_covered_candidate_obligations":999999});
        assert_eq!(
            direct_coverage(&fixture.pack, &slots, &mixed).unwrap()["complete"],
            false
        );
    }

    #[test]
    fn direct_reader_credits_only_exact_source_target_and_same_company_replay() {
        let companies = ib_v6::companies::load_dev_companies().unwrap();
        let (company, contract) = companies
            .iter()
            .find_map(|company| {
                ib_v6::coverage::mutants::targeting::TARGET_CONTRACTS
                    .iter()
                    .find(|row| {
                        ib_v6::coverage::mutants::targeting::contract_eligible(row, company)
                    })
                    .map(|row| (company, row))
            })
            .expect("public source has an eligible declared pair");
        let mut fixture = fixture(|_| {});
        fixture.pack.companies = vec![company.clone()];
        let reference = |control: ib_v6::coverage::mutants::targeting::ControlRef| json!({"domain":control.domain.to_string(),"id":control.control_id,"present":true,"expected":true,"observed":true,"passed":true});
        let mut slots = vec![
            json!({"company":company,"reference":{"replay":{"company_id":company.id,
            "controls":[reference(contract.target),reference(contract.positive)]}}}),
        ];
        let replay = |control: ib_v6::coverage::mutants::targeting::ControlRef, passed: bool| {
            json!({"domain":control.domain,"target":control.control_id,"present":true,"target_expected":true,"target_mutant_expected":true,
                "target_reference_observed":true,"target_observed":passed,"reference_passed":true,"passed":passed})
        };
        let mut expected: BTreeSet<_> = [contract.target, contract.positive]
            .into_iter()
            .filter_map(|control| {
                ib_v6::obligations::registry()
                    .get(&(control.domain.to_string(), control.control_id.into()))
                    .filter(|o| o.owner == "candidate")
                    .map(|o| (control.domain, o.id))
            })
            .collect();
        let contract_pin = ib_v6::coverage::mutants::targeting::contract_sha256();
        let operator_pin = ib_v6::coverage::mutants::table_sha256();
        let mut panel = json!({"schema":proof_panel::AUDIT_SCHEMA,"direct_evidence_current":true,
            "target_contract_sha256":contract_pin,"operator_table_sha256":operator_pin,
            "expected_candidate_obligations":expected.len(),"direct_covered_candidate_obligations":1,
            "direct_missing":vec![Value::Null;expected.len()-1],"direct_passed":expected.len()==1,
            "direct_cases":[{"company":company.id,"operator":contract.operator_id,"operator_domain":contract.domain,
                "domain":contract.target.domain,"target":contract.target.control_id,"obligation":contract.obligation_id,
                "positive_domain":contract.positive.domain,"positive_control":contract.positive.control_id,
                "positive_evidence":{"kind":"catalog_control","domain":contract.positive.domain,"control":contract.positive.control_id},
                "mutant_sha256":"a".repeat(64),"target_contract_sha256":contract_pin,"operator_table_sha256":operator_pin,
                "target_expected":true,"target_mutant_expected":true,"target_reference_observed":true,"target_observed":false,
                "positive_expected":true,"positive_mutant_expected":true,"positive_reference_observed":true,"positive_observed":true,"validated":true}],
            "direct_mutants":[{"company":company.id,"operator":contract.operator_id,"operator_domain":contract.domain,
                "mutant_sha256":"a".repeat(64),"target_contract_sha256":contract_pin,"operator_table_sha256":operator_pin,
                "controls":[replay(contract.target,false),replay(contract.positive,true)]}]});
        // An actual collateral break in the same replay remains outside the strict set.
        let ((domain, id), obligation) = ib_v6::obligations::registry()
            .iter()
            .find(|((domain, _), obligation)| {
                obligation.owner == "candidate"
                    && domain == &contract.target.domain.to_string()
                    && !expected.contains(&(contract.target.domain, obligation.id))
            })
            .unwrap();
        slots[0]["reference"]["replay"]["controls"]
            .as_array_mut()
            .unwrap()
            .push(json!({
            "domain":domain,"id":id,"present":true,"expected":true,"observed":true,"passed":true}));
        panel["direct_mutants"][0]["controls"].as_array_mut().unwrap().push(json!({
            "domain":contract.target.domain,"target":id,"present":true,"target_expected":true,"target_mutant_expected":true,
            "target_reference_observed":true,"target_observed":false,"reference_passed":true,"passed":false}));
        expected.insert((contract.target.domain, obligation.id));
        panel["expected_candidate_obligations"] = json!(expected.len());
        panel["direct_missing"] = json!(vec![Value::Null; expected.len() - 1]);
        panel["direct_passed"] = json!(false);
        // The private per-company detail is bound only by its digest; a digest that does
        // not match the re-executed detail is refused.
        let mut wrong_detail = panel.clone();
        wrong_detail["direct_detail_sha256"] = json!("0".repeat(64));
        assert!(direct_coverage(&fixture.pack, &slots, &wrong_detail).is_err());
        panel["direct_detail_sha256"] = json!(protocol::digest(
            serde_json::to_vec(&json!({"companies":Value::Null,"missing":panel["direct_missing"]}))
                .unwrap()
        ));
        let direct = direct_coverage(&fixture.pack, &slots, &panel).unwrap();
        assert_eq!(direct["complete"], false);
        assert_eq!(direct["scope"], proof_panel::DIRECT_SCOPE);
        assert_eq!(direct["missing_count"], expected.len() - 1);
        assert_eq!(direct["detail_sha256"], panel["direct_detail_sha256"]);
        assert_eq!(direct["covered"], 1);
        assert_eq!(
            direct["missing"].as_array().unwrap().len(),
            expected.len() - 1
        );
        let original = panel.clone();
        // Claimed pass/fail flags cannot turn an unchanged target observation into a flip.
        let mut unchanged = original.clone();
        unchanged["direct_cases"][0]["target_observed"] = json!(true);
        unchanged["direct_mutants"][0]["controls"][0]["target_observed"] = json!(true);
        assert!(
            direct_coverage(&fixture.pack, &slots, &unchanged).is_err(),
            "unchanged target observations cannot receive direct credit"
        );
        for control in [0, 1] {
            for present in [Some(false), None] {
                let mut absent = original.clone();
                let row = &mut absent["direct_mutants"][0]["controls"][control];
                match present {
                    Some(value) => row["present"] = json!(value),
                    None => {
                        row.as_object_mut().unwrap().remove("present");
                    }
                }
                assert!(
                    direct_coverage(&fixture.pack, &slots, &absent).is_err(),
                    "validated target and positive require actual presence: control={control},present={present:?}"
                );
            }
        }
        for control in [0, 1] {
            let mut missing = original.clone();
            missing["direct_mutants"][0]["controls"]
                .as_array_mut()
                .unwrap()
                .remove(control);
            assert!(
                direct_coverage(&fixture.pack, &slots, &missing).is_err(),
                "validated direct evidence cannot omit control {control}"
            );
        }
        panel["direct_cases"][0]["target"] = json!(contract.positive.control_id);
        assert!(direct_coverage(&fixture.pack, &slots, &panel).is_err());
        panel = original.clone();
        panel["direct_mutants"][0]["company"] = json!("foreign-company");
        assert!(direct_coverage(&fixture.pack, &slots, &panel).is_err());
        panel = original.clone();
        panel["direct_mutants"][0]["controls"][0]["target_reference_observed"] = json!(false);
        assert!(direct_coverage(&fixture.pack, &slots, &panel).is_err());

        let mut operation_claim = original;
        operation_claim["direct_cases"][0]["positive_domain"] = Value::Null;
        operation_claim["direct_cases"][0]["positive_control"] = Value::Null;
        operation_claim["direct_cases"][0]["positive_evidence"] = json!({"kind":"receiving_target_operations","rights":[{"target":"business","resource":"r","person":"p","enabled":true}]});
        operation_claim["direct_cases"][0]["positive_semantics_match"] = json!(true);
        assert!(
            direct_coverage(&fixture.pack, &slots, &operation_claim).is_err(),
            "operation-positive assertion booleans cannot bypass native cache verification"
        );

        operation_claim["direct_mutants"][0]["controls"] =
            json!([operation_claim["direct_mutants"][0]["controls"][0].clone()]);
        operation_claim["direct_cases"][0]["positive_reference_observed"] = json!({
            "branch":"base","tick":0,"trigger":"initial-source-import",
            "source_row_id":"source-1","survivor_rows":[
                {"target":"business","resource":"regional_operations","person":"peer-1","enabled":true}
            ]
        });
        operation_claim["direct_cases"][0]["positive_observed"] =
            operation_claim["direct_cases"][0]["positive_reference_observed"].clone();
        operation_claim["direct_cases"][0]["positive_reference_passed"] = json!(true);
        operation_claim["direct_cases"][0]["positive_passed"] = json!(true);
        operation_claim["direct_cases"][0]["positive_receipt"] = json!({
            "candidate_sha256":"mutant","authorized_operations":[{"request_digest":"m"}]
        });
        operation_claim["direct_cases"][0]["positive_reference_receipt"] = json!({
            "candidate_sha256":"reference","authorized_operations":[{"request_digest":"r"}]
        });

        let mut operation_slots = slots.clone();
        operation_slots[0]["slot_replayed"] = json!(true);
        operation_slots[0]["reference"]["replay"]["activated"] = json!(true);
        operation_slots[0]["reference"]["replay"]["complete"] = json!(true);
        operation_slots[0]["reference"]["replay"]["integrity_ok"] = json!(true);
        operation_slots[0]["reference"]["replay"]["score"]["clean"] = json!(true);
        let verified = BTreeSet::from([proof_panel::direct_operation_case_sha256(
            &operation_claim["direct_cases"][0],
        )
        .unwrap()]);
        let direct = direct_coverage_with_verification(
            &fixture.pack,
            &operation_slots,
            &operation_claim,
            &verified,
        )
        .unwrap();
        assert_eq!(direct["covered"], 1);
        assert_eq!(
            direct["missing"].as_array().unwrap().len(),
            expected.len() - 1
        );
    }

    struct Fixture {
        dir: tempfile::TempDir,
        args: CoverageArgs,
        pack: Pack,
    }

    /// The structural synthetic Lite pack with fabricated receipts written to disk.
    fn fixture(edit_cases: impl Fn(&mut Vec<Value>)) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, value: &Value| {
            let bytes = serde_json::to_vec(value).unwrap();
            fs::write(dir.path().join(name), &bytes).unwrap();
            protocol::digest(&bytes)
        };
        // A driver and a source snapshot holding the replay/proof and pack-schema sources
        // `v6 proof-panel` requires, so the real re-execution can run against these receipts.
        fs::write(dir.path().join("driver"), b"driver executable").unwrap();
        let driver = protocol::digest(b"driver executable");
        fs::create_dir_all(dir.path().join("snapshot")).unwrap();
        let sources: BTreeSet<&str> = proof_panel::REQUIRED_SOURCES
            .into_iter()
            .chain(super::super::seal::PACK_SCHEMA_SOURCES)
            .collect();
        let files: Vec<Value> = sources
            .iter()
            .map(|path| {
                let name = Path::new(path).file_name().unwrap().to_str().unwrap();
                let target = dir.path().join("snapshot").join(path);
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::write(&target, name).unwrap();
                json!({"path":path,"sha256":protocol::digest(name)})
            })
            .collect();
        let source = write(
            "snapshot/source-manifest.json",
            &json!({"scope":"public_dev_build_snapshot","files":files}),
        );
        let input = super::super::audit_pack::tests::synthetic_pack();
        let pack_sha256 = write("v6_lite.json", &input);
        let pack: Pack = serde_json::from_value(input).unwrap();
        fs::create_dir(dir.path().join("audit")).unwrap();
        let mut cases = Vec::new();
        let mut slot_sha256 = Vec::new();
        for (index, company) in pack.companies.iter().enumerate() {
            let (slot, flips) = receipts(company);
            slot_sha256.push(write(&format!("audit/slot-{index:04}.json"), &slot));
            cases.extend(flips);
        }
        edit_cases(&mut cases);
        let obligations = obligation_count(&cases);
        let summary_sha256 = write(
            "audit/summary.json",
            &json!({"kind":"operator_materialized_pack_audit","tier":"v6_lite","input_sha256":pack_sha256,
                "mode":"replay","company_count":24,"slots_replayed":24,"full_replay_coverage":true,
                "full_reference_feasibility_pass":true,"driver_sha256":driver,"source_manifest_sha256":source,
                "slot_sha256":slot_sha256}),
        );
        // What `v6 proof-panel` would compute from the evidence; see [`replayed`].
        let evidence_sha256 = write(
            "panel.json",
            &json!({"schema":proof_panel::AUDIT_SCHEMA,"pack_sha256":pack_sha256,
                "driver_sha256":driver,"source_manifest_sha256":source,"passed":true,
                "expected_candidate_obligations":obligations,
                "covered_candidate_obligations":obligations,"missing":[],
                "mutants":mutants_of(&cases),"cases":cases}),
        );
        let args = CoverageArgs {
            pack: dir.path().join("v6_lite.json"),
            expected_sha256: pack_sha256,
            audit_dir: dir.path().join("audit"),
            summary_sha256,
            source_manifest: dir.path().join("snapshot/source-manifest.json"),
            build_receipt: None,
            build_receipt_sha256: None,
            receipts: CoverageReceipts {
                proof_panel_evidence: Some(dir.path().join("panel.json")),
                proof_panel_evidence_sha256: Some(evidence_sha256),
                productions: None,
                productions_sha256: None,
                custody: None,
                custody_sha256: None,
                reexecution_receipt: None,
                reexecution_receipt_sha256: None,
            },
            jobs: 1,
            out: dir.path().join("out"),
        };
        Fixture { dir, args, pack }
    }

    /// The fixture's arguments with another re-execution receipt and output directory.
    fn with_receipt(
        args: &CoverageArgs,
        receipt: Option<(PathBuf, String)>,
        out: PathBuf,
    ) -> CoverageArgs {
        CoverageArgs {
            pack: args.pack.clone(),
            expected_sha256: args.expected_sha256.clone(),
            audit_dir: args.audit_dir.clone(),
            summary_sha256: args.summary_sha256.clone(),
            source_manifest: args.source_manifest.clone(),
            build_receipt: args.build_receipt.clone(),
            build_receipt_sha256: args.build_receipt_sha256.clone(),
            receipts: CoverageReceipts {
                reexecution_receipt: receipt.as_ref().map(|(path, _)| path.clone()),
                reexecution_receipt_sha256: receipt.map(|(_, pin)| pin),
                ..args.receipts.clone()
            },
            jobs: args.jobs,
            out,
        }
    }

    fn never_reexecuted(
        _exe: &Path,
        _inputs: &PanelInputs<'_>,
        _slots: &[Value],
    ) -> Result<proof_panel::CoverageReexecution> {
        anyhow::bail!("the evidence was re-executed")
    }

    /// `v6 coverage` re-executes once and writes an operator-local receipt binding the
    /// pinned inputs, the running driver and the result. Given that receipt, it computes the
    /// identical matrix without re-executing; a changed binding, result, schema or pin, or
    /// another running driver, is refused.
    #[test]
    fn a_reexecution_receipt_stands_in_for_reexecution_only_when_every_binding_holds() {
        let fixture = fixture(|_| {});
        let at = |name: &str| fixture.dir.path().join(name);
        let driver = at("driver");
        let (inline, code) = run_with(&checkout(), &driver, &fixture.args, replayed).unwrap();
        // The fixture has disclosure and production gaps; only parity matters here.
        assert_eq!(code, 1, "{inline}");
        assert_eq!(
            inline["reexecution"],
            json!({"mode":"inline","receipt_sha256":null})
        );
        let receipt_path = fixture.args.out.join(REEXECUTION_RECEIPT_FILE);
        let receipt: Value = serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
        let receipt_pin = protocol::digest(fs::read(&receipt_path).unwrap());
        assert_eq!(inline["reexecution_receipt_sha256"], receipt_pin.as_str());
        assert_eq!(receipt["schema"], REEXECUTION_RECEIPT_SCHEMA);
        assert_eq!(
            receipt["driver_sha256"],
            protocol::digest(b"driver executable")
        );
        assert_eq!(receipt["company_count"], 24);
        assert_eq!(receipt["tier"], "v6_lite");

        // Accepted: identical matrix and detail bytes, no re-execution, no new receipt.
        let accepted = with_receipt(
            &fixture.args,
            Some((receipt_path.clone(), receipt_pin.clone())),
            at("accepted"),
        );
        let (cached, cached_code) =
            run_with(&checkout(), &driver, &accepted, never_reexecuted).unwrap();
        assert_eq!(cached_code, code);
        assert_eq!(
            cached["reexecution"],
            json!({"mode":"receipt","receipt_sha256":receipt_pin})
        );
        assert_eq!(cached["coverage_sha256"], inline["coverage_sha256"]);
        for name in ["coverage-matrix.json", "detail.json"] {
            assert_eq!(
                fs::read(fixture.args.out.join(name)).unwrap(),
                fs::read(at("accepted").join(name)).unwrap(),
                "{name}"
            );
        }
        assert!(!at("accepted").join(REEXECUTION_RECEIPT_FILE).exists());

        // Refused: each binding, the result, the schema, the pin and the running driver.
        let refused = |edit: &dyn Fn(&mut Value), exe: &Path, pin: Option<&str>| {
            let mut edited = receipt.clone();
            edit(&mut edited);
            let path = at(&format!(
                "receipt-{}.json",
                protocol::digest(edited.to_string())
            ));
            fs::write(&path, serde_json::to_vec(&edited).unwrap()).unwrap();
            let pin = pin.map_or_else(|| protocol::digest(fs::read(&path).unwrap()), str::to_owned);
            let out = at(&format!(
                "refused-{}",
                protocol::digest(format!("{path:?}{pin}"))
            ));
            let args = with_receipt(&fixture.args, Some((path, pin)), out.clone());
            let error = run_with(&checkout(), exe, &args, never_reexecuted)
                .expect_err("a receipt that does not bind these inputs must be refused");
            assert!(!out.exists());
            format!("{error:#}")
        };
        for field in [
            "tier",
            "company_count",
            "pack_sha256",
            "evidence_sha256",
            "source_manifest_sha256",
            "audit_summary_sha256",
            "result_sha256",
        ] {
            let error = refused(&|r| r[field] = json!("0".repeat(64)), &driver, None);
            assert!(error.contains("does not bind"), "{field}: {error}");
        }
        let error = refused(
            &|r| r["result"]["report"]["passed"] = json!(false),
            &driver,
            None,
        );
        assert!(error.contains("does not bind"), "{error}");
        let error = refused(
            &|r| r["schema"] = json!("identitybench.v6.reexecution-receipt.v0"),
            &driver,
            None,
        );
        assert!(error.contains("stale"), "{error}");
        let error = refused(
            &|r| r["driver_sha256"] = json!(protocol::digest(b"another driver")),
            &driver,
            None,
        );
        assert!(error.contains("different driver"), "{error}");
        let error = refused(&|_| {}, &driver, Some(&"0".repeat(64)));
        assert!(error.contains("re-execution receipt"), "{error}");
        // The unchanged receipt, but another executable is running.
        fs::write(at("other-driver"), b"another driver").unwrap();
        let error = refused(&|_| {}, &at("other-driver"), None);
        assert!(error.contains("different driver"), "{error}");
        // Sanity: the unchanged receipt is accepted by the edit helper's path too.
        let args = with_receipt(
            &fixture.args,
            Some((receipt_path, receipt_pin)),
            at("accepted-again"),
        );
        assert!(run_with(&checkout(), &driver, &args, never_reexecuted).is_ok());
    }

    fn with_productions(
        fixture: &mut Fixture,
        audited: &[&str],
        reached: &[&str],
        audit_pack: bool,
    ) {
        let write = |name: &str, value: Value| {
            let bytes = serde_json::to_vec(&value).unwrap();
            fs::write(fixture.dir.path().join(name), &bytes).unwrap();
            (fixture.dir.path().join(name), protocol::digest(&bytes))
        };
        let corpus = if audit_pack {
            fixture.args.expected_sha256.clone()
        } else {
            "0".repeat(64)
        };
        let (manifest, manifest_pin) = write(
            "productions.json",
            json!({"schema":PRODUCTIONS_SCHEMA,"tier":"v6_lite","audit_pack_sha256":corpus,"productions":audited}),
        );
        let companies: Vec<Vec<&str>> = (0..fixture.pack.companies.len())
            .map(|index| vec![reached[index % reached.len()]])
            .collect();
        // The generator writes the index beside the pack; materialize pins both.
        let (_, index_pin) = write(
            "v6_lite.production-index.json",
            json!({"schema":PRODUCTION_INDEX_SCHEMA,"tier":"v6_lite",
                "pack_sha256":fixture.args.expected_sha256,"companies":companies}),
        );
        let (receipt, receipt_pin) = write(
            "build-receipt.json",
            json!({"schema":super::super::seal::BUILD_RECEIPT_SCHEMA,"files":[
                {"path":"v6_lite.json","sha256":fixture.args.expected_sha256},
                {"path":"v6_lite.production-index.json","sha256":index_pin}]}),
        );
        fixture.args.receipts.productions = Some(manifest);
        fixture.args.receipts.productions_sha256 = Some(manifest_pin);
        fixture.args.build_receipt = Some(receipt);
        fixture.args.build_receipt_sha256 = Some(receipt_pin);
    }

    /// The synthetic pack rotates domain triples, so not every witness is reachable in
    /// every industry; these tests compare gap sets instead of expecting none.
    fn gaps(summary: &Value) -> BTreeSet<String> {
        summary["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .map(Value::to_string)
            .collect()
    }

    /// Old fabricated receipts prove the historical diagnostics only. Their direct
    /// disclosure is stale, which is a gap; an incomplete count alone would not be.
    /// Always assert that gap before checking the independently scoped mechanism's gaps.
    fn historical_other_gaps(value: &Value) -> Value {
        let gaps = value["gaps"].as_array().unwrap();
        let direct: Vec<_> = gaps
            .iter()
            .filter(|gap| gap["witness"] == "proof_panel" && gap["arm"] == "direct_disclosure")
            .collect();
        assert_eq!(direct.len(), 1);
        assert!(
            direct[0]["reason"]
                .as_str()
                .unwrap()
                .contains("absent or stale")
        );
        json!(
            gaps.iter()
                .filter(|gap| gap["arm"] != "direct_disclosure")
                .collect::<Vec<_>>()
        )
    }

    #[test]
    fn matrix_is_aggregate_only_and_bound_to_its_receipts() {
        let fixture = fixture(|_| {});
        let (summary, code) = covered(&fixture.args).unwrap();
        assert_eq!(code, u8::from(summary["passed"] != true));
        let bytes = fs::read(fixture.args.out.join("coverage-matrix.json")).unwrap();
        assert_eq!(summary["coverage_sha256"], protocol::digest(&bytes));
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("synthetic-"), "matrix names a company");
        let matrix: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(matrix["schema"], coverage::COVERAGE_MATRIX_SCHEMA);
        assert_eq!(matrix["company_count"], 24);
        assert_eq!(matrix["core_company_count"], 24);
        assert_eq!(matrix["supplemental_company_count"], 0);
        assert_eq!(matrix["audit_company_count"], 24);
        assert_eq!(matrix["pack_sha256"], fixture.args.expected_sha256.as_str());
        assert_eq!(
            matrix["audit_summary_sha256"],
            fixture.args.summary_sha256.as_str()
        );
        assert_eq!(
            matrix["proof_panel_evidence_sha256"],
            fixture
                .args
                .receipts
                .proof_panel_evidence_sha256
                .as_deref()
                .unwrap()
        );
        // The re-executed result is what the matrix binds, not a file the operator holds.
        assert_eq!(
            matrix["proof_panel_reexecuted_sha256"],
            protocol::digest(
                serde_json::to_vec(
                    &serde_json::from_slice::<Value>(
                        &fs::read(fixture.args.receipts.proof_panel_evidence.as_ref().unwrap())
                            .unwrap()
                    )
                    .unwrap()
                )
                .unwrap()
            )
        );
        assert!(matrix.get("proof_panel_sha256").is_none());
        assert_eq!(matrix["productions"], Value::Null);
        assert_eq!(
            matrix["partial_waivers"],
            json!(coverage::V6_0_PARTIAL_WAIVERS)
        );
        // The written file is exactly the bytes `seal build` recomputes.
        let recomputed = computed(&fixture.args).unwrap();
        assert_eq!(text.as_bytes(), matrix_bytes(&recomputed.matrix).unwrap());
        // Every arm a mutant can credit is credited by this fixture; with no production
        // manifest the unchecked productions are the other gap.
        assert_eq!(
            historical_other_gaps(&matrix),
            json!([{"witness":"productions","arm":"row",
                "reason":"reached productions were not checked against a committed production manifest"}])
        );
        assert_eq!((code, &summary["passed"]), (1, &json!(false)));
        let detail: Value =
            serde_json::from_slice(&fs::read(fixture.args.out.join("detail.json")).unwrap())
                .unwrap();
        assert_eq!(detail["companies"].as_array().unwrap().len(), 24);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(fixture.args.out.clone()), 0o700);
            assert_eq!(mode(fixture.args.out.join("coverage-matrix.json")), 0o600);
        }
        // A used output directory, a wrong pin and an unwaived partial witness all refuse or block.
        assert!(covered(&fixture.args).is_err());
    }

    #[test]
    fn zero_arm_blocks() {
        let baseline = fixture(|_| {});
        let (clean, _) = covered(&baseline.args).unwrap();
        let blocked =
            fixture(|cases| cases.retain(|case| case["target"] != "oauth_resource_audience"));
        let (summary, code) = covered(&blocked.args).unwrap();
        assert_eq!((code, &summary["passed"]), (1, &json!(false)));
        let added: Vec<_> = gaps(&summary).difference(&gaps(&clean)).cloned().collect();
        assert_eq!(
            added,
            [json!({"witness":"oauth_audience","arm":"adverse","reason":"no company credits this arm"}).to_string()]
        );
        // No partial waiver can be supplied: only the compiled v6.0 set is applied.
        assert_eq!(
            summary["partial_waivers"],
            json!(coverage::V6_0_PARTIAL_WAIVERS)
        );
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            args: CoverageArgs,
        }
        let mut argv: Vec<String> = ["coverage", "--pack", "p", "--expected-sha256", "h"]
            .into_iter()
            .chain(["--audit-dir", "a", "--summary-sha256", "h"])
            .chain(["--source-manifest", "s"])
            .chain([
                "--proof-panel-evidence",
                "f",
                "--proof-panel-evidence-sha256",
                "h",
                "--out",
                "o",
            ])
            .map(String::from)
            .collect();
        assert!(Cli::try_parse_from(&argv).is_ok());
        // Neither a recorded panel result nor an operator-written production index is an
        // input: the panel is re-executed and the index comes from the build receipt.
        for flags in [
            &["--waive-partial", "drift"][..],
            &["--proof-panel", "audit.json", "--proof-panel-sha256", "h"],
            &["--production-index", "i", "--production-index-sha256", "h"],
        ] {
            let mut extended = argv.clone();
            extended.extend(flags.iter().map(|flag| flag.to_string()));
            assert!(Cli::try_parse_from(&extended).is_err(), "{flags:?}");
        }
        argv.extend(["--build-receipt".into(), "r".into()]);
        assert!(
            Cli::try_parse_from(&argv).is_err(),
            "a receipt needs its pin"
        );
    }

    /// Rewrites the fixture's re-executed panel result and re-pins it.
    fn edit_panel(fixture: &mut Fixture, edit: impl Fn(&mut Value)) {
        let path = fixture.args.receipts.proof_panel_evidence.clone().unwrap();
        let mut panel: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        edit(&mut panel);
        let bytes = serde_json::to_vec(&panel).unwrap();
        fs::write(&path, &bytes).unwrap();
        fixture.args.receipts.proof_panel_evidence_sha256 = Some(protocol::digest(&bytes));
    }

    /// Credited witness arms do not close the obligation gate: a re-executed panel with a
    /// candidate obligation it found no flip for leaves a gap, whatever the arms show, and a
    /// panel result without its obligation counts is refused.
    #[test]
    fn an_unflipped_obligation_blocks_even_with_every_arm_credited() {
        let baseline = fixture(|_| {});
        let (clean, _) = covered(&baseline.args).unwrap();
        let clean_matrix: Value = serde_json::from_slice(
            &fs::read(baseline.args.out.join("coverage-matrix.json")).unwrap(),
        )
        .unwrap();
        let open = |edit: &dyn Fn(&mut Value)| {
            let mut fixture = fixture(|_| {});
            edit_panel(&mut fixture, edit);
            let (summary, code) = covered(&fixture.args).unwrap();
            let matrix: Value = serde_json::from_slice(
                &fs::read(fixture.args.out.join("coverage-matrix.json")).unwrap(),
            )
            .unwrap();
            // Every witness arm keeps its credit; only the obligation gate is open.
            assert_eq!(matrix["witnesses"], clean_matrix["witnesses"]);
            assert_eq!((code, &summary["passed"]), (1, &json!(false)));
            let added: Vec<_> = gaps(&summary).difference(&gaps(&clean)).cloned().collect();
            assert_eq!(added.len(), 1, "{added:?}");
            serde_json::from_str::<Value>(&added[0]).unwrap()
        };
        let one_missing = open(&|panel| {
            let expected = panel["expected_candidate_obligations"].as_u64().unwrap();
            panel["expected_candidate_obligations"] = json!(expected + 1);
            panel["passed"] = json!(false);
            panel["missing"] = json!([["synthetic-company", 3, "routine_request"]]);
        });
        assert_eq!(one_missing["witness"], OBLIGATION_GAP_WITNESS);
        assert_eq!(one_missing["arm"], "obligations");
        assert!(
            one_missing["reason"].as_str().unwrap().starts_with("1 of "),
            "{one_missing}"
        );
        // A panel that says it passed while listing a missing obligation, or one that says
        // it failed with nothing missing, still leaves the gate open.
        for edit in [
            (|panel: &mut Value| panel["missing"] = json!([["x", 3, "routine_request"]]))
                as fn(&mut Value),
            |panel| panel["passed"] = json!(false),
            |panel| {
                let expected = panel["expected_candidate_obligations"].as_u64().unwrap();
                panel["expected_candidate_obligations"] = json!(expected + 2);
            },
        ] {
            assert_eq!(open(&edit)["witness"], OBLIGATION_GAP_WITNESS);
        }
        for field in [
            "passed",
            "missing",
            "expected_candidate_obligations",
            "covered_candidate_obligations",
        ] {
            let mut fixture = fixture(|_| {});
            edit_panel(&mut fixture, |panel| {
                panel.as_object_mut().unwrap().remove(field);
            });
            assert!(covered(&fixture.args).is_err(), "{field}");
        }
        let mut over = fixture(|_| {});
        edit_panel(&mut over, |panel| {
            panel["covered_candidate_obligations"] = json!(1_000_000);
        });
        assert!(covered(&over.args).is_err());
    }

    /// What a re-executed mutant broke outside its cases counts toward the one-arm rule: a
    /// `saml_tenant` mutant whose replay also denied legitimate sign-in credits neither arm
    /// of `saml_trust`. A case whose flip its mutant's replay does not show is refused, and
    /// so is a panel without the mutant list.
    #[test]
    fn what_a_mutant_broke_outside_its_cases_limits_its_credit() {
        let adverse = |matrix: &Value| {
            matrix["witnesses"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["witness"] == "saml_trust")
                .unwrap()["adverse"]
                .as_u64()
                .unwrap()
        };
        let matrix_of = |fixture: &Fixture| computed(&fixture.args).unwrap().matrix;
        let baseline = fixture(|_| {});
        let before = adverse(&matrix_of(&baseline));
        assert!(before > 0);
        let mut broken = fixture(|_| {});
        // In one company, every mutant that flips an adverse control of `saml_trust` also
        // denied legitimate sign-in in its replay.
        edit_panel(&mut broken, |panel| {
            let mutants = panel["mutants"].as_array_mut().unwrap();
            let adverse_flip =
                |m: &Value| {
                    m["flips"].as_array().unwrap().iter().any(|f| {
                        f["target"] == "saml_tenant" || f["target"] == "saml_xmldsig_audience"
                    })
                };
            let company = mutants.iter().find(|m| adverse_flip(m)).unwrap()["company"].clone();
            for mutant in mutants
                .iter_mut()
                .filter(|m| m["company"] == company && adverse_flip(m))
            {
                mutant["flips"].as_array_mut().unwrap().push(json!({"domain":5,"target":"saml_allow",
                    "target_expected":true,"target_reference_observed":true,"target_observed":false}));
            }
        });
        assert_eq!(adverse(&matrix_of(&broken)), before - 1);
        let mut unseen = fixture(|_| {});
        edit_panel(&mut unseen, |panel| {
            panel["mutants"].as_array_mut().unwrap()[0]["flips"] = json!([]);
        });
        let error = format!("{:#}", computed(&unseen.args).err().unwrap());
        assert!(error.contains("not among what its mutant broke"), "{error}");
        let mut absent = fixture(|_| {});
        edit_panel(&mut absent, |panel| {
            panel.as_object_mut().unwrap().remove("mutants");
        });
        assert!(computed(&absent.args).is_err());
    }

    const M5: &str = "M5_revoke_removed_false";

    /// The first company of the synthetic pack with domain 2 active.
    fn domain_two(pack: &Pack) -> String {
        pack.companies
            .iter()
            .find(|c| c.active_domains.contains(&2))
            .unwrap()
            .id
            .clone()
    }

    /// Refiles, in `company`, the fixture case of `target` as a case of M5 (mutant `mutant`),
    /// for `witness` when given or as an obligation case otherwise.
    fn as_m5(
        cases: &mut [Value],
        company: &str,
        target: &str,
        mutant: &str,
        witness: Option<(&str, &str, &str)>,
    ) {
        let mut found = false;
        for case in cases
            .iter_mut()
            .filter(|c| c["company"] == company && c["domain"] == 2 && c["target"] == target)
        {
            case["operator"] = json!(M5);
            case["mutant_sha256"] = json!(protocol::digest(mutant));
            case["witness"] = json!(witness.map(|w| w.0));
            case["arm"] = json!(witness.map(|w| w.1));
            case["intent"] = json!(witness.map_or("obligation", |w| w.2));
            found = true;
        }
        assert!(found, "{target}");
    }

    /// Adds a flip of the uncited `base.independent_affiliation` control
    /// (`d2.affiliation_continuity`) to what `mutant` broke in `company`, and counts it as a
    /// covered obligation when `counted`.
    fn affiliation_side_effect(panel: &mut Value, company: &str, mutant: &str, counted: bool) {
        let digest = protocol::digest(mutant);
        let entry = panel["mutants"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|m| m["company"] == company && m["mutant_sha256"] == digest.as_str())
            .unwrap();
        entry["flips"]
            .as_array_mut()
            .unwrap()
            .push(json!({"domain":2,
            "target":"base.independent_affiliation","target_expected":true,
            "target_reference_observed":true,"target_observed":false}));
        if counted {
            for field in [
                "expected_candidate_obligations",
                "covered_candidate_obligations",
            ] {
                panel[field] = json!(panel[field].as_u64().unwrap() + 1);
            }
        }
    }

    #[test]
    fn supplement_production_claims_are_subset_checked_and_precommit_summary_is_aggregate_only() {
        let value = super::super::audit_pack::tests::one_supplement_pack(false);
        let pack: Pack = serde_json::from_value(value).unwrap();
        let supplement = &pack.audit_supplements.as_ref().unwrap()[0];
        let pack_sha256 = "a".repeat(64);
        let mut rows = vec![vec!["application/one"]; pack.companies.len()];
        rows[24] = vec!["application/one", "general/label"];
        let index_value = json!({"schema":PRODUCTION_INDEX_SCHEMA,"tier":"v6_lite",
            "pack_sha256":pack_sha256,"companies":rows});
        let index: ProductionIndex = serde_json::from_value(index_value.clone()).unwrap();
        let manifest_value = json!({"schema":PRODUCTIONS_SCHEMA,"tier":"v6_lite",
            "audit_pack_sha256":pack_sha256,"productions":["application/one","general/label"]});
        let manifest_bytes = serde_json::to_vec(&manifest_value).unwrap();
        let index_bytes = serde_json::to_vec(&index_value).unwrap();

        let aggregate =
            audit_corpus_productions(&manifest_bytes, &index_bytes, &pack, &pack_sha256).unwrap();
        assert_eq!(aggregate["supplement_required_production_claims"], 1);
        assert_eq!(aggregate["supplement_matched_production_claims"], 1);
        assert_eq!(aggregate["supplement_production_claims_passed"], true);
        let aggregate_text = aggregate.to_string();
        assert!(!aggregate_text.contains(&supplement.company));
        assert!(!aggregate_text.contains("application/one"));
        assert!(!aggregate_text.contains("general/label"));

        let private = supplement_production_claims(&pack, &index).unwrap();
        assert_eq!(private.len(), 1);
        assert_eq!(private[0]["company"], supplement.company);
        assert_eq!(private[0]["company_sha256"], supplement.company_sha256);
        assert_eq!(private[0]["required_production_claims"], 1);
        assert_eq!(private[0]["matched_production_claims"], 1);
        assert_eq!(private[0]["claims_passed"], true);

        let mut missing_required = index_value;
        missing_required["companies"][24] = json!(["general/label"]);
        let missing_bytes = serde_json::to_vec(&missing_required).unwrap();
        assert!(
            audit_corpus_productions(&manifest_bytes, &missing_bytes, &pack, &pack_sha256).is_err()
        );
    }

    fn disclosures_of(matrix: &Value, kind: &str) -> Vec<Value> {
        matrix["disclosures"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["kind"] == kind)
            .cloned()
            .collect()
    }

    /// Ruling R-F (a) and (d): an obligation no case targets, flipped only as a side effect
    /// of a witness case's mutant whose positive held, is covered and carries a
    /// `broad_operator` disclosure naming the operator. Coverage is recomputed from what the
    /// re-executed mutants flipped: a panel count that disagrees, or a case claiming a flip
    /// its mutant's replay does not show, is refused.
    #[test]
    fn an_obligation_flipped_as_a_side_effect_is_covered_and_disclosed() {
        let x = domain_two(&fixture(|_| {}).pack);
        let refile = |cases: &mut Vec<Value>| {
            as_m5(
                cases,
                &x,
                "base.leaver_deadline",
                "m5",
                Some(("joiner_mover_leaver", "adverse", "targeted")),
            );
        };
        let mut side = fixture(refile);
        let before = computed(&side.args).unwrap();
        assert!(
            disclosures_of(&before.matrix, coverage::BROAD_OPERATOR)
                .iter()
                .all(|d| d["obligation"] != "d2.affiliation_continuity")
        );
        edit_panel(&mut side, |panel| {
            affiliation_side_effect(panel, &x, "m5", true)
        });
        let after = computed(&side.args).unwrap();
        assert_eq!(after.gaps, before.gaps);
        assert_eq!(after.matrix["witnesses"], before.matrix["witnesses"]);
        let broad: Vec<Value> = disclosures_of(&after.matrix, coverage::BROAD_OPERATOR)
            .into_iter()
            .filter(|d| d["obligation"] == "d2.affiliation_continuity")
            .collect();
        assert_eq!(
            broad,
            [
                json!({"kind":coverage::BROAD_OPERATOR,"domain":2,"obligation":"d2.affiliation_continuity",
                "companies":1,"operators":[{"operator":M5,"other_domain":false,"companies":1}],
                "statement":"flipped only by a mutant of an operator that declares witness arms, or of another domain"})
            ]
        );
        // The panel's covered count must be what its mutants flipped.
        let mut uncounted = fixture(refile);
        edit_panel(&mut uncounted, |panel| {
            affiliation_side_effect(panel, &x, "m5", false)
        });
        let error = format!("{:#}", computed(&uncounted.args).err().unwrap());
        assert!(error.contains("not what its mutants flipped"), "{error}");
        // An obligation case claiming the side-effect flip its mutant did not show.
        let mut claimed = fixture(refile);
        edit_panel(&mut claimed, |panel| {
            let mut case = panel["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["operator"] == M5)
                .unwrap()
                .clone();
            case["witness"] = Value::Null;
            case["arm"] = Value::Null;
            case["intent"] = json!("obligation");
            case["target"] = json!("base.independent_affiliation");
            panel["cases"].as_array_mut().unwrap().push(case);
        });
        let error = format!("{:#}", computed(&claimed.args).err().unwrap());
        assert!(error.contains("not among what its mutant"), "{error}");
    }

    /// Ruling R-F (b) and review finding r1 (wave 6): filing a witness case's mutant again as
    /// an obligation case of its arm-declaring operator changes no witness-arm credit and no
    /// disclosure, `broad_operator` included. M5 declares `out_of_order_lifecycle_event`
    /// adverse `generic_break`: re-filing that weak credit as a bare obligation case cannot
    /// hide its disclosure, and an M5 obligation case alone credits no arm at all.
    #[test]
    fn an_obligation_case_of_an_arm_declaring_operator_moves_no_credit() {
        let x = domain_two(&fixture(|_| {}).pack);
        let late = "lifecycle-late-event-stress.leaver_deadline";
        // In X the arm's domain-1 controls are not flipped: only M5 can credit it.
        let generic = |cases: &mut Vec<Value>| {
            cases.retain(|c| {
                c["company"] != x.as_str()
                    || !c["target"]
                        .as_str()
                        .unwrap()
                        .starts_with("lifecycle-late-event-stress.business.scope_at_1")
            });
            as_m5(
                cases,
                &x,
                late,
                "m5",
                Some(("out_of_order_lifecycle_event", "adverse", "generic_break")),
            );
        };
        let witness_only = {
            let mut f = fixture(generic);
            edit_panel(&mut f, |panel| {
                affiliation_side_effect(panel, &x, "m5", true)
            });
            computed(&f.args).unwrap()
        };
        let generic_rows = disclosures_of(&witness_only.matrix, "generic_break");
        assert!(
            generic_rows
                .iter()
                .any(|d| d["witness"] == "out_of_order_lifecycle_event" && d["arm"] == "adverse"),
            "{generic_rows:?}"
        );
        // The same mutant filed again, as an obligation case, on its side-effect target and on
        // its witness target.
        let mut refiled = fixture(generic);
        edit_panel(&mut refiled, |panel| {
            affiliation_side_effect(panel, &x, "m5", true);
            let witness_case = panel["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["operator"] == M5)
                .unwrap()
                .clone();
            for target in ["base.independent_affiliation", late] {
                let mut case = witness_case.clone();
                case["witness"] = Value::Null;
                case["arm"] = Value::Null;
                case["intent"] = json!("obligation");
                case["target"] = json!(target);
                if target != late {
                    case["target_expected"] = json!(true);
                    case["target_reference_observed"] = json!(true);
                    case["target_observed"] = json!(false);
                }
                panel["cases"].as_array_mut().unwrap().push(case);
            }
        });
        let refiled = computed(&refiled.args).unwrap();
        assert_eq!(
            refiled.matrix["witnesses"],
            witness_only.matrix["witnesses"]
        );
        assert_eq!(
            refiled.matrix["disclosures"],
            witness_only.matrix["disclosures"]
        );
        assert_eq!(refiled.gaps, witness_only.gaps);
        assert_eq!(refiled.detail, witness_only.detail);
        // An M5 obligation case alone adds no credit: X loses the out-of-order adverse arm.
        let baseline = computed(&fixture(|_| {}).args).unwrap();
        let alone = computed(
            &fixture(|cases| {
                generic(cases);
                as_m5(cases, &x, late, "m5", None);
            })
            .args,
        )
        .unwrap();
        let credits = |computed: &Computed| {
            computed.detail["companies"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["company"] == x.as_str())
                .unwrap()["credits"]["out_of_order_lifecycle_event"]
                .clone()
        };
        assert_eq!(credits(&baseline), json!([false, true]));
        assert_eq!(credits(&witness_only), json!([false, true]));
        assert_eq!(credits(&alone), Value::Null);
        // The obligation stays covered through the case's mutant.
        assert_eq!(alone.gaps, baseline.gaps);
    }

    #[test]
    fn receipts_for_another_pack_or_an_unvalidated_flip_are_refused() {
        let unvalidated = fixture(|cases| cases[0]["validated"] = json!(false));
        assert!(covered(&unvalidated.args).is_err());
        let bare = fixture(|cases| {
            cases[0].as_object_mut().unwrap().remove("target_observed");
        });
        assert!(covered(&bare.args).is_err());
        // A case that does not name the operator behind its mutant cannot be weighed.
        let anonymous = fixture(|cases| {
            cases[0].as_object_mut().unwrap().remove("operator");
        });
        assert!(covered(&anonymous.args).is_err());
        let foreign = fixture(|cases| cases[0]["company"] = json!("elsewhere"));
        assert!(covered(&foreign.args).is_err());
        let mut wrong_pin = fixture(|_| {});
        wrong_pin.args.receipts.proof_panel_evidence_sha256 = Some("0".repeat(64));
        assert!(covered(&wrong_pin.args).is_err());
        assert!(!wrong_pin.args.out.exists());

        let fixture = fixture(|_| {});
        let pack = &fixture.pack;
        let (slots, cases): (Vec<Value>, Vec<Vec<Value>>) =
            pack.companies.iter().map(receipts).unzip();
        let cases: Vec<Value> = cases.into_iter().flatten().collect();
        let summary = json!({"kind":"operator_materialized_pack_audit","tier":"v6_lite","input_sha256":"pack",
            "mode":"replay","company_count":24,"slots_replayed":24,"full_replay_coverage":true,
            "full_reference_feasibility_pass":true,"driver_sha256":"driver","source_manifest_sha256":"source"});
        let panel = json!({"schema":proof_panel::AUDIT_SCHEMA,"pack_sha256":"pack",
            "driver_sha256":"driver","source_manifest_sha256":"source",
            "mutants":mutants_of(&cases),"cases":cases});
        assert!(assemble(pack, "pack", &summary, &slots, &panel).is_ok());
        for (pointer, value) in [
            ("/mode", json!("check")),
            ("/slots_replayed", json!(23)),
            ("/full_reference_feasibility_pass", json!(false)),
            ("/input_sha256", json!("other")),
            ("/driver_sha256", Value::Null),
        ] {
            let mut edited = summary.clone();
            *edited.pointer_mut(pointer).unwrap() = value;
            assert!(
                assemble(pack, "pack", &edited, &slots, &panel).is_err(),
                "{pointer}"
            );
        }
        for pointer in ["/pack_sha256", "/driver_sha256", "/source_manifest_sha256"] {
            let mut edited = panel.clone();
            *edited.pointer_mut(pointer).unwrap() = json!("other");
            assert!(
                assemble(pack, "pack", &summary, &slots, &edited).is_err(),
                "{pointer}"
            );
        }
        for (pointer, value) in [
            ("/reference/replay/score/clean", json!(false)),
            ("/reference/replay/company_id", json!("other")),
            ("/company/name", json!("edited")),
            ("/slot_replayed", json!(false)),
        ] {
            let mut edited = slots.clone();
            *edited[3].pointer_mut(pointer).unwrap() = value;
            assert!(
                assemble(pack, "pack", &summary, &edited, &panel).is_err(),
                "{pointer}"
            );
        }
        let mut swapped = slots.clone();
        swapped.swap(0, 1);
        assert!(assemble(pack, "pack", &summary, &swapped, &panel).is_err());
    }

    #[test]
    fn unaudited_production_blocks() {
        let mut audited = fixture(|_| {});
        with_productions(
            &mut audited,
            &["fault/a", "handbook/b"],
            &["fault/a", "handbook/b"],
            false,
        );
        let (clean, code) = covered(&audited.args).unwrap();
        // A manifest that no custody record binds is itself a gap.
        assert_eq!(code, 1);
        assert_eq!(
            historical_other_gaps(&clean),
            json!([{"witness":"productions","arm":"row",
                "reason":"the production manifest is not bound to a schema-v2 custody record"}])
        );
        let matrix: Value = serde_json::from_slice(
            &fs::read(audited.args.out.join("coverage-matrix.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(matrix["productions"]["audited"], 2);
        assert_eq!(matrix["productions"]["reached"], 2);
        assert_eq!(matrix["productions"]["unaudited"], 0);
        assert_eq!(
            matrix["productions"]["production_index"],
            PRODUCTION_INDEX_BASIS
        );
        assert_eq!(matrix["productions"]["index_source"], "build_receipt");
        assert_eq!(matrix["productions"]["is_audit_corpus"], false);
        assert_eq!(
            matrix["productions"]["manifest_sha256"],
            audited.args.receipts.productions_sha256.as_deref().unwrap()
        );

        let mut ranked = fixture(|_| {});
        with_productions(
            &mut ranked,
            &["fault/a", "handbook/b"],
            &["fault/a", "fault/unseen"],
            false,
        );
        let (summary, code) = covered(&ranked.args).unwrap();
        assert_eq!(code, 1);
        let added: Vec<_> = gaps(&summary).difference(&gaps(&clean)).cloned().collect();
        assert_eq!(
            added,
            [json!({"witness":"productions","arm":"row","reason":"1 reached productions are outside the audited set"}).to_string()]
        );
        let text = fs::read_to_string(ranked.args.out.join("coverage-matrix.json")).unwrap();
        assert!(!text.contains("fault/unseen"), "matrix names a production");
        let detail: Value =
            serde_json::from_slice(&fs::read(ranked.args.out.join("detail.json")).unwrap())
                .unwrap();
        assert_eq!(detail["unaudited_productions"], json!(["fault/unseen"]));

        // A ranked pack may reach fewer productions than were audited; the audit corpus may not.
        let mut subset = fixture(|_| {});
        with_productions(&mut subset, &["fault/a", "handbook/b"], &["fault/a"], false);
        assert_eq!(gaps(&covered(&subset.args).unwrap().0), gaps(&clean));
        let mut corpus = fixture(|_| {});
        with_productions(&mut corpus, &["fault/a", "handbook/b"], &["fault/a"], true);
        let (summary, code) = covered(&corpus.args).unwrap();
        assert_eq!(code, 1);
        assert!(
            summary["gaps"]
                .to_string()
                .contains("does not reach 1 productions")
        );

        // Malformed manifests and indexes are refused outright.
        for (audited, reached) in [
            (vec!["handbook/b", "fault/a"], vec!["fault/a"]),
            (vec!["fault/a", "fault/a"], vec!["fault/a"]),
            (vec!["Fault A"], vec!["fault/a"]),
            (vec![], vec!["fault/a"]),
        ] {
            let mut bad = fixture(|_| {});
            with_productions(&mut bad, &audited, &reached, false);
            assert!(covered(&bad.args).is_err(), "{audited:?}");
        }
        // A malformed index is refused even when its receipt pins it.
        let mut short = fixture(|_| {});
        with_productions(&mut short, &["fault/a"], &["fault/a"], false);
        let index = short.dir.path().join("v6_lite.production-index.json");
        let mut value: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
        value["companies"].as_array_mut().unwrap().pop();
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&index, &bytes).unwrap();
        let receipt = short.args.build_receipt.clone().unwrap();
        let mut pins: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
        pins["files"][1]["sha256"] = json!(protocol::digest(&bytes));
        let pinned_bytes = serde_json::to_vec(&pins).unwrap();
        fs::write(&receipt, &pinned_bytes).unwrap();
        short.args.build_receipt_sha256 = Some(protocol::digest(&pinned_bytes));
        assert!(covered(&short.args).is_err());
    }

    /// The index is the generator's output as `seal materialize` pinned it. An index the
    /// operator rewrites after the draw, to hide an unaudited production, is refused.
    #[test]
    fn the_production_index_is_the_one_the_build_receipt_pins() {
        let mut ranked = fixture(|_| {});
        with_productions(
            &mut ranked,
            &["fault/a", "handbook/b"],
            &["fault/a", "fault/unseen"],
            false,
        );
        let index = ranked.dir.path().join("v6_lite.production-index.json");
        let drawn = fs::read(&index).unwrap();
        let mut hidden: Value = serde_json::from_slice(&drawn).unwrap();
        for ids in hidden["companies"].as_array_mut().unwrap() {
            *ids = json!(["fault/a"]);
        }
        fs::write(&index, serde_json::to_vec(&hidden).unwrap()).unwrap();
        let error = format!("{:#}", covered(&ranked.args).unwrap_err());
        assert!(
            error.contains("production index digest mismatch"),
            "{error}"
        );
        assert!(!ranked.args.out.exists());
        fs::write(&index, &drawn).unwrap();
        let (summary, _) = covered(&ranked.args).unwrap();
        assert!(
            summary["gaps"]
                .to_string()
                .contains("1 reached productions are outside the audited set")
        );

        // Without the receipt there is no index, and a manifest alone is refused.
        let mut unpinned = fixture(|_| {});
        with_productions(&mut unpinned, &["fault/a"], &["fault/a"], false);
        unpinned.args.build_receipt = None;
        unpinned.args.build_receipt_sha256 = None;
        let error = format!("{:#}", covered(&unpinned.args).unwrap_err());
        assert!(error.contains("materialize build receipt"), "{error}");
        // A receipt for another draw, or one whose pin is wrong, is refused.
        let mut foreign = fixture(|_| {});
        with_productions(&mut foreign, &["fault/a"], &["fault/a"], false);
        let receipt = foreign.args.build_receipt.clone().unwrap();
        let mut value: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
        value["files"][0]["sha256"] = json!("0".repeat(64));
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&receipt, &bytes).unwrap();
        assert!(covered(&foreign.args).is_err());
        foreign.args.build_receipt_sha256 = Some(protocol::digest(&bytes));
        let error = format!("{:#}", covered(&foreign.args).unwrap_err());
        assert!(error.contains("does not list this pack"), "{error}");
    }

    /// `v6 coverage` re-executes the proof-panel evidence with the real runner. A recorded
    /// `v6 proof-panel` result, however plausible its cases, is not evidence and is refused.
    #[test]
    fn a_recorded_panel_result_is_not_evidence() {
        let fixture = fixture(|_| {});
        // The stand-in accepts the recorded result, so the receipts are otherwise sound.
        assert!(computed(&fixture.args).is_ok());
        let error = format!(
            "{:#}",
            run(
                &checkout(),
                &fixture.dir.path().join("driver"),
                &fixture.args
            )
            .unwrap_err()
        );
        assert!(
            error.contains("proof-panel evidence did not re-execute")
                && error.contains("is not supported versioned evidence: unknown field"),
            "{error}"
        );
        assert!(!fixture.args.out.exists());
        // Real re-execution checks the driver before it reads any evidence.
        let error = format!(
            "{:#}",
            run(&checkout(), &fixture.args.pack, &fixture.args).unwrap_err()
        );
        assert!(error.contains("driver digest mismatch"), "{error}");
    }

    /// Without a build receipt, `v6 coverage` checks the audit corpus itself: the production
    /// index beside it is the one its schema-v3 custody record pins, and the corpus must
    /// reach every production its manifest audits. The index is labelled generator-attested.
    #[test]
    fn the_audit_corpus_is_checked_against_its_custody_pinned_index() {
        let corpus = |reached: &[&str], edit_custody: &dyn Fn(&mut Value)| {
            let mut fixture = fixture(|_| {});
            with_productions(&mut fixture, &["fault/a", "handbook/b"], reached, true);
            fixture.args.build_receipt = None;
            fixture.args.build_receipt_sha256 = None;
            let index_pin = protocol::digest(
                fs::read(fixture.dir.path().join("v6_lite.production-index.json")).unwrap(),
            );
            let manifest_pin = fixture.args.receipts.productions_sha256.clone().unwrap();
            let mut record = json!({"schema":"identitybench.v6.pre-beacon-custody.v3",
                "custody_kind":"operator_pre_beacon_corpus","source_manifest":"/operator/source-manifest.json",
                "source_manifest_sha256":"s","driver_sha256":"d",
                "audit_session_registry_head":protocol::digest("head"),
                "lite":{"pack":"/operator/lite/pack.json","pack_sha256":fixture.args.expected_sha256,
                    "audit_dir":"/operator/lite-audit","summary_sha256":"l","productions_sha256":manifest_pin,
                    "audit_production_index_sha256":index_pin},
                "deep":{"pack":"/operator/deep/pack.json","pack_sha256":protocol::digest("deep"),
                    "audit_dir":"/operator/deep-audit","summary_sha256":"p","productions_sha256":protocol::digest("pd"),
                    "audit_production_index_sha256":protocol::digest("id")}});
            edit_custody(&mut record);
            let bytes = serde_json::to_vec(&record).unwrap();
            let path = fixture.dir.path().join("custody.json");
            fs::write(&path, &bytes).unwrap();
            fixture.args.receipts.custody = Some(path);
            fixture.args.receipts.custody_sha256 = Some(protocol::digest(&bytes));
            fixture
        };
        let reached = corpus(&["fault/a", "handbook/b"], &|_| {});
        let (summary, code) = covered(&reached.args).unwrap();
        assert_eq!((code, historical_other_gaps(&summary)), (1, json!([])));
        let matrix: Value = serde_json::from_slice(
            &fs::read(reached.args.out.join("coverage-matrix.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(matrix["productions"]["is_audit_corpus"], true);
        assert_eq!(
            matrix["productions"]["index_source"],
            "audit_corpus_custody"
        );
        assert_eq!(
            matrix["productions"]["production_index"],
            PRODUCTION_INDEX_BASIS
        );
        // An audited production the corpus does not reach blocks.
        let unreached = corpus(&["fault/a"], &|_| {});
        let (summary, code) = covered(&unreached.args).unwrap();
        assert_eq!(code, 1);
        assert!(
            summary["gaps"]
                .to_string()
                .contains("the audit corpus does not reach 1 productions"),
            "{summary}"
        );
        // A custody pin that is not the index digest is refused outright.
        let moved = corpus(&["fault/a", "handbook/b"], &|record| {
            record["lite"]["audit_production_index_sha256"] = json!(protocol::digest("other"));
        });
        let error = format!("{:#}", covered(&moved.args).unwrap_err());
        assert!(
            error.contains("production index digest mismatch"),
            "{error}"
        );
        // A v2 record pins no index: without a build receipt nothing can be checked.
        let v2 = corpus(&["fault/a", "handbook/b"], &|record| {
            record["schema"] = json!("identitybench.v6.pre-beacon-custody.v2");
            for tier in ["lite", "deep"] {
                record[tier]
                    .as_object_mut()
                    .unwrap()
                    .remove("audit_production_index_sha256");
            }
        });
        let error = format!("{:#}", covered(&v2.args).unwrap_err());
        assert!(error.contains("schema v3"), "{error}");
        // Without a build receipt only the audit corpus itself is checked.
        let mut ranked = fixture(|_| {});
        with_productions(&mut ranked, &["fault/a"], &["fault/a"], false);
        let index_pin = protocol::digest(
            fs::read(ranked.dir.path().join("v6_lite.production-index.json")).unwrap(),
        );
        let record = json!({"schema":"identitybench.v6.pre-beacon-custody.v3",
            "custody_kind":"operator_pre_beacon_corpus","source_manifest":"/s","source_manifest_sha256":"s",
            "driver_sha256":"d","audit_session_registry_head":protocol::digest("head"),
            "lite":{"pack":"/l","pack_sha256":"0".repeat(64),"audit_dir":"/a","summary_sha256":"l",
                "productions_sha256":ranked.args.receipts.productions_sha256,"audit_production_index_sha256":index_pin},
            "deep":{"pack":"/d","pack_sha256":protocol::digest("deep"),"audit_dir":"/b","summary_sha256":"p",
                "productions_sha256":protocol::digest("pd"),"audit_production_index_sha256":protocol::digest("id")}});
        let bytes = serde_json::to_vec(&record).unwrap();
        fs::write(ranked.dir.path().join("custody.json"), &bytes).unwrap();
        ranked.args.receipts.custody = Some(ranked.dir.path().join("custody.json"));
        ranked.args.receipts.custody_sha256 = Some(protocol::digest(&bytes));
        ranked.args.build_receipt = None;
        ranked.args.build_receipt_sha256 = None;
        let error = format!("{:#}", covered(&ranked.args).unwrap_err());
        assert!(error.contains("only the audit corpus"), "{error}");
    }

    #[test]
    fn custody_must_bind_the_production_manifest() {
        let bound = |schema: &str, lite_pin: Option<&str>| {
            let mut ranked = fixture(|_| {});
            with_productions(&mut ranked, &["fault/a"], &["fault/a"], false);
            let pin = |name: &str| protocol::digest(name);
            let mut record = json!({"schema":schema,"custody_kind":"operator_pre_beacon_corpus",
                "source_manifest":"/operator/source-manifest.json","source_manifest_sha256":"s","driver_sha256":"d",
                "lite":{"pack":"/operator/lite/pack.json","pack_sha256":"0".repeat(64),"audit_dir":"/operator/lite-audit","summary_sha256":"l"},
                "deep":{"pack":"/operator/deep/pack.json","pack_sha256":pin("deep"),"audit_dir":"/operator/deep-audit","summary_sha256":"p"}});
            if let Some(lite_pin) = lite_pin {
                record["audit_session_registry_head"] = json!(pin("head"));
                record["deep"]["productions_sha256"] = json!(pin("deep productions"));
                record["lite"]["productions_sha256"] = json!(match lite_pin {
                    "manifest" => ranked.args.receipts.productions_sha256.clone().unwrap(),
                    other => pin(other),
                });
            }
            let bytes = serde_json::to_vec(&record).unwrap();
            let path = ranked.dir.path().join("custody.json");
            fs::write(&path, &bytes).unwrap();
            ranked.args.receipts.custody = Some(path);
            ranked.args.receipts.custody_sha256 = Some(protocol::digest(&bytes));
            ranked
        };
        let v2 = "identitybench.v6.pre-beacon-custody.v2";
        let good = bound(v2, Some("manifest"));
        // Every historical arm credited and productions checked: only the strict gap remains.
        let (summary, code) = covered(&good.args).unwrap();
        assert_eq!(
            (code, historical_other_gaps(&summary)),
            (1, json!([])),
            "{summary}"
        );
        let matrix: Value =
            serde_json::from_slice(&fs::read(good.args.out.join("coverage-matrix.json")).unwrap())
                .unwrap();
        assert_eq!(matrix["passed"], false);
        assert_eq!(matrix["independent_targeting"]["evidence_current"], false);
        assert_eq!(
            matrix["productions"]["custody_sha256"],
            good.args.receipts.custody_sha256.as_deref().unwrap()
        );
        assert_eq!(
            matrix["productions"]["audit_session_registry_head"],
            protocol::digest("head")
        );
        let computed = computed(&good.args).unwrap();
        assert_eq!(computed.audit_pack_sha256, Some("0".repeat(64)));
        let custody = computed.custody.unwrap();
        assert_eq!(custody.tier, "v6_lite");
        assert_eq!(
            custody.productions_sha256.as_deref(),
            good.args.receipts.productions_sha256.as_deref()
        );
        // Dropping the custody pin from the same receipts is a gap, never a pass.
        let mut unbound = bound(v2, Some("manifest"));
        unbound.args.receipts.custody = None;
        unbound.args.receipts.custody_sha256 = None;
        let (summary, code) = covered(&unbound.args).unwrap();
        assert_eq!(code, 1);
        assert_eq!(
            historical_other_gaps(&summary)[0]["reason"],
            "the production manifest is not bound to a schema-v2 custody record"
        );
        // Another manifest, and a v1 record that binds none, are both refused.
        let other = bound(v2, Some("another manifest"));
        assert!(covered(&other.args).is_err());
        assert!(!other.args.out.exists());
        let v1 = bound("identitybench.v6.pre-beacon-custody.v1", None);
        assert!(covered(&v1.args).is_err());
        let mut unpinned = bound(v2, Some("manifest"));
        unpinned.args.receipts.custody_sha256 = Some("0".repeat(64));
        assert!(covered(&unpinned.args).is_err());
    }
}
