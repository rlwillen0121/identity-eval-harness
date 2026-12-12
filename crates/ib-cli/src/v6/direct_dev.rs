//! Strict public Dev evidence. All claims are recomputed from compiled companies.
use super::{audit_pack, proof_panel};
use anyhow::{Context, Result, anyhow, ensure};
use clap::Args;
use ib_v6::{companies, protocol};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) const SCHEMA: &str = "identitybench.v6.dev-direct-obligations.v1";
#[derive(Debug, Args)]
pub struct DirectDevArgs {
    #[arg(long)]
    source_manifest: PathBuf,
    #[arg(long)]
    source_manifest_sha256: String,
    #[arg(long)]
    driver_sha256: String,
    /// Maximum number of independent public Dev company replays to run at once (1–10).
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=proof_panel::MAX_COMPANY_JOBS_ARG))]
    jobs: u8,
    /// Fresh owner-only directory outside the checkout and source snapshot.
    #[arg(long)]
    out: PathBuf,
}

fn bytes(value: &Value) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Embedded public Dev inputs and their ordinary publication implementation. These
/// are public build sources, never operator-private records or signing material.
const DEV_REQUIRED_SOURCES: &[&str] = &[
    "examples/v6/dev/companies.json",
    "examples/v6/dev/patient-scheduling-continuity-v1.json",
    "examples/v6/dev/payroll-processing-continuity-v1.json",
    "examples/v6/dev/standing-business-continuity-v1.json",
    "crates/ib-v6/src/companies/patient_scheduling_continuity.rs",
    "crates/ib-v6/src/companies/payroll_continuity.rs",
    "crates/ib-v6/src/companies/standing_business_continuity.rs",
    "examples/v6/dev/CONCRETE_PUBLIC_SOURCE_INPUTS.json",
    "examples/v6/dev/meridian-employment-source-origin.json",
    "examples/v6/dev/forge-plant-employment.json",
    "examples/v6/dev/forge-plant-jobs.json",
    "examples/v6/dev/public-d2-affiliation-quarry-host-registration.json",
    "examples/v6/dev/public-d2-affiliation-quarry-inputs.json",
    "examples/v6/dev/public-d2-affiliation-signal-host-registration.json",
    "examples/v6/dev/public-d2-affiliation-signal-inputs.json",
    "crates/ib-v6/src/affiliation_source.rs",
    "examples/v6/dev/orchard-lattice-business-source-origin.json",
    "crates/ib-v6/src/governance/forge_plant.rs",
    "crates/ib-v6/src/governance/business_source.rs",
    "examples/v6/dev/business-workloads.json",
    "examples/v6/dev/business-source-enrollment.json",
    "examples/v6/dev/d6-public-lifecycle-source.json",
    "examples/v6/dev/d6-lifecycle-operation-tick-fixtures.json",
    "crates/ib-v6/src/governance/d6_lifecycle_source.rs",
    "crates/ib-v6/src/governance/d6_lifecycle_runtime.rs",
    "examples/v6/dev/business-workload-provenance.json",
    "crates/ib-v6/src/business_workloads.rs",
    "crates/ib-v6/src/business_workloads/execution.rs",
    "crates/ib-v6/src/business_workloads/provenance.rs",
    "crates/ib-v6/src/companies.rs",
    "crates/ib-v6/src/governance/trusted_source.rs",
    "crates/ib-v6/src/drivers/issuer_auth.rs",
    "crates/ib-v6/src/governance.rs",
    "crates/ib-v6/src/governance/cedar_security_hold_source.rs",
    "examples/v6/dev/cedar-security-hold-source.json",
    "examples/v6/dev/cedar-security-hold-source-v2.json",
    "examples/v6/dev/cedar-security-hold-matched-v2.json",
    "crates/ib-v6/src/governance/forge_d3_exception.rs",
    "examples/v6/dev/authority-sources/forge-d3-manager-exception-v1.json",
    "crates/ib-v6/src/governance/forge_d3_delegation.rs",
    "examples/v6/dev/authority-sources/forge-manager-delegation-v2.json",
    "crates/ib-v6/src/governance/orchard_d3_source.rs",
    "examples/v6/dev/orchard-d3-order-source.json",
    "crates/ib-v6/src/governance/orchard_focal_source.rs",
    "examples/v6/dev/orchard-focal-order-enrollment-v2.json",
    "examples/v6/dev/orchard-focal-order-records-v2.json",
    "crates/ib-v6/src/governance/orchard_focal_approval.rs",
    "examples/v6/dev/orchard-focal-review-enrollment-v1.json",
    "examples/v6/dev/orchard-focal-review-record-v1.json",
    "crates/ib-v6/src/governance/orchard_order_source.rs",
    "examples/v6/dev/orchard-order-enrollment-v3.json",
    "examples/v6/dev/orchard-order-records-v3.json",
    "crates/ib-v6/src/governance/orchard_order_review.rs",
    "examples/v6/dev/orchard-review-enrollment-v2.json",
    "examples/v6/dev/orchard-review-record-v2.json",
    "crates/ib-v6/src/governance/signal_signed_sources.rs",
    "crates/ib-v6/src/audit/signal_matched.rs",
    "examples/v6/dev/authority-sources/signal-issued-roles-v1.json",
    "examples/v6/dev/authority-sources/signal-operator-request-v1.json",
    "crates/ib-v6/src/companies/customer_approval_source.rs",
    "crates/ib-v6/src/governance/lattice_d3_source.rs",
    "examples/v6/dev/lattice-d3-support-source.json",
    "crates/ib-v6/src/dev.rs",
    "crates/ib-cli/src/v6/direct_dev.rs",
    "crates/ib-cli/src/v6/proof_panel/d1_source_delta_declarations.rs",
    "crates/ib-cli/src/v6/proof_panel/d1_source_selected.rs",
    "crates/ib-v6/src/companies/sponsor_source.rs",
    "examples/v6/dev/direct-cases/harbor-sponsored-directory-deadline-1.json",
    "examples/v6/dev/direct-cases/harbor-sponsored-directory-deadline-1.receipt.json",
    "examples/v6/dev/source-revisions/harbor-sponsor-source-1.json",
    "examples/v6/dev/direct-cases/cedar-sponsored-directory-deadline-1.json",
    "examples/v6/dev/direct-cases/cedar-sponsored-directory-deadline-1.receipt.json",
    "examples/v6/dev/source-revisions/cedar-sponsor-source-1.json",
    "examples/v6/dev/direct-cases/ridge-sponsored-directory-deadline-1.json",
    "examples/v6/dev/direct-cases/ridge-sponsored-directory-deadline-1.receipt.json",
    "examples/v6/dev/source-revisions/ridge-sponsor-source-1.json",
];

/// Additional inputs specific to the embedded public roster, outside pack-only evidence.
fn dev_sources(manifest: &Path) -> Result<()> {
    let source: Value = serde_json::from_slice(&fs::read(manifest)?)?;
    for path in DEV_REQUIRED_SOURCES {
        ensure!(
            source["files"]
                .as_array()
                .is_some_and(|files| files.iter().any(|entry| entry["path"] == *path)),
            "source manifest does not pin {path}"
        );
    }
    Ok(())
}

fn compute_with_jobs(
    exe: &Path,
    source: &Path,
    source_hash: &str,
    driver_hash: &str,
    jobs: u8,
) -> Result<Value> {
    proof_panel::pinned_source(exe, source, source_hash, driver_hash)?;
    dev_sources(source)?;
    proof_panel::require_target_source(source)?;
    let mut roster = companies::load_dev_companies()?;
    ensure!(
        roster.len() == 12,
        "strict public Dev evidence requires the complete 12-company roster"
    );
    let roster_sha256 = protocol::digest(serde_json::to_vec(&roster)?);
    for company in &mut roster {
        company.operator_reference = Some(companies::reference_program(company));
    }
    let reports = ordered_map(&roster, jobs, |company| {
        proof_panel::strict_company(exe, company)
            .with_context(|| format!("strict Dev replay failed for {}", company.id))
    })?;
    // Refuse source or executable changes while the offline replays were running.
    proof_panel::pinned_source(exe, source, source_hash, driver_hash)?;
    assemble(source_hash, driver_hash, &roster_sha256, reports)
}

/// Run independent company work on the shared bounded work queue and retain input order.
/// The first failure in input order (an error, or a panic reported as an error) is returned,
/// as a serial loop would; no aggregate is emitted after any failure.
fn ordered_map<T, R, F>(items: &[T], jobs: u8, operation: F) -> Result<Vec<R>>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> Result<R> + Sync,
{
    ensure!(
        (1..=proof_panel::MAX_COMPANY_JOBS).contains(&jobs),
        "company replay jobs must be between 1 and {}",
        proof_panel::MAX_COMPANY_JOBS
    );
    let outcomes = proof_panel::company_pool(
        items.len(),
        usize::from(jobs),
        |index| operation(&items[index]),
        Result::is_err,
    );
    let mut output = Vec::with_capacity(items.len());
    for outcome in outcomes {
        output.push(outcome.map_err(|_| anyhow!("strict Dev company replay worker panicked"))??);
    }
    ensure!(
        output.len() == items.len(),
        "company replay ended before every company"
    );
    Ok(output)
}

fn assemble(
    source_hash: &str,
    driver_hash: &str,
    roster_hash: &str,
    reports: Vec<Value>,
) -> Result<Value> {
    ensure!(reports.len() == 12, "strict Dev report is not complete");
    let mut ids = std::collections::BTreeSet::new();
    for row in &reports {
        ensure!(
            ids.insert(
                row["company"]
                    .as_str()
                    .context("strict company ID missing")?
            ),
            "duplicate strict Dev company"
        );
    }
    let contract_sha256 = reports[0]["target_contract_sha256"]
        .as_str()
        .context("strict target contract digest missing")?;
    ensure!(
        reports
            .iter()
            .all(|row| row["target_contract_sha256"] == contract_sha256),
        "strict Dev reports use different target contracts"
    );
    // Every frozen source-selected declaration is replayed exactly once in its company.
    for row in &reports {
        let declared = row["source_selected_declarations"]
            .as_array()
            .map_or(0, Vec::len);
        let cases = row["source_selected_cases"].as_array().map_or(0, Vec::len);
        ensure!(
            declared == cases
                && row["source_selected_case_count"].as_u64().unwrap_or(0) == cases as u64,
            "strict Dev source-selected declarations and cases differ"
        );
    }
    let passed = reports.iter().all(|row| {
        row["direct_passed"] == true && row["direct_missing"].as_array().is_some_and(Vec::is_empty)
    });
    Ok(
        json!({"schema":SCHEMA,"suite":"v6_dev","source_manifest_sha256":source_hash,"driver_sha256":driver_hash,"roster_sha256":roster_hash,"company_count":12,"target_contract_sha256":contract_sha256,"direct_passed":passed,"companies":reports}),
    )
}

/// A supplied file is accepted only as exactly the independently recomputed evidence.
/// `jobs` bounds concurrent company replays; the recomputed bytes do not depend on it.
pub(super) fn verify(
    exe: &Path,
    evidence: &Path,
    pin: &str,
    source: &Path,
    source_hash: &str,
    driver_hash: &str,
    jobs: u8,
) -> Result<(String, String)> {
    let supplied = fs::read(evidence)?;
    ensure!(
        protocol::digest(&supplied) == pin,
        "Dev direct evidence digest mismatch"
    );
    let actual = compute_with_jobs(exe, source, source_hash, driver_hash, jobs)?;
    verify_bytes(&supplied, &actual)?;
    Ok((
        pin.to_owned(),
        actual["target_contract_sha256"]
            .as_str()
            .context("Dev contract digest missing")?
            .to_owned(),
    ))
}
fn verify_bytes(supplied: &[u8], actual: &Value) -> Result<()> {
    ensure!(
        supplied == bytes(actual)?,
        "Dev direct evidence differs from full recomputation"
    );
    ensure!(
        actual["direct_passed"] == true,
        "public Dev direct obligations are incomplete"
    );
    Ok(())
}

pub(super) fn run(exe: &Path, args: DirectDevArgs) -> Result<(Value, u8)> {
    ensure!(!args.out.exists(), "fresh output directory required");
    let source_root = proof_panel::pinned_source(
        exe,
        &args.source_manifest,
        &args.source_manifest_sha256,
        &args.driver_sha256,
    )?;
    let result = compute_with_jobs(
        exe,
        &args.source_manifest,
        &args.source_manifest_sha256,
        &args.driver_sha256,
        args.jobs,
    )?;
    let parent = args
        .out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    ensure!(
        !parent.starts_with(&source_root),
        "output must be outside source snapshot"
    );
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    audit_pack::fresh_private(&checkout, &args.out)?;
    audit_pack::private_write(&args.out.join("evidence.json"), &result)?;
    let digest = protocol::digest(fs::read(args.out.join("evidence.json"))?);
    let passed = result["direct_passed"] == true;
    Ok((
        json!({"schema":SCHEMA,"company_count":12,"direct_passed":passed,"evidence_sha256":digest,"target_contract_sha256":result["target_contract_sha256"],"sealed":false,"ranked":false}),
        if passed { 0 } else { 1 },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_source_inventory_rejects_each_missing_embedded_input() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source-manifest.json");
        let write = |skip: Option<&str>| {
            let files: Vec<Value> = DEV_REQUIRED_SOURCES
                .iter()
                .filter(|required| Some(**required) != skip)
                .map(|required| json!({"path":required}))
                .collect();
            fs::write(&path, serde_json::to_vec(&json!({"files":files})).unwrap()).unwrap();
        };
        write(None);
        dev_sources(&path).unwrap();
        for required in DEV_REQUIRED_SOURCES {
            write(Some(required));
            assert!(
                dev_sources(&path)
                    .unwrap_err()
                    .to_string()
                    .contains(*required)
            );
        }
    }

    fn rows() -> Vec<Value> {
        (0..12).map(|i| json!({"company":format!("c{i}"),"target_contract_sha256":"contract","direct_passed":true,"direct_missing":[]})).collect()
    }
    #[test]
    fn command_requires_snapshot_driver_and_complete_roster() {
        use clap::Parser;
        let args = [
            "identitybench",
            "v6",
            "dev-obligations",
            "--source-manifest",
            "manifest.json",
            "--source-manifest-sha256",
            "source",
            "--driver-sha256",
            "driver",
            "--out",
            "out",
        ];
        let parsed = crate::Cli::try_parse_from(args).unwrap();
        let crate::Command::V6 { command } = parsed.command else {
            panic!("expected v6 command")
        };
        let crate::v6::V6Command::DevObligations(parsed) = command else {
            panic!("expected dev-obligations command")
        };
        assert_eq!(parsed.jobs, 1);
        for (jobs, accepted) in [
            ("1", true),
            ("4", true),
            ("10", true),
            ("0", false),
            ("11", false),
        ] {
            assert_eq!(
                crate::Cli::try_parse_from(args.into_iter().chain(["--jobs", jobs])).is_ok(),
                accepted
            );
        }
        assert!(crate::Cli::try_parse_from(&args[..9]).is_err());
        assert!(crate::Cli::try_parse_from(args.into_iter().chain(["--company", "one"])).is_err());
    }

    #[test]
    fn company_workers_preserve_input_order_and_fail_closed() {
        use std::time::Duration;

        let companies: Vec<String> = (0..12).map(|index| format!("c{index:02}")).collect();
        let report = |company: &String| -> Result<Value> {
            Ok(
                json!({"company":company,"target_contract_sha256":"contract",
                "direct_passed":true,"direct_missing":[]}),
            )
        };
        let sequential = ordered_map(&companies, 1, report).unwrap();
        let concurrent = ordered_map(&companies, 4, |company| {
            let delay = 11 - company[1..].parse::<u64>().unwrap();
            std::thread::sleep(Duration::from_millis(delay));
            report(company)
        })
        .unwrap();
        let sequential_bytes =
            bytes(&assemble("source", "driver", "roster", sequential).unwrap()).unwrap();
        let concurrent_bytes =
            bytes(&assemble("source", "driver", "roster", concurrent).unwrap()).unwrap();
        assert_eq!(sequential_bytes, concurrent_bytes);
        assert!(
            ordered_map(&companies, 4, |company| {
                if company == "c05" {
                    anyhow::bail!("replay failed")
                }
                report(company)
            })
            .is_err()
        );
        assert!(ordered_map(&companies, 0, report).is_err());
        assert!(ordered_map(&companies, 10, report).is_ok());
        assert!(ordered_map(&companies, 11, report).is_err());
    }

    #[test]
    fn company_worker_failures_are_reported_in_input_order_for_every_job_count() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let fail = |companies: &[&'static str], jobs: u8| {
            catch_unwind(AssertUnwindSafe(|| {
                ordered_map(companies, jobs, |company| {
                    match *company {
                        "panic" => panic!("synthetic worker panic"),
                        "error" => anyhow::bail!("original replay error"),
                        "late" => anyhow::bail!("later replay error"),
                        _ => std::thread::sleep(std::time::Duration::from_millis(2)),
                    }
                    Ok(*company)
                })
            }))
            .expect("worker panic must not escape its scoped join")
            .expect_err("panic or worker error must fail closed")
            .to_string()
        };
        for jobs in 1..=10 {
            // The lowest failing index wins, exactly as the serial loop.
            assert_eq!(
                fail(&["slow", "panic", "error", "fast"], jobs),
                "strict Dev company replay worker panicked"
            );
            assert_eq!(
                fail(&["slow", "error", "panic", "late"], jobs),
                "original replay error"
            );
            assert_eq!(
                fail(&["fast", "slow", "fast", "late", "error"], jobs),
                "later replay error"
            );
        }
    }

    #[test]
    fn requires_complete_unique_roster_and_exact_recomputed_bytes() {
        assert!(assemble("s", "d", "r", rows()[..11].to_vec()).is_err());
        let mut duplicate = rows();
        duplicate[1] = duplicate[0].clone();
        assert!(assemble("s", "d", "r", duplicate).is_err());
        let mut mismatched_contract = rows();
        mismatched_contract[1]["target_contract_sha256"] = json!("different");
        assert!(assemble("s", "d", "r", mismatched_contract).is_err());
        let actual = assemble("s", "d", "r", rows()).unwrap();
        assert!(verify_bytes(&bytes(&actual).unwrap(), &actual).is_ok());
        let mut edited = actual.clone();
        edited["roster_sha256"] = json!("forged");
        assert!(verify_bytes(&bytes(&edited).unwrap(), &actual).is_err());
        let mut missing = rows();
        missing[0]["direct_missing"] = json!([[1, "deny", "x"]]);
        let missing = assemble("s", "d", "r", missing).unwrap();
        assert!(verify_bytes(&bytes(&missing).unwrap(), &missing).is_err());
    }
}
