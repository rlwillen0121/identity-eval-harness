//! Public structural desk plans only. No packs, seeds, references or outcomes.
use super::*;
use ib_v6::gates::domain_design::{PublicTierPlan, analyze, validate_plan};

#[derive(Debug, Args)]
pub struct PlanArgs {
    /// Public metadata-only Lite/Deep plan, not a company pack.
    #[arg(
        long,
        conflicts_with = "public_dev",
        required_unless_present = "public_dev"
    )]
    input: Option<PathBuf>,
    /// Describe existing public Dev confounding without changing its admission rules.
    #[arg(long)]
    public_dev: bool,
}

pub(super) fn execute(root: &Path, args: PlanArgs) -> Result<(Value, u8)> {
    if let Some(input) = args.input {
        let path = resolve(root, &input);
        ensure!(
            fs::metadata(&path)?.len() <= 1024 * 1024,
            "public plan exceeds 1 MiB"
        );
        let raw = fs::read(path)?;
        let plan: PublicTierPlan = serde_json::from_slice(&raw)
            .map_err(|_| anyhow!("invalid public metadata tier plan"))?;
        let gate = validate_plan(&plan);
        let failed = gate.status != gates::GateStatus::Passed;
        Ok((
            json!({"scope":"prospective_public_metadata_only","tier":plan.tier,
            "input_sha256":protocol::digest(&raw),"composition_and_design_gate":gate,
            "domain_design":analyze(&plan.companies),"release_eligible":false,
            "pack_materialized":false,"semantic_coverage_verified":false}),
            u8::from(failed),
        ))
    } else {
        let companies = companies::load_dev_companies()?;
        let entries = gates::company_inventory(&companies);
        Ok((
            json!({"scope":"unchanged_public_dev_description","companies":entries,
            "existing_dev_inventory_gate":gates::dev_inventory(&companies),
            "prospective_domain_design":analyze(&entries),"prospective_gate_applied_to_dev":false,
            "release_eligible":false,"fixtures_changed":false}),
            0,
        ))
    }
}
