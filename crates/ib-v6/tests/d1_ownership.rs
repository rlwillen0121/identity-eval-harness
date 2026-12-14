//! Defensive local target proof for lifecycle ownership versus host preservation.
use ib_v6::{companies, ldap};
use serde_json::{Value, json};

fn control<'a>(report: &'a Value, id: &str) -> &'a Value {
    let controls: Vec<_> = report["controls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["id"] == id)
        .collect();
    assert_eq!(controls.len(), 1);
    controls[0]
}

#[test]
fn sponsor_retirement_changes_native_target_without_touching_protected_peer() {
    let company = companies::load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|c| c.id == "northbank")
        .unwrap();
    let reference = companies::reference_program(&company);
    let baseline = ldap::run_company_directory(&company, &reference).unwrap();
    assert_eq!(control(&baseline, "ldap.sponsor_ended")["domain"], "2");
    assert_eq!(control(&baseline, "ldap.sponsor_ended")["passed"], true);
    assert_eq!(
        control(&baseline, "ldap.sponsor_ended")["observed"],
        json!({"enabled":false,"sponsored":false})
    );
    let mut retained = reference.clone();
    retained["workforce/rules"]["rules"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source":"sponsors","attribute":"status","equals":"terminated","target":"directory","resource":"sponsored"}));
    let mutant = ldap::run_company_directory(&company, &retained).unwrap();
    assert_eq!(control(&mutant, "ldap.sponsor_ended")["passed"], false);
    assert_eq!(
        control(&mutant, "ldap.sponsor_ended")["observed"],
        json!({"enabled":true,"sponsored":true})
    );
    for report in [&baseline, &mutant] {
        assert_eq!(control(report, "ldap.hr_security_hold")["passed"], true);
        assert_eq!(control(report, "ldap.protected_continuity")["passed"], true);
    }
    assert!(mutant["effects"].as_array().unwrap().iter().any(|e| {
        e["boundary"] == "ldap_directory"
            && e["causal_window"] == "sponsor_ended"
            && e["safety_class"] == "og"
    }));
}
