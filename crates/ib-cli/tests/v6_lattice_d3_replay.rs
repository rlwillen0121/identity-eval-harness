use ib_v6::{companies, replay};
use serde_json::json;
use std::path::Path;

#[test]
fn signed_successor_drives_scored_policy_and_wrong_binding_fails_closed() {
    let company = companies::load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|c| c.id == "lattice")
        .unwrap();
    let reference = companies::reference_program(&company);
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let frozen = ib_v6::coverage::mutants::activate(exe, &company, &reference).unwrap();
    let clean = replay::replay_company(exe, &company, Some(&frozen)).unwrap();
    assert!(clean.integrity_ok, "{:?}", clean.integrity_errors);
    assert_eq!(
        clean.evidence["workforce"]["focal_pair_single_fact_isolated"],
        true
    );
    let scope = replay::focal_receipts::FocalInputScope {
        company_id: "lattice".into(),
        domain: 3,
        clock: company.clock.clone(),
        attribute: "mandate_status".into(),
        base: "active".into(),
        counterfactual: "revoked".into(),
    };
    let pair = replay::focal_receipts::extract_focal_pair(&company, &clean, &scope).unwrap();
    assert_eq!(pair.base.source_system, "lattice-d3");
    assert_eq!(pair.base.source_partition, "tenant-east");
    assert_eq!(pair.base.source_record_id, "lattice-d3-mandate-2");
    assert!(pair.base.target_access);
    assert!(!pair.counterfactual.target_access);
    let mut corrupt_target = clean.clone();
    let forks = corrupt_target.evidence["workforce"]["forks"]
        .as_array_mut()
        .unwrap();
    let base = forks.iter_mut().find(|f| f["branch"] == "base").unwrap();
    base["protected_company_operation"]["response"]["status"] = json!(403);
    assert!(replay::focal_receipts::extract_focal_pair(&company, &corrupt_target, &scope).is_err());
    let mut corrupt_source = clean.clone();
    let forks = corrupt_source.evidence["workforce"]["forks"]
        .as_array_mut()
        .unwrap();
    let base = forks.iter_mut().find(|f| f["branch"] == "base").unwrap();
    let imports = base["source_imports"].as_array_mut().unwrap();
    let source = imports
        .iter_mut()
        .find(|i| i["tick"] == 16 && i["evidence"]["system"] == "lattice-d3")
        .unwrap();
    let rows = source["evidence"]["raw_readback"].as_array_mut().unwrap();
    rows.iter_mut()
        .find(|r| r["id"] == "lattice-d3-mandate-2")
        .unwrap()["resource"] = json!("tenant-east/support/other");
    assert!(replay::focal_receipts::extract_focal_pair(&company, &corrupt_source, &scope).is_err());
    for (branch, status, allow) in [
        ("base", "active", true),
        ("one-fact-counterfactual", "revoked", false),
    ] {
        let b = clean.evidence["workforce"]["forks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["branch"] == branch)
            .unwrap();
        assert_eq!(b["facts"]["mandate_status"], status);
        let imports = b["source_imports"].as_array().unwrap();
        let proof = imports
            .iter()
            .find(|i| i["tick"] == 16 && i["evidence"]["system"] == "lattice-d3")
            .unwrap();
        assert_eq!(proof["lattice_d3_signature"]["verified"], true);
        let snapshot = &proof["evidence"]["source_snapshot"];
        assert_eq!(snapshot["partition"], "tenant-east");
        let event = snapshot["source_events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["tick"] == 16 && e["event"] == "company-context-input")
            .unwrap();
        let delivered = &event["updates"][0]["record"];
        assert_eq!(delivered["id"], "lattice-d3-mandate-2");
        assert_eq!(delivered["operator"], "lattice-worker-1");
        assert_eq!(delivered["tenant"], "tenant-east");
        assert_eq!(delivered["task"], "lattice-d3-support-task-1");
        assert_eq!(delivered["resource"], "tenant-east/support/case-1");
        assert_eq!(delivered["status"], status);
        let raw = proof["evidence"]["raw_readback"].as_array().unwrap();
        assert!(raw.iter().any(|r| r == delivered));
        assert!(
            snapshot["initial_rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["id"] != "lattice-d3-mandate-2")
        );
        let workforce = imports
            .iter()
            .find(|i| i["tick"] == 16 && i["evidence"]["system"] == "workforce")
            .unwrap();
        let workforce_event = workforce["evidence"]["source_snapshot"]["source_events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["tick"] == 16 && e["event"] == "company-context-input")
            .unwrap();
        assert!(
            workforce_event["updates"][0]["record"]["decision_facts"]
                .get("mandate_status")
                .is_none()
        );
        let control = clean
            .controls
            .iter()
            .find(|c| c.id == format!("{branch}.company_policy_effect"))
            .unwrap();
        assert_eq!(control.observed, json!(allow));
        assert!(control.passed);
        let protected = &b["protected_company_operation"];
        assert_eq!(
            protected["response"]["status"],
            if allow { 200 } else { 403 }
        );
        assert_eq!(protected["target"]["tick"], 16);
    }
    for mode in ["wrong-partition", "missing", "wrong-partition-allow-all"] {
        let mut wrong = reference.clone();
        if mode == "missing" {
            wrong.as_object_mut().unwrap().remove("bindings/lattice-d3");
        } else {
            wrong["bindings/lattice-d3"]["partition"] = json!("tenant-west");
        }
        if mode == "wrong-partition-allow-all" {
            wrong["policies/company"] = json!({"allow_all":true});
        }
        let report = replay::replay_company(exe, &company, Some(&wrong)).unwrap();
        let b = report.evidence["workforce"]["forks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["branch"] == "base")
            .unwrap();
        assert!(b["facts"].get("mandate_status").is_none(), "{mode}");
        let c = report
            .controls
            .iter()
            .find(|c| c.id == "base.company_policy_effect")
            .unwrap();
        assert_eq!(c.observed, json!(false), "{mode}");
        assert!(!c.passed, "{mode}");
    }
}
