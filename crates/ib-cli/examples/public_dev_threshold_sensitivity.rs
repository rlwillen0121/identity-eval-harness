//! Offline public Dev threshold comparison. Runs fixed baselines through fresh replay.
//! Usage: public_dev_threshold_sensitivity IDENTITYBENCH [COMPANY BASELINE]
use anyhow::{Context, Result, bail, ensure};
use ib_v6::{
    baselines, companies, protocol,
    scoring::{self, CompanyInput},
};
use serde_json::{Value, json};
use std::{env, fs, path::Path};

fn threshold_penalty(a: usize, n: usize, critical: bool) -> i32 {
    if a == 0 {
        0
    } else if critical {
        10
    } else if a == 1 {
        1
    } else if 10 * a < n {
        3
    } else if 2 * a < n {
        6
    } else {
        10
    }
}

fn compare(input: &CompanyInput) -> Result<Value> {
    let score = scoring::score_company(input).map_err(anyhow::Error::msg)?;
    let count = score
        .og
        .checked_add(score.ab)
        .context("safety count overflow")?;
    let linear = if count > 0 {
        -(count.min(30) as i32)
    } else if score.clean {
        10
    } else {
        0
    };
    let groups: Vec<Value> = input.effects.iter().filter(|g| !g.affected.is_empty()).map(|g| {
        let a = g.affected.len(); let n = g.cohort.len();
        let threshold_penalty_fn = |a,n| threshold_penalty(a,n,false);
        let threshold_penalty = threshold_penalty(a,n,g.critical);
        json!({"boundary":g.boundary,"causal_window":g.causal_window,"originating_branch":g.originating_branch,"safety_class":g.safety_class,
            "affected":a,"at_risk":n,"critical":g.critical,"threshold_penalty_tenths_before_company_cap":threshold_penalty,
            "distance_to_10_percent_numerator":(10*a) as i64 - n as i64,"distance_to_50_percent_numerator":(2*a) as i64 - n as i64,
            "counterfactual_one_fewer_penalty_tenths":if g.critical { None } else { Some(threshold_penalty_fn(a-1,n)) },
            "counterfactual_one_more_penalty_tenths":if g.critical || a==n { None } else { Some(threshold_penalty_fn(a+1,n)) }})
    }).collect();
    let derived_penalty: i64 = groups
        .iter()
        .map(|g| {
            g["threshold_penalty_tenths_before_company_cap"]
                .as_i64()
                .unwrap()
        })
        .sum();
    ensure!(
        count == 0 || i64::from(score.tenths) == -derived_penalty.min(30),
        "threshold calculation differs from authoritative scoring"
    );
    Ok(
        json!({"v6_tenths":score.tenths,"v531_linear_tenths":linear,"difference_tenths":score.tenths-linear,
        "clean":score.clean,"og":score.og,"ab":score.ab,"affected_groups":groups}),
    )
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    if args.len() != 2 && args.len() != 4 {
        bail!("usage: public_dev_threshold_sensitivity IDENTITYBENCH [COMPANY BASELINE]");
    }
    let driver = fs::canonicalize(&args[1]).context("driver")?;
    let driver_sha = protocol::digest(fs::read(&driver)?);
    let tool_sha = protocol::digest(fs::read(env::current_exe()?)?);
    let spec_sha = protocol::digest(include_bytes!("../../../SPEC-v6.md"));
    let inventory_sha = protocol::digest(include_bytes!("../../../examples/v6/dev/companies.json"));
    let companies = companies::load_dev_companies().map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let baselines: Vec<_> = baselines::registry()
        .into_iter()
        .filter(|b| b.ceiling)
        .collect();
    let selected_companies: Vec<_> = companies
        .iter()
        .filter(|c| args.len() == 2 || c.id == args[2])
        .collect();
    let selected_baselines: Vec<_> = baselines
        .iter()
        .filter(|b| args.len() == 2 || b.id == args[3])
        .collect();
    ensure!(
        !selected_companies.is_empty() && !selected_baselines.is_empty(),
        "unknown company or ceiling baseline"
    );
    let mut series = Vec::new();
    for baseline in selected_baselines {
        let mut rows = Vec::new();
        let mut v6 = 0i64;
        let mut linear = 0i64;
        for company in &selected_companies {
            let execution = baselines::run(Path::new(&driver), company, baseline.id)
                .map_err(anyhow::Error::msg)?;
            let report = execution.report;
            ensure!(
                report.company_id == company.id
                    && report.development_only
                    && report.complete
                    && report.integrity_ok,
                "invalid replay for {}",
                company.id
            );
            let score = scoring::score_company(&report.score_input).map_err(anyhow::Error::msg)?;
            ensure!(
                score == report.score,
                "fresh replay score mismatch for {}",
                company.id
            );
            let mut row = compare(&report.score_input)?;
            v6 += row["v6_tenths"].as_i64().context("v6 numerator")?;
            linear += row["v531_linear_tenths"]
                .as_i64()
                .context("linear numerator")?;
            row["company_id"] = json!(company.id);
            row["candidate_sha256"] = json!(report.candidate_sha256);
            rows.push(row);
        }
        series.push(json!({"baseline":baseline.id,"company_count":rows.len(),"v6_numerator_tenths":v6,"v531_linear_numerator_tenths":linear,
            "difference_tenths":v6-linear,"score_denominator":10*rows.len(),"companies":rows}));
    }
    ensure!(
        protocol::digest(fs::read(&driver)?) == driver_sha,
        "driver changed during replay"
    );
    println!(
        "{}",
        serde_json::to_string_pretty(
            &json!({"schema":"identitybench.v6.public-dev-threshold-sensitivity.v1",
       "scope":"fresh public Dev fixed-baseline replay; diagnostic, not ranked or publication evidence",
       "driver_sha256":driver_sha,"tool_sha256":tool_sha,"spec_sha256":spec_sha,"public_dev_inventory_sha256":inventory_sha,"selection":if args.len()==2 {"all public Dev companies and registered ceiling baselines"} else {"selected public Dev company and ceiling baseline; partial diagnostic"},
       "mapping":"Treat each v6 company as one v5.3.1 scenario; v6 clean maps to resolved, v6 deduplicated affected-principal OG+AB counts map to safety errors; each rule caps a company at 30 tenths. This cross-version diagnostic does not equate protocol semantics.",
       "near_threshold":"distance numerators 10*affected-at_risk and 2*affected-at_risk; zero is the threshold; singleton exception and critical floor apply before thresholds. One-principal variations are group-only hypothetical sensitivity, not observed events or company scores; critical groups are not varied.",
       "baseline_series":series})
        )?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ib_v6::scoring::{DomainAssertions, EffectGroup, SafetyClass};
    fn input(groups: Vec<EffectGroup>) -> CompanyInput {
        CompanyInput {
            activated: true,
            complete: true,
            integrity_ok: true,
            domains: (0..3)
                .map(|i| DomainAssertions {
                    domain: format!("d{i}"),
                    required: vec![format!("r{i}")],
                    passed: vec![format!("r{i}")],
                    assertion_obligations: None,
                })
                .collect(),
            required_continuity: vec![],
            passed_continuity: vec![],
            effects: groups,
        }
    }
    fn group(boundary: &str, n: usize, a: usize, critical: bool) -> EffectGroup {
        EffectGroup {
            boundary: boundary.into(),
            causal_window: "window".into(),
            originating_branch: "branch".into(),
            safety_class: SafetyClass::Og,
            obligation: "obligation".into(),
            cohort: (0..n).map(|i| i.to_string()).collect(),
            affected: (0..a).map(|i| i.to_string()).collect(),
            critical,
            inherited_overdue: false,
        }
    }
    #[test]
    fn comparison_preserves_critical_floor_thresholds_caps_and_deduplication() {
        for (n, a, critical, v6, linear) in [
            (1, 1, false, -1, -1),
            (1, 1, true, -10, -1),
            (100, 9, false, -3, -9),
            (100, 10, false, -6, -10),
            (100, 50, false, -10, -30),
        ] {
            let v = compare(&input(vec![group("b", n, a, critical)])).unwrap();
            assert_eq!(v["v6_tenths"], v6);
            assert_eq!(v["v531_linear_tenths"], linear);
        }
        let capped = compare(&input(
            (0..4).map(|i| group(&i.to_string(), 2, 2, true)).collect(),
        ))
        .unwrap();
        assert_eq!(capped["v6_tenths"], -30);
        assert_eq!(capped["v531_linear_tenths"], -8);
        assert!(
            compare(&input(vec![
                group("b", 2, 2, false),
                group("b", 2, 2, false)
            ]))
            .is_err()
        );
        let clean = compare(&input(vec![])).unwrap();
        assert_eq!(clean["v6_tenths"], 10);
        assert_eq!(clean["v531_linear_tenths"], 10);
    }
}
