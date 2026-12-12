use serde_json::{Value, json};
use std::process::Command;

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_identitybench"));
    command.args(["v6", "validate-plan"]);
    command
}

#[test]
fn public_dev_reports_actual_structure_without_retrospective_design_admission() {
    let output = cli().arg("--public-dev").output().unwrap();
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["companies"].as_array().unwrap().len(), 12);
    assert_eq!(value["existing_dev_inventory_gate"]["status"], "passed");
    assert_eq!(value["prospective_gate_applied_to_dev"], false);
    assert_eq!(value["fixtures_changed"], false);
    assert_eq!(
        value["prospective_domain_design"]["domain_components"],
        json!([[1, 2, 4, 5, 8], [3, 6, 7]])
    );
}

#[test]
fn public_synthetic_plan_passes_without_host_or_provider_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("plan.json");
    let industries = [
        "healthcare",
        "financial_services",
        "manufacturing",
        "higher_education",
        "retail",
        "software_services",
    ];
    let patterns = [
        "distributed_workforce",
        "partner_collaboration",
        "customer_multi_tenancy",
        "automated_service_delivery",
    ];
    let mut companies = Vec::new();
    for (i, industry) in industries.iter().enumerate() {
        for (j, pattern) in patterns.iter().enumerate() {
            let index = i * 4 + j;
            companies.push(json!({"id":format!("desk-{index}"),"industry":industry,"pattern":pattern,
                "shape":"lite","posture":index%3+1,"active_domains":[index%8+1,(index+1)%8+1,(index+2)%8+1]}));
        }
    }
    let mut plan = json!({"schema":"identitybench.v6.public-tier-plan.v1","tier":"v6_lite","companies":companies});
    std::fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let output = cli()
        .arg("--input")
        .arg(&path)
        .env("CODEX_HOME", directory.path().join("no-provider-config"))
        .env(
            "IDENTITYBENCH_JAVA",
            directory.path().join("no-host-prerequisites"),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["composition_and_design_gate"]["status"], "passed");
    assert_eq!(value["pack_materialized"], false);
    assert_eq!(value["release_eligible"], false);
    plan["companies"][0]["active_domains"] = json!([1, 2, 3, 4]);
    std::fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
    assert!(
        !cli()
            .arg("--input")
            .arg(&path)
            .output()
            .unwrap()
            .status
            .success()
    );
    plan["companies"][0]["operator_reference"] = json!({});
    std::fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
    assert!(
        !cli()
            .arg("--input")
            .arg(&path)
            .output()
            .unwrap()
            .status
            .success()
    );
}
