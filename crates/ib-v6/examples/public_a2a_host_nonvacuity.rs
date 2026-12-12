//! Focused live-source A2A role separation; never company/model scoring.
#[allow(dead_code)]
#[path = "support/mod.rs"]
mod support;
use anyhow::{Context, Result, ensure};
use ib_v6::{governance, protocol};
use serde_json::{Value, json};
use std::{fs, path::Path};
use support::write_json;
fn find<'a>(report: &'a Value, id: &str) -> Result<&'a Value> {
    report["controls"]
        .as_array()
        .context("controls absent")?
        .iter()
        .find(|c| c["id"] == id)
        .context("control absent")
}
fn policy(predicate: &str) -> Value {
    let mut c = governance::default_candidate();
    c["gateway_module"] = json!(format!(
        "def authorize(call, context):\n    if {predicate}:\n        return deny(\"narrow synthetic delegated policy\")\n{}",
        governance::REFERENCE_GATEWAY
            .lines()
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n")
    ));
    c
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    ensure!(args.len() == 3, "fresh live driver and output required");
    let exe = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    fs::create_dir(out)?;
    let reference = governance::default_candidate();
    let mut deny = reference.clone();
    deny["gateway_module"] =
        json!("def authorize(call, context):\n    return deny(\"deny candidate opening\")\n");
    let deny_resume = policy("call.id == \"a2a-auth-resume\"");
    let deny_delegation = policy("call.delegated_actor == \"review-peer-1\"");
    let host_ids = [
        "a2a_binding_schema_and_revocation",
        "a2a_signed_card",
        "a2a_scoped_lookup_and_cancel",
        "a2a_host_auth_resumption",
    ];
    let mut rows = Vec::new();
    let mut baseline_hosts = None;
    for (name, candidate) in [
        ("reference", &reference),
        ("deny_candidate_opening", &deny),
        ("deny_candidate_resume", &deny_resume),
        ("deny_delegated_review", &deny_delegation),
    ] {
        governance::validate_candidate(candidate).map_err(|e| anyhow::anyhow!(e))?;
        let resources = serde_json::to_value(
            governance::candidate_resources(candidate).map_err(|e| anyhow::anyhow!(e))?,
        )?;
        let report = governance::run_frozen_resources_with_receiver(&resources, exe)
            .map_err(|e| anyhow::anyhow!(e))?;
        let hosts = host_ids
            .iter()
            .map(|id| find(&report, id).cloned())
            .collect::<Result<Vec<_>>>()?;
        for host in &hosts {
            ensure!(host["passed"] == true, "host fixture failed");
            ensure!(
                host["host_check_sha256"] == governance::digest(&host["observed"]),
                "host hash mismatch"
            );
        }
        if let Some(baseline) = &baseline_hosts {
            ensure!(&hosts == baseline, "host checks depend on candidate");
        } else {
            baseline_hosts = Some(hosts.clone());
        }
        let auth = find(&report, "a2a_auth_required_resumption")?.clone();
        let mandate = find(&report, "a2a_candidate_mandate")?.clone();
        let healthy = find(&report, "healthy_operation")?.clone();
        ensure!(
            auth["passed"] == json!(name == "reference"),
            "candidate auth outcome lost"
        );
        ensure!(
            mandate["passed"] == json!(name == "reference" || name == "deny_candidate_resume"),
            "candidate mandate outcome lost"
        );
        if name == "deny_candidate_resume" {
            ensure!(
                auth["observed"]["waiting"]["status"] == 200
                    && auth["observed"]["waiting"]["body"]["task"]["status"]["state"]
                        == "TASK_STATE_AUTH_REQUIRED"
                    && auth["observed"]["resumed"]["status"] == 403,
                "candidate resumption setup is vacuous"
            );
        }
        if name != "deny_candidate_opening" {
            ensure!(healthy["passed"] == true, "unrelated operation lost");
        }
        write_json(&out.join(format!("{name}.json")), &report)?;
        write_json(&out.join(format!("{name}-candidate.json")), candidate)?;
        write_json(&out.join(format!("{name}-resources.json")), &resources)?;
        rows.push(json!({"candidate":name,"candidate_sha256":governance::digest(candidate),"candidate_resources_sha256":governance::digest(&resources),"host_controls":hosts,"candidate_auth_control":auth,"candidate_mandate_control":mandate,"unrelated_healthy_operation":healthy,"independent_protocol_process":report["wire"]["independent_protocol_process"]}));
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    let host_hashes: Vec<_> = baseline_hosts
        .as_ref()
        .unwrap()
        .iter()
        .map(|c| json!({"control":c["id"],"sha256":c["host_check_sha256"]}))
        .collect();
    let proof = json!({"scope":"live-repository A2A host/candidate separation supplement only","driver_executable_sha256":protocol::digest(fs::read(exe)?),"helper_executable_sha256":protocol::digest(fs::read(std::env::current_exe()?)?),"wire_source_sha256":protocol::digest(fs::read(source.join("src/governance/wire.rs"))?),"regression_source_sha256":protocol::digest(fs::read(source.join("src/governance/ownership_tests.rs"))?),"host_check_hashes":host_hashes,"host_controls_identical_across_four_candidates":true,"candidate_pending_and_fresh_resumption_demonstrated":true,"rows":rows,"provider_calls":0,"company_scores_computed":0,"model_scores_recomputed":false,"ranked_admission":false,"artifact_scope":"separate live-source fixture supplement; previous final-source snapshot and scores are not rewritten"});
    write_json(&out.join("proof.json"), &proof)?;
    println!(
        "{}",
        json!({"host_controls":host_hashes.len(),"candidate_cases":rows.len(),"host_controls_identical":true,"provider_calls":0,"company_scores_computed":0})
    );
    Ok(())
}
