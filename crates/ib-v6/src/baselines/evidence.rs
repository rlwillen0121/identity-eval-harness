//! File-backed admission of a complete offline public shortcut panel.
use super::*;
use std::collections::BTreeMap;
use std::fs;

const FIXED_REPORTS: [&str; 5] = [
    "noop_starter_activate",
    "schema_minimal",
    "birthright_only",
    "allow_all",
    "deny_all",
];

fn report_inventory(
    summary: &Value,
    companies: &[crate::companies::DevCompany],
) -> Result<BTreeMap<String, String>, String> {
    let expected: std::collections::BTreeSet<String> = companies
        .iter()
        .flat_map(|c| {
            FIXED_REPORTS
                .iter()
                .map(|id| format!("{}/{id}.json", c.id))
                .chain(std::iter::once(format!("{}/reference.json", c.id)))
        })
        .collect();
    let mut pins = BTreeMap::new();
    for row in summary["report_sha256"]
        .as_array()
        .ok_or("missing report digest inventory")?
    {
        let path = row["path"].as_str().ok_or("invalid report path")?;
        let hash = row["sha256"].as_str().ok_or("invalid report digest")?;
        if !expected.contains(path)
            || hash.len() != 64
            || !hash
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            || pins.insert(path.to_owned(), hash.to_owned()).is_some()
        {
            return Err("invalid or duplicate report digest inventory".into());
        }
    }
    if pins.len() != expected.len() {
        return Err("incomplete report digest inventory".into());
    }
    Ok(pins)
}

fn pinned_report(
    root: &Path,
    pins: &BTreeMap<String, String>,
    path: &str,
) -> Result<Vec<u8>, String> {
    let bytes = fs::read(root.join(path)).map_err(|e| e.to_string())?;
    if pins.get(path) != Some(&crate::protocol::digest(&bytes)) {
        return Err("shortcut report digest mismatch".into());
    }
    Ok(bytes)
}

fn verified_directional_rows(
    summary: &Value,
    recomputed: &BTreeMap<(String, String, u8), Value>,
) -> Result<(), String> {
    let panel = &summary["bidirectional_nonvacuity"];
    if panel["version"] != nonvacuity::VERSION || panel["complete"] != true {
        return Err("missing or incomplete directional shortcut proof".into());
    }
    let rows = panel["rows"].as_array().ok_or("missing directional rows")?;
    let mut matched = std::collections::BTreeSet::new();
    for row in rows {
        let key = (
            row["company"]
                .as_str()
                .ok_or("missing directional company")?
                .to_owned(),
            row["baseline"]
                .as_str()
                .ok_or("missing directional baseline")?
                .to_owned(),
            row["domain"]
                .as_u64()
                .and_then(|d| u8::try_from(d).ok())
                .ok_or("invalid directional domain")?,
        );
        if !matched.insert(key.clone())
            || recomputed.get(&key) != Some(row)
            || row["passed"] != true
        {
            return Err("directional shortcut row disagrees with its target evidence".into());
        }
    }
    if matched.len() != recomputed.len() || matched.len() != 72 {
        return Err("incomplete directional company, policy and domain coverage".into());
    }
    Ok(())
}

/// Verify actual fixed-plan/replay receipts, not a caller's copied summary flag.
/// Mean values are recomputed from all sixty current public-company artifacts.
pub fn verify_shortcut_artifacts(
    summary_path: &Path,
    preregistration_path: &Path,
    expected_driver_sha256: &str,
    expected_source_sha256: &str,
) -> Result<Value, String> {
    let read = |p: &Path| fs::read(p).map_err(|e| e.to_string());
    let summary_bytes = read(summary_path)?;
    let prereg_bytes = read(preregistration_path)?;
    let summary: Value = serde_json::from_slice(&summary_bytes).map_err(|e| e.to_string())?;
    let prereg: Value = serde_json::from_slice(&prereg_bytes).map_err(|e| e.to_string())?;
    let require = |ok: bool, message: &str| if ok { Ok(()) } else { Err(message.to_string()) };
    require(
        summary["schema"] == "identitybench.v6.public-shortcuts-summary.v2",
        "shortcut summary version unsupported",
    )?;
    require(
        expected_driver_sha256.len() == 64 && expected_source_sha256.len() == 64,
        "shortcut admission requires exact driver/source fingerprints",
    )?;
    require(
        summary["driver_executable_sha256"] == expected_driver_sha256
            && prereg["pinned_executable_sha256"] == expected_driver_sha256,
        "shortcut driver mismatch",
    )?;
    require(
        summary["source_manifest_sha256"] == expected_source_sha256
            && prereg["source_manifest_sha256"] == expected_source_sha256,
        "shortcut source manifest mismatch",
    )?;
    for field in [
        "full_gate_complete",
        "ceiling_complete",
        "scope_measurement_complete",
        "polarity_complete",
        "no_noop_solves",
    ] {
        require(summary[field] == true, "shortcut gate incomplete")?;
    }
    for field in [
        "missing_scope",
        "missing_polarity",
        "invalid_fixed_plans",
        "errors",
    ] {
        require(
            summary[field].as_array().is_some_and(Vec::is_empty),
            "shortcut gate has missing or malformed evidence",
        )?;
    }
    let root = summary_path.parent().ok_or("summary parent missing")?;
    require(
        crate::protocol::digest(read(&root.join("identitybench-pinned"))?)
            == expected_driver_sha256,
        "shortcut pinned executable bytes changed",
    )?;
    let companies = crate::companies::load_dev_companies().map_err(|e| e.to_string())?;
    require(companies.len() == 12, "shortcut public suite size changed")?;
    let pins = report_inventory(&summary, &companies)?;
    let mut shortcuts = Vec::new();
    let mut directional = BTreeMap::new();
    for id in FIXED_REPORTS {
        let mut accuracies = Vec::new();
        for company in &companies {
            let path = format!("{}/{id}.json", company.id);
            let run: BaselineExecution =
                serde_json::from_slice(&pinned_report(root, &pins, &path)?)
                    .map_err(|e| e.to_string())?;
            require(
                run.plan.registry == REGISTRY_VERSION
                    && run.plan.baseline == id
                    && run.report.company_id == company.id,
                "shortcut run identity mismatch",
            )?;
            require(
                run.report.complete && run.report.integrity_ok,
                "shortcut run incomplete or invalid",
            )?;
            require(
                prereg["fixed_programs"][&company.id][id]["plan"]
                    == serde_json::to_value(&run.plan).map_err(|e| e.to_string())?,
                "shortcut run does not match preregistered plan",
            )?;
            require(
                missing_business_polarity(&run.report).is_empty(),
                "shortcut polarity coverage missing",
            )?;
            require(
                missing_shortcut_scope(&run, company).is_empty(),
                "shortcut native operation scope missing",
            )?;
            let computed = crate::scoring::score_company(&run.report.score_input)?;
            require(
                computed.tenths == run.report.score.tenths
                    && computed.og == run.report.score.og
                    && computed.ab == run.report.score.ab
                    && computed.clean == run.report.score.clean
                    && computed.activated == run.report.activated
                    && computed.domain_accuracy.is_finite()
                    && (computed.domain_accuracy - run.report.score.domain_accuracy).abs() < 1e-12,
                "shortcut score disagrees with its recorded assertions or safety effects",
            )?;
            if run.report.activated {
                let mut program = crate::companies::starter_program(company)
                    .as_object()
                    .cloned()
                    .ok_or("starter is not object")?;
                for (resource, body) in &run.plan.writes {
                    program.insert(resource.clone(), body.clone());
                }
                require(
                    crate::workbench::program_digest(&Value::Object(program))
                        == run.report.candidate_sha256,
                    "shortcut frozen candidate mismatch",
                )?;
                require(
                    run.activation_results
                        .iter()
                        .any(|r| r["action"] == "activate" && r["status"] == "OK"),
                    "shortcut activation receipt missing",
                )?;
            }
            if matches!(id, "allow_all" | "deny_all") {
                for check in nonvacuity::evaluate(company, id, Some(&run.report)) {
                    let key = (company.id.clone(), id.to_owned(), check.domain);
                    // Compare the persisted representation on both sides, including
                    // the score fraction encoded by the JSON writer.
                    let bytes = serde_json::to_vec(&check).map_err(|e| e.to_string())?;
                    let stored_row = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                    if !check.passed || directional.insert(key, stored_row).is_some() {
                        return Err("missing, failed or duplicate directional consequence".into());
                    }
                }
                for &domain in &company.active_domains {
                    let declared = scope::universe(company, domain);
                    let pin = &prereg["scope_universes"][&company.id][domain.to_string().as_str()];
                    require(
                        pin["operations"] == json!(declared)
                            && pin["sha256"]
                                == crate::protocol::digest(
                                    serde_json::to_vec(&declared).map_err(|e| e.to_string())?,
                                ),
                        "shortcut operation universe differs from preregistration",
                    )?;
                }
            }
            accuracies.push(computed.domain_accuracy);
        }
        let mean = accuracies.iter().sum::<f64>() / companies.len() as f64;
        let reported = &summary["baselines"][id];
        require(
            reported["complete"] == true
                && reported["measured"] == 12
                && reported["expected"] == 12,
            "shortcut mean lacks complete actual suite",
        )?;
        require(
            reported["mean_domain_accuracy"]
                .as_f64()
                .is_some_and(|v| (v - mean).abs() < 1e-12),
            "shortcut mean differs from actual replay receipts",
        )?;
        shortcuts.push(json!({"id":id,"whole_dev_domain_accuracy":mean}));
    }
    // Reference polarity must also be complete globally, independently of which
    // candidate assertions happen to appear in any shortcut's score input.
    for company in &companies {
        let reference: ReplayReport = serde_json::from_slice(&pinned_report(
            root,
            &pins,
            &format!("{}/reference.json", company.id),
        )?)
        .map_err(|e| e.to_string())?;
        require(
            reference.activated
                && reference.complete
                && reference.integrity_ok
                && reference.score.clean
                && missing_business_polarity(&reference).is_empty(),
            "shortcut reference/semantic coverage incomplete",
        )?;
    }
    let expected_rows = companies
        .iter()
        .map(|c| c.active_domains.len())
        .sum::<usize>()
        * 2;
    require(
        summary["expected_scope_rows"] == expected_rows
            && summary["scope_observations"]
                .as_array()
                .is_some_and(|r| r.len() == expected_rows),
        "shortcut scope panel cardinality mismatch",
    )?;
    require(
        read(summary_path)? == summary_bytes && read(preregistration_path)? == prereg_bytes,
        "shortcut evidence changed during verification",
    )?;
    for path in pins.keys() {
        pinned_report(root, &pins, path)?;
    }
    verified_directional_rows(&summary, &directional)?;
    Ok(
        json!({"schema":"identitybench.v6.verified-shortcuts.v1","shortcuts":shortcuts,
        "summary_sha256":crate::protocol::digest(summary_bytes),"preregistration_sha256":crate::protocol::digest(prereg_bytes),
        "driver_executable_sha256":expected_driver_sha256,"source_manifest_sha256":expected_source_sha256}),
    )
}

#[cfg(test)]
mod directional_admission_tests {
    use super::*;

    #[test]
    fn report_inventory_rejects_missing_duplicate_and_changed_bytes() {
        let companies = crate::companies::load_dev_companies().unwrap();
        let digest = crate::protocol::digest(b"original");
        let mut entries = Vec::new();
        for company in &companies {
            for id in FIXED_REPORTS.into_iter().chain(["reference"]) {
                entries.push(json!({"path":format!("{}/{id}.json", company.id),"sha256":digest}));
            }
        }
        let summary = json!({"report_sha256":entries});
        let pins = report_inventory(&summary, &companies).unwrap();
        let mut bad = summary.clone();
        bad["report_sha256"].as_array_mut().unwrap().pop();
        assert!(report_inventory(&bad, &companies).is_err());
        let mut bad = summary.clone();
        let duplicate = bad["report_sha256"][0].clone();
        bad["report_sha256"].as_array_mut().unwrap().push(duplicate);
        assert!(report_inventory(&bad, &companies).is_err());
        let root = std::env::temp_dir().join(format!("ib-v6-report-pin-{}", std::process::id()));
        let path = format!("{}/reference.json", companies[0].id);
        fs::create_dir_all(root.join(&companies[0].id)).unwrap();
        fs::write(root.join(&path), b"original").unwrap();
        assert!(pinned_report(&root, &pins, &path).is_ok());
        fs::write(root.join(&path), b"substituted").unwrap();
        assert!(pinned_report(&root, &pins, &path).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn summary_flags_cannot_substitute_duplicate_or_edited_directional_rows() {
        let mut expected = BTreeMap::new();
        let mut rows = Vec::new();
        for company in crate::companies::load_dev_companies().unwrap() {
            for policy in ["allow_all", "deny_all"] {
                for &domain in &company.active_domains {
                    let row = json!({"company":company.id,"domain":domain,"baseline":policy,"passed":true,"qualifying_effects":["witness"]});
                    expected.insert((company.id.clone(), policy.to_owned(), domain), row.clone());
                    rows.push(row);
                }
            }
        }
        let mut summary = json!({"bidirectional_nonvacuity":{"version":nonvacuity::VERSION,"complete":true,"rows":rows}});
        assert!(verified_directional_rows(&summary, &expected).is_ok());
        summary["bidirectional_nonvacuity"]["rows"][0]["qualifying_effects"] = json!([]);
        assert!(verified_directional_rows(&summary, &expected).is_err());
        summary["bidirectional_nonvacuity"]["rows"][0] =
            summary["bidirectional_nonvacuity"]["rows"][1].clone();
        assert!(verified_directional_rows(&summary, &expected).is_err());
        assert!(verified_directional_rows(&json!({"full_gate_complete":true}), &expected).is_err());
    }
}
