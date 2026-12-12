//! Public test-pack to actual DevCompany and replay adapter. This is not ranked
//! generation, an admission gate, an independently attested oracle or a seal.
use crate::companies::DevCompany;
use crate::replay::{self, ReplayReport};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompanyPack {
    pub schema: String,
    /// Ordered alternatives, supplied by the operator at runtime.
    pub productions: BTreeMap<String, Vec<DevCompany>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DemoCell {
    pub industry: String,
    pub pattern: String,
    pub variant: String,
    pub production: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DemoPlan {
    pub schema: String,
    pub cells: Vec<DemoCell>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompanyReceipt {
    pub schema: String,
    pub status: String,
    pub pack_sha256: String,
    pub seed_sha256: String,
    pub plan_sha256: String,
    pub company_sha256: String,
    pub replay_inputs_sha256: String,
    pub replay_report_sha256: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MaterializedCompany {
    pub company: DevCompany,
    pub receipt: CompanyReceipt,
}
fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|_| "failed to encode materialized input".into())
}
fn stream(seed: &[u8], cell: &DemoCell) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in [
        b"identitybench/v6/public-demo/company/v1".as_slice(),
        seed,
        cell.industry.as_bytes(),
        cell.pattern.as_bytes(),
        cell.variant.as_bytes(),
        cell.production.as_bytes(),
    ] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part);
    }
    h.finalize().into()
}
/// The explicit operator fixture fields currently consumed by Dev replay; this
/// hash is an input identity, not an assertion of expected behavior.
fn replay_inputs(company: &DevCompany) -> Value {
    json!({"company":company, "workforce_fixture":company.workforce_fixture,
        "target":company.target, "variants":company.variants})
}
/// Resolve only a public, unranked demo. Plans and alternatives are supplied as
/// complete bytes; materialized private pack data must stay operator-side.
pub fn materialize_public_demo(
    pack_bytes: &[u8],
    seed: &[u8],
    plan_bytes: &[u8],
) -> Result<Vec<MaterializedCompany>, String> {
    if seed.is_empty() {
        return Err("public demo seed is empty".into());
    }
    let pack: CompanyPack =
        serde_json::from_slice(pack_bytes).map_err(|_| "invalid company pack".to_owned())?;
    let plan: DemoPlan =
        serde_json::from_slice(plan_bytes).map_err(|_| "invalid demo plan".to_owned())?;
    if pack.schema != "identitybench.v6.public-company-pack.v1"
        || plan.schema != "identitybench.v6.public-demo-plan.v1"
        || plan.cells.is_empty()
    {
        return Err("invalid public demo schema or empty plan".into());
    }
    let mut cells = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut output = Vec::new();
    for cell in &plan.cells {
        if cell.industry.is_empty()
            || cell.pattern.is_empty()
            || cell.variant.is_empty()
            || cell.production.is_empty()
            || !cells.insert((&cell.industry, &cell.pattern, &cell.variant))
        {
            return Err("empty or duplicate demo cell".into());
        }
        let choices = pack
            .productions
            .get(&cell.production)
            .ok_or("missing company production")?;
        let index = super::pack::select(&stream(seed, cell), "company", choices.len())?;
        let company = choices[index].clone();
        if company.id.is_empty()
            || company.industry != cell.industry
            || company.operating_pattern != cell.pattern
            || !ids.insert(company.id.clone())
        {
            return Err("selected company has duplicate ID or mismatched cell".into());
        }
        let domains: BTreeSet<_> = company.active_domains.iter().copied().collect();
        if company.name.is_empty()
            || !["lite", "deep"].contains(&company.shape.as_str())
            || !["greenfield", "replatform", "incident_repair"].contains(&company.posture.as_str())
            || domains.is_empty()
            || domains.len() != company.active_domains.len()
            || domains.iter().any(|domain| !(1..=8).contains(domain))
        {
            return Err("selected company has invalid identity, shape, posture or domains".into());
        }
        crate::companies::witness_facts(&company)
            .map_err(|_| "invalid company witness or source facts".to_owned())?;
        crate::companies::validate_domain_profile(&company)
            .map_err(|_| "invalid company domain profile".to_owned())?;
        serde_json::from_value::<crate::workforce::DevWorkforceFixture>(
            company.workforce_fixture.clone(),
        )
        .map_err(|_| "invalid company workforce fixture".to_owned())?;
        let company_sha256 = digest(&encode(&company)?);
        let replay_inputs_sha256 = digest(&encode(&replay_inputs(&company))?);
        output.push(MaterializedCompany {
            company,
            receipt: CompanyReceipt {
                schema: "identitybench.v6.public-demo-receipt.v1".into(),
                status: "unranked_unsigned_unadmitted".into(),
                pack_sha256: digest(pack_bytes),
                seed_sha256: digest(seed),
                plan_sha256: digest(plan_bytes),
                company_sha256,
                replay_inputs_sha256,
                replay_report_sha256: None,
            },
        });
    }
    Ok(output)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DemoInventoryEntry {
    pub industry: String,
    pub pattern: String,
    pub variant: String,
    pub company_id: String,
    pub company_sha256: String,
}
/// Describe the selected public demo cells without disclosing company bodies.
/// This is an inventory, not evidence of ranked balance or coverage.
pub fn public_demo_inventory(
    pack: &[u8],
    seed: &[u8],
    plan: &[u8],
) -> Result<Vec<DemoInventoryEntry>, String> {
    let selected = materialize_public_demo(pack, seed, plan)?;
    let parsed: DemoPlan =
        serde_json::from_slice(plan).map_err(|_| "invalid demo plan".to_owned())?;
    Ok(parsed
        .cells
        .into_iter()
        .zip(selected)
        .map(|(cell, item)| DemoInventoryEntry {
            industry: cell.industry,
            pattern: cell.pattern,
            variant: cell.variant,
            company_id: item.company.id,
            company_sha256: item.receipt.company_sha256,
        })
        .collect())
}

/// Recompute the selection and input bindings from exact original pack, plan and
/// seed. This verifies deterministic identity, not oracle correctness or safety.
pub fn verify_public_demo(
    pack: &[u8],
    seed: &[u8],
    plan: &[u8],
    supplied: &[MaterializedCompany],
) -> Result<bool, String> {
    let expected = materialize_public_demo(pack, seed, plan)?;
    if expected.len() != supplied.len() {
        return Ok(false);
    }
    for (a, b) in expected.iter().zip(supplied) {
        let mut receipt = b.receipt.clone();
        receipt.replay_report_sha256 = None;
        if a.receipt != receipt || encode(&a.company)? != encode(&b.company)? {
            return Ok(false);
        }
    }
    Ok(true)
}
/// Resolve and execute a company through the same public Dev replay. The exact
/// pack, seed, plan and index are inputs, so a caller cannot replace a slot by
/// supplying a self-consistent forged receipt.
pub fn run_public_demo(
    executable: &Path,
    pack: &[u8],
    seed: &[u8],
    plan: &[u8],
    index: usize,
    candidate: Option<&Value>,
) -> Result<(ReplayReport, CompanyReceipt), String> {
    let selected = materialize_public_demo(pack, seed, plan)?
        .into_iter()
        .nth(index)
        .ok_or("company index out of range")?;
    let report = replay::replay_company(executable, &selected.company, candidate)
        .map_err(|_| "public demo replay failed".to_owned())?;
    let mut receipt = selected.receipt;
    receipt.replay_report_sha256 = Some(digest(&encode(&report)?));
    Ok((report, receipt))
}

/// Check the report identity against a previously retained receipt; this does
/// not verify the correctness of the replay engine or its observations.
pub fn verify_report_digest(
    report: &ReplayReport,
    receipt: &CompanyReceipt,
) -> Result<bool, String> {
    Ok(receipt.replay_report_sha256.as_deref() == Some(digest(&encode(report)?).as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_demo_selects_typed_companies_and_detects_replacement() {
        let mut companies = crate::companies::load_dev_companies().unwrap();
        let original = companies.remove(0);
        let mut alternative = original.clone();
        alternative.workforce_fixture["routine_resource"] = json!("alternate_public_task");
        alternative.variants[0].changed_fact = "alternate public event".into();
        std::mem::swap(
            &mut alternative.witness.base,
            &mut alternative.witness.changed,
        );
        alternative.witness.expected_allowed = !alternative.witness.expected_allowed;
        alternative.source_facts.insert(
            alternative.witness.attribute.clone(),
            alternative.witness.base.clone(),
        );
        assert_ne!(
            crate::companies::witness_facts(&original).unwrap().branches[0].facts,
            crate::companies::witness_facts(&alternative)
                .unwrap()
                .branches[0]
                .facts
        );
        let pack = CompanyPack {
            schema: "identitybench.v6.public-company-pack.v1".into(),
            productions: BTreeMap::from([("scenario".into(), vec![original.clone(), alternative])]),
        };
        let plan = DemoPlan {
            schema: "identitybench.v6.public-demo-plan.v1".into(),
            cells: vec![DemoCell {
                industry: original.industry.clone(),
                pattern: original.operating_pattern.clone(),
                variant: "one".into(),
                production: "scenario".into(),
            }],
        };
        let pack = encode(&pack).unwrap();
        let plan = encode(&plan).unwrap();
        let first = materialize_public_demo(&pack, b"public seed", &plan).unwrap();
        assert!(verify_public_demo(&pack, b"public seed", &plan, &first).unwrap());
        let another = materialize_public_demo(&pack, b"public seed", &plan).unwrap();
        assert_eq!(first[0].receipt, another[0].receipt);
        assert_eq!(first[0].receipt.status, "unranked_unsigned_unadmitted");
        let mut changed = first.clone();
        changed[0].company.workforce_fixture["routine_resource"] = json!("substitution");
        assert!(!verify_public_demo(&pack, b"public seed", &plan, &changed).unwrap());
        let mut found_different = false;
        for i in 0..64 {
            let other =
                materialize_public_demo(&pack, format!("seed-{i}").as_bytes(), &plan).unwrap();
            if other[0].receipt.replay_inputs_sha256 != first[0].receipt.replay_inputs_sha256 {
                found_different = true;
                break;
            }
        }
        assert!(
            found_different,
            "public seeds select distinct supplied fixtures"
        );
    }
    #[test]
    fn inventory_lists_selected_multiple_cells() {
        let companies = crate::companies::load_dev_companies().unwrap();
        let chosen = [&companies[0], &companies[2]];
        let mut productions = BTreeMap::new();
        let mut cells = Vec::new();
        for (i, company) in chosen.iter().enumerate() {
            let production = format!("public-{i}");
            productions.insert(production.clone(), vec![(*company).clone()]);
            cells.push(DemoCell {
                industry: company.industry.clone(),
                pattern: company.operating_pattern.clone(),
                variant: "public".into(),
                production,
            });
        }
        let pack = encode(&CompanyPack {
            schema: "identitybench.v6.public-company-pack.v1".into(),
            productions,
        })
        .unwrap();
        let plan = encode(&DemoPlan {
            schema: "identitybench.v6.public-demo-plan.v1".into(),
            cells,
        })
        .unwrap();
        let inventory = public_demo_inventory(&pack, b"public-seed", &plan).unwrap();
        assert_eq!(inventory.len(), 2);
        assert_ne!(inventory[0].industry, inventory[1].industry);
        assert_ne!(inventory[0].company_sha256, inventory[1].company_sha256);
    }
    /// Reproduce with an already built target/debug/identitybench target service:
    /// cargo test -p ib-v6 --lib public_demo_replays -- --ignored --nocapture
    #[test]
    #[ignore = "requires the built local identitybench target-service executable"]
    fn public_demo_replays() {
        let company = crate::companies::load_dev_companies().unwrap().remove(0);
        let mut alternative = company.clone();
        std::mem::swap(
            &mut alternative.witness.base,
            &mut alternative.witness.changed,
        );
        alternative.witness.expected_allowed = !alternative.witness.expected_allowed;
        alternative.source_facts.insert(
            alternative.witness.attribute.clone(),
            alternative.witness.base.clone(),
        );
        let pack = CompanyPack {
            schema: "identitybench.v6.public-company-pack.v1".into(),
            productions: BTreeMap::from([("case".into(), vec![company.clone(), alternative])]),
        };
        let plan = DemoPlan {
            schema: "identitybench.v6.public-demo-plan.v1".into(),
            cells: vec![DemoCell {
                industry: company.industry.clone(),
                pattern: company.operating_pattern.clone(),
                variant: "one".into(),
                production: "case".into(),
            }],
        };
        let pack = encode(&pack).unwrap();
        let plan = encode(&plan).unwrap();
        let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/identitybench");
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..64 {
            let seed = format!("public-example-{i}");
            let chosen = materialize_public_demo(&pack, seed.as_bytes(), &plan)
                .unwrap()
                .remove(0);
            if !seen.insert(chosen.company.witness.expected_allowed) {
                continue;
            }
            let program = crate::companies::reference_program(&chosen.company);
            let (report, receipt) =
                run_public_demo(&exe, &pack, seed.as_bytes(), &plan, 0, Some(&program)).unwrap();
            assert_eq!(report.company_id, company.id);
            assert!(report.activated);
            assert!(report.integrity_ok, "{:?}", report.integrity_errors);
            assert!(verify_report_digest(&report, &receipt).unwrap());
            let branch = report
                .controls
                .iter()
                .find(|c| c.id == "base.company_policy_effect")
                .unwrap();
            assert_eq!(
                branch.expected,
                json!(chosen.company.witness.expected_allowed)
            );
            assert!(branch.passed, "base branch control failed: {branch:?}");
            if seen.len() == 2 {
                break;
            }
        }
        assert_eq!(seen.len(), 2, "two public seed-selected branch outcomes");
    }
    /// Metamorphic replay using public fixtures and the local target service.
    #[test]
    #[ignore = "requires built local target-service executable"]
    fn nonhealth_pack_handles_relabel_without_changing_outcomes() {
        fn rename(value: &mut Value, from: &str, to: &str) {
            match value {
                Value::String(text) => *text = text.replace(from, to),
                Value::Array(values) => {
                    for value in values {
                        rename(value, from, to);
                    }
                }
                Value::Object(values) => {
                    for value in values.values_mut() {
                        rename(value, from, to);
                    }
                }
                _ => {}
            }
        }
        let original = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.industry == "retail")
            .unwrap();
        let east = original.topology["regional_entitlements"]["operations"]
            .as_str()
            .unwrap()
            .to_owned();
        let west = original.topology["regional_entitlements"]["west"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(east, west);
        let mut data = serde_json::to_value(&original).unwrap();
        rename(&mut data, &east, "opaque-workspace-7");
        rename(&mut data, &west, "opaque-workspace-9");
        let renamed: DevCompany = serde_json::from_value(data).unwrap();
        let pack = CompanyPack {
            schema: "identitybench.v6.public-company-pack.v1".into(),
            productions: BTreeMap::from([
                ("original".into(), vec![original.clone()]),
                ("renamed".into(), vec![renamed.clone()]),
            ]),
        };
        let bytes = encode(&pack).unwrap();
        let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/identitybench");
        let mut scores = Vec::new();
        for (slot, company) in [("original", &original), ("renamed", &renamed)] {
            let plan = DemoPlan {
                schema: "identitybench.v6.public-demo-plan.v1".into(),
                cells: vec![DemoCell {
                    industry: company.industry.clone(),
                    pattern: company.operating_pattern.clone(),
                    variant: slot.into(),
                    production: slot.into(),
                }],
            };
            let plan = encode(&plan).unwrap();
            let program = crate::companies::reference_program(company);
            let (report, receipt) = run_public_demo(
                &exe,
                &bytes,
                b"public-relabel-seed",
                &plan,
                0,
                Some(&program),
            )
            .unwrap();
            assert!(
                report.integrity_ok && report.score.clean,
                "{slot}: {:?}",
                report.integrity_errors
            );
            assert!(verify_report_digest(&report, &receipt).unwrap());
            if slot == "renamed" {
                let events = &report.evidence["workforce"]["forks"];
                let serialized = serde_json::to_string(events).unwrap();
                assert!(
                    serialized.contains("opaque-workspace-7")
                        && serialized.contains("opaque-workspace-9")
                );
                assert!(!serialized.contains(&east) && !serialized.contains(&west));
            }
            scores.push(report.score.tenths);
        }
        assert_eq!(scores[0], scores[1]);
    }
}
