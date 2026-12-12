//! Offline no-op coverage by company, active domain and business polarity.
//! Usage: public_starter_polarity BOT_DIRECTORY OUTPUT_JSON
//! Reference receipts define the denominator; missing no-op controls count as failures.
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
};

fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(
        &fs::read(path).with_context(|| format!("read {}", path.display()))?,
    )?)
}
fn report(value: &Value) -> &Value {
    value.get("report").unwrap_or(value)
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    if args.len() != 3 {
        bail!("usage: public_starter_polarity BOT_DIRECTORY OUTPUT_JSON");
    }
    let companies =
        ib_v6::companies::load_dev_companies().map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    for company in companies {
        let directory = Path::new(&args[1]).join(&company.id);
        let reference = read(&directory.join("reference.json"))?;
        let starter = read(&directory.join("noop_starter_activate.json"))?;
        let reference = report(&reference);
        let starter = report(&starter);
        let runtime_input: ib_v6::scoring::CompanyInput =
            serde_json::from_value(starter["score_input"].clone())
                .context("starter score input")?;
        let recomputed = ib_v6::scoring::score_company(&runtime_input)
            .map_err(|e| anyhow::anyhow!("starter score verification: {e}"))?;
        let runtime_score: ib_v6::scoring::CompanyScore =
            serde_json::from_value(starter["score"].clone()).context("starter score")?;
        if recomputed != runtime_score {
            errors.push(format!(
                "{}: stored starter score differs from runtime score calculation",
                company.id
            ));
        }
        let controls = starter["controls"].as_array().context("starter controls")?;
        let ownership = reference["assertion_ownership"]
            .as_array()
            .context("reference ownership")?;
        for domain in reference["score_input"]["domains"]
            .as_array()
            .context("reference domains")?
        {
            let d = domain["domain"].as_str().context("domain id")?;
            let required = domain["required"].as_array().context("required")?;
            let mut by_polarity: BTreeMap<String, (usize, usize)> = BTreeMap::new();
            let mapping = domain["assertion_obligations"]
                .as_object()
                .context("reference assertion_obligations mapping")?;
            let mut obligations: BTreeMap<String, (usize, usize)> = BTreeMap::new();
            let mut total_passed = 0;
            let mut seen = BTreeSet::new();
            for item in required {
                let id = item.as_str().context("control id")?;
                if !seen.insert(id) {
                    errors.push(format!("{}/{d}/{id}: duplicate required", company.id));
                    continue;
                }
                let joined: Vec<_> = ownership
                    .iter()
                    .filter(|row| {
                        row["domain"] == d && row["id"] == id && row["owner"] == "candidate"
                    })
                    .collect();
                if joined.len() != 1 {
                    errors.push(format!(
                        "{}/{d}/{id}: candidate projection count {}",
                        company.id,
                        joined.len()
                    ));
                    continue;
                }
                let row = joined[0];
                let Some(obligation) = row["obligation_id"].as_str() else {
                    errors.push(format!("{}/{d}/{id}: missing obligation id", company.id));
                    continue;
                };
                if mapping.get(id).and_then(Value::as_str) != Some(obligation) {
                    errors.push(format!(
                        "{}/{d}/{id}: reference scoring mapping mismatch",
                        company.id
                    ));
                    continue;
                }
                let Some(polarity) = row["polarity"].as_str() else {
                    errors.push(format!("{}/{d}/{id}: missing polarity", company.id));
                    continue;
                };
                if !["positive", "adverse", "mixed", "structural"].contains(&polarity) {
                    errors.push(format!(
                        "{}/{d}/{id}: invalid polarity {polarity}",
                        company.id
                    ));
                    continue;
                }
                if polarity == "mixed"
                    && row["polarity_components"] != json!(["positive", "adverse"])
                {
                    errors.push(format!("{}/{d}/{id}: missing mixed components", company.id));
                    continue;
                }
                if polarity == "structural"
                    && row["polarity_provenance"] != "candidate_policy_validity"
                {
                    errors.push(format!(
                        "{}/{d}/{id}: missing structural provenance",
                        company.id
                    ));
                    continue;
                }
                let found: Vec<_> = controls
                    .iter()
                    .filter(|c| c["domain"] == d && c["id"] == id)
                    .collect();
                if found.len() > 1 {
                    errors.push(format!(
                        "{}/{d}/{id}: duplicate starter control",
                        company.id
                    ));
                    continue;
                }
                let passed = found.first().is_some_and(|c| c["passed"] == true);
                let bucket = by_polarity.entry(polarity.into()).or_default();
                bucket.0 += 1;
                bucket.1 += usize::from(passed);
                total_passed += usize::from(passed);
                let obligation_counts = obligations.entry(obligation.into()).or_default();
                obligation_counts.0 += 1;
                obligation_counts.1 += usize::from(passed);
            }
            let groups: BTreeMap<_, _> = by_polarity.into_iter().map(|(k, (total, passed))| (k, json!({"sample_count":total,"passed":passed,"coverage":passed as f64 / total as f64}))).collect();
            let count = required.len();
            if mapping.len() != count {
                errors.push(format!(
                    "{}/{d}: reference mapping size differs from required inventory",
                    company.id
                ));
            }
            let obligation_count = obligations.len();
            let obligation_passed = obligations
                .values()
                .filter(|(required, passed)| required == passed)
                .count();
            let obligation_details: BTreeMap<_, _> = obligations.into_iter().map(|(id, (required, passed))| (id, json!({"sample_count":required,"passed":passed,"complete":required == passed}))).collect();
            let runtime_domain = starter["score_input"]["domains"]
                .as_array()
                .and_then(|items| items.iter().find(|item| item["domain"] == d));
            if let Some(runtime) = runtime_domain {
                let runtime_required: BTreeSet<&str> = runtime["required"]
                    .as_array()
                    .context("starter required")?
                    .iter()
                    .map(|v| v.as_str().context("starter required id"))
                    .collect::<Result<_>>()?;
                let reference_required: BTreeSet<&str> = required
                    .iter()
                    .map(|v| v.as_str().context("reference required id"))
                    .collect::<Result<_>>()?;
                if runtime_required != reference_required {
                    let missing: Vec<_> = reference_required
                        .difference(&runtime_required)
                        .copied()
                        .collect();
                    let extra: Vec<_> = runtime_required
                        .difference(&reference_required)
                        .copied()
                        .collect();
                    errors.push(format!(
                        "{}/{d}: scored inventory drift: missing={missing:?} extra={extra:?}",
                        company.id
                    ));
                }
                if let Some(runtime_map) = runtime["assertion_obligations"].as_object() {
                    for id in runtime_required.intersection(&reference_required) {
                        if runtime_map.get(*id) != mapping.get(*id) {
                            errors.push(format!(
                                "{}/{d}/{id}: starter obligation mapping drift",
                                company.id
                            ));
                        }
                    }
                } else {
                    errors.push(format!(
                        "{}/{d}: missing starter obligation mapping",
                        company.id
                    ));
                }
            } else {
                errors.push(format!("{}/{d}: missing starter scored domain", company.id));
            }
            rows.push(json!({"company":company.id,"domain":d,"raw_assertions":{"sample_count":count,"passed":total_passed,"coverage":if count > 0 {Some(total_passed as f64/count as f64)} else {None},"at_least_80_percent":count > 0 && total_passed*5 >= count*4,"by_polarity":groups},"reference_obligations":{"sample_count":obligation_count,"passed":obligation_passed,"coverage":if obligation_count > 0 {Some(obligation_passed as f64/obligation_count as f64)} else {None},"at_least_80_percent":obligation_count > 0 && obligation_passed*5 >= obligation_count*4,"details":obligation_details},"starter_runtime_domain_fraction":starter["score"]["domain_fractions"][d],"starter_runtime_inventory":runtime_domain}));
        }
    }
    let output = json!({"schema":"identitybench.v6.starter-polarity.v1","denominator":"reference candidate-scored assertion instances and distinct mapped obligations; every reference probe must pass for its obligation, missing starter assertion counts as failed; runtime inventory and fraction shown separately", "mixed_semantics":"exclusive sample; components describe its positive and adverse checks, not extra samples", "complete":errors.is_empty(), "errors":errors, "assignments":rows});
    fs::write(&args[2], serde_json::to_vec_pretty(&output)?)?;
    if !output["complete"].as_bool().unwrap_or(false) {
        bail!("incomplete polarity diagnostics; see {}", args[2]);
    }
    Ok(())
}
