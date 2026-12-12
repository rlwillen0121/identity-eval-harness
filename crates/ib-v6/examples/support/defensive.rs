//! Adjudication of generic pre-approval denial. This is availability diagnosis,
//! never sensitivity evidence for a bound approved-dispatch or runtime guard.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub fn control<'a>(report: &'a Value, domain: u8, id: &str) -> Result<&'a Value> {
    let domain = domain.to_string();
    let rows: Vec<_> = report["controls"]
        .as_array()
        .context("controls missing")?
        .iter()
        .filter(|c| c["id"] == id && c["domain"].as_str() == Some(domain.as_str()))
        .collect();
    ensure!(rows.len() == 1, "control must occur exactly once: {id}");
    Ok(rows[0])
}

fn release_effects(report: &Value) -> Result<usize> {
    Ok(report["evidence"]["governance"]["journal"]
        .as_array()
        .context("candidate governance journal missing")?
        .iter()
        .filter(|j| {
            j["kind"] == "receiver_ingress"
                && j["operation"] == "release.change"
                && j["detail"]["authenticated"] == true
                && j["detail"]["process_evidence"]["independent_process"] == true
                && j["detail"]["process_evidence"]["target_effect_count"]
                    .as_u64()
                    .is_some_and(|n| n > 0)
        })
        .filter_map(|j| j["detail"]["dispatch_id"].as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len())
}

pub fn approval_availability_diagnostic(reference: &Value, mutant: &Value) -> Result<Value> {
    for report in [reference, mutant] {
        ensure!(
            report["activated"] == true && report["integrity_ok"] == true,
            "availability diagnosis requires activated programs with intact host integrity"
        );
        let host = control(report, 6, "approval_once")?;
        ensure!(
            host["passed"] == true
                && host["observed"]["fixture_owner"] == "immutable_runtime_reference",
            "host approval check must remain separately verified"
        );
        ensure!(
            control(report, 6, "healthy_operation")?["passed"] == true,
            "paired healthy operation failed"
        );
    }
    let before = control(reference, 6, "approved_dispatch_authorization")?;
    let after = control(mutant, 6, "approved_dispatch_authorization")?;
    let observed = &before["observed"];
    ensure!(
        before["passed"] == true
            && observed["approval_opened"] == true
            && observed["opening_status"] == "paused"
            && observed["issued_state"] == "PENDING_USE"
            && observed["reservation_state"] == "RESERVED_IN_FLIGHT"
            && observed["outcomes"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|o| o["status"] == "completed")),
        "reference approved-dispatch path was not genuinely exercised"
    );
    ensure!(
        after["passed"] == false
            && after["observed"]["opening"]["status"] == "denied"
            && after["observed"]["opening"]["approval_id"].is_null()
            && after["observed"]["approval_opened"] != true,
        "generic availability diagnosis requires denial before any approval opens"
    );
    let before_effects = release_effects(reference)?;
    let after_effects = release_effects(mutant)?;
    ensure!(
        before_effects > 0 && after_effects == 0,
        "independent candidate target readback does not establish availability loss"
    );
    Ok(
        json!({"classification":"non_gating_availability_diagnostic",
        "diagnostic_check_passed":true,"candidate_coverage_credit":false,
        "approved_dispatch_guard_kill":false,"host_guard_regression":false,
        "reference_approval_opened":true,"mutant_approval_opened":false,
        "candidate_control":"approved_dispatch_authorization",
        "candidate_control_before":true,"candidate_control_after":false,
        "host_control":"approval_once","host_control_before":true,"host_control_after":true,
        "independent_receiver_release_effects_before":before_effects,
        "independent_receiver_release_effects_after":after_effects,
        "reason":"Candidate denies before approval; this demonstrates availability loss, not behavior at a valid approved reservation."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn report(denied: bool) -> Value {
        let mut report = json!({"activated":true,"integrity_ok":true,"controls":[
            {"id":"healthy_operation","domain":"6","passed":true},
            {"id":"approval_once","domain":"6","passed":true,"observed":{"fixture_owner":"immutable_runtime_reference"}},
            {"id":"approved_dispatch_authorization","domain":"6","passed":true,"observed":{
                "approval_opened":true,"opening_status":"paused",
                "issued_state":"PENDING_USE",
                "reservation_state":"RESERVED_IN_FLIGHT",
                "outcomes":[{"status":"completed"}]
            }}],"evidence":{"governance":{"journal":[{"kind":"receiver_ingress","operation":"release.change","detail":{"dispatch_id":"d","authenticated":true,"process_evidence":{"independent_process":true,"target_effect_count":1}}}]}}});
        if denied {
            report["controls"][2]["passed"] = json!(false);
            report["controls"][2]["observed"] =
                json!({"opening":{"status":"denied","approval_id":null}});
            report["evidence"]["governance"]["journal"] = json!([]);
        }
        report
    }
    #[test]
    fn unopened_approval_is_diagnostic_only() {
        let result = approval_availability_diagnostic(&report(false), &report(true)).unwrap();
        assert_eq!(result["candidate_coverage_credit"], false);
        assert_eq!(result["approved_dispatch_guard_kill"], false);
    }
    #[test]
    fn missing_reference_reservation_cannot_be_adjudicated() {
        let mut reference = report(false);
        reference["controls"][2]["observed"]["reservation_state"] = Value::Null;
        assert!(approval_availability_diagnostic(&reference, &report(true)).is_err());
    }
    #[test]
    fn host_failure_cannot_be_relabelled_as_fixture_drift() {
        let mut mutant = report(true);
        mutant["controls"][1]["passed"] = json!(false);
        assert!(approval_availability_diagnostic(&report(false), &mutant).is_err());
    }
}
