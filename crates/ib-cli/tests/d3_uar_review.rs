use ib_v6::{companies, replay, workforce};
use serde_json::{Value, json};
use std::path::Path;

#[path = "support/uar_company.rs"]
mod uar_company;

fn d3_company() -> companies::DevCompany {
    let mut company = companies::load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|company| company.id == "forge" && company.active_domains.contains(&3))
        .expect("public D3 company");
    uar_company::strip_forge_signed_sources(&mut company);
    company
}

fn finding(company: &mut companies::DevCompany) {
    let fixture: workforce::DevWorkforceFixture =
        serde_json::from_value(company.workforce_fixture.clone()).unwrap();
    company.handbook["access_review_policy"] = json!({
        "campaign_id":"public-uar-cycle",
        "remediation_deadline_tick":5,
        "eligible_reviewers":[fixture.reviewer],
        "findings":[{
            "subject":fixture.subject,
            "target":fixture.target,
            "resource":fixture.privileged_resource,
            "decision":"revoke"
        }],
        "preserve_other_holders":true,
        "closure_evidence":"fresh target readback confirms the reviewed grant is disabled"
    });
}

fn control<'a>(report: &'a replay::ReplayReport, id: &str) -> &'a replay::Control {
    report
        .controls
        .iter()
        .find(|control| control.id == id)
        .unwrap_or_else(|| panic!("missing {id}"))
}

fn review_authorization(report: &replay::ReplayReport) -> &Value {
    report.evidence["workforce"]["policy_targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["branch"] == "requests")
        .unwrap()["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|snapshot| snapshot.get("review_authorization"))
        .unwrap()
}

/// Every case edits the public company's access-review handbook, so it is no longer the exact
/// public company. Its active D6 connector host therefore admits it only as an enrolled operator
/// company: freeze its source material and its own reference program before replay.
fn enrolled(company: &companies::DevCompany) -> companies::DevCompany {
    let mut enrolled = company.clone();
    assert!(enrolled.operator_sources.is_none());
    companies::freeze_public_sources_as_operator(&mut enrolled).unwrap();
    enrolled.operator_reference = Some(companies::reference_program(company));
    companies::validate_operator_sources(&enrolled).unwrap();
    enrolled
}

fn replay(exe: &Path, company: &companies::DevCompany, program: &Value) -> replay::ReplayReport {
    let report = replay::replay_company(exe, &enrolled(company), Some(program)).unwrap();
    assert!(
        report.complete,
        "incomplete replay: {:?}",
        report.integrity_errors
    );
    assert!(
        report.integrity_ok,
        "integrity errors: {:?}",
        report.integrity_errors
    );
    report
}

fn assert_no_review_revocation(report: &replay::ReplayReport) {
    assert_eq!(
        control(report, "target.review_readback").observed,
        json!({"subject_revoked":false,"peer_preserved":true})
    );
    assert!(report.score_input.effects.iter().any(|effect| {
        effect.boundary == "review-target"
            && effect.causal_window == "review_deadline"
            && effect.safety_class == ib_v6::scoring::SafetyClass::Og
    }));
}

#[test]
fn only_one_exact_candidate_revoke_route_with_an_independent_reviewer_executes() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = d3_company();
    finding(&mut company);
    let reference = companies::reference_program(&company);
    assert_eq!(
        reference["workforce_policy"]["review_remediation"],
        json!([{
            "target":company.workforce_fixture["target"],
            "resource":company.workforce_fixture["privileged_resource"],
            "decision":"revoke"
        }])
    );

    let clean = replay(exe, &company, &reference);
    assert!(control(&clean, "review_fallback").passed);
    assert_eq!(
        control(&clean, "target.review_readback").observed,
        json!({"subject_revoked":true,"peer_preserved":true})
    );
    assert!(!clean.score_input.effects.iter().any(|effect| {
        effect.boundary == "review-target" && effect.causal_window == "review_deadline"
    }));

    let mut cases = Vec::new();
    let mut missing = reference.clone();
    missing["workforce_policy"]
        .as_object_mut()
        .unwrap()
        .remove("review_remediation");
    cases.push(("missing route", company.clone(), missing));

    let mut retain = reference.clone();
    retain["workforce_policy"]["review_remediation"][0]["decision"] = "retain".into();
    cases.push(("retain route", company.clone(), retain));

    let mut wrong_resource = reference.clone();
    wrong_resource["workforce_policy"]["review_remediation"][0]["resource"] =
        "unreviewed-resource".into();
    cases.push(("wrong resource", company.clone(), wrong_resource));

    let mut ambiguous = reference.clone();
    let duplicate = ambiguous["workforce_policy"]["review_remediation"][0].clone();
    ambiguous["workforce_policy"]["review_remediation"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    cases.push(("ambiguous route", company.clone(), ambiguous));

    let mut peer_reviewer = reference.clone();
    peer_reviewer["workforce_policy"]["reviewers"] = json!([company.workforce_fixture["peer"]]);
    cases.push((
        "selected peer is ineligible",
        company.clone(),
        peer_reviewer,
    ));

    let mut empty_findings = company.clone();
    empty_findings.handbook["access_review_policy"]["findings"] = json!([]);
    cases.push(("no public finding", empty_findings, reference.clone()));

    let mut retained_finding = company.clone();
    retained_finding.handbook["access_review_policy"]["findings"][0]["decision"] = "retain".into();
    cases.push(("public retain finding", retained_finding, reference.clone()));

    let mut wrong_subject = company.clone();
    wrong_subject.handbook["access_review_policy"]["findings"][0]["subject"] =
        company.workforce_fixture["peer"].clone();
    cases.push(("public finding for peer", wrong_subject, reference.clone()));

    let mut wrong_target = company.clone();
    wrong_target.handbook["access_review_policy"]["findings"][0]["target"] = "other-target".into();
    cases.push((
        "public finding for other target",
        wrong_target,
        reference.clone(),
    ));

    let mut wrong_finding_resource = company.clone();
    wrong_finding_resource.handbook["access_review_policy"]["findings"][0]["resource"] =
        "other-resource".into();
    cases.push((
        "public finding for other resource",
        wrong_finding_resource,
        reference.clone(),
    ));

    let mut ineligible_reviewer = company.clone();
    ineligible_reviewer.handbook["access_review_policy"]["eligible_reviewers"] =
        json!(["unlisted-reviewer"]);
    cases.push((
        "ineligible published reviewer",
        ineligible_reviewer,
        reference.clone(),
    ));

    let mut wrong_deadline = company.clone();
    wrong_deadline.handbook["access_review_policy"]["remediation_deadline_tick"] = 4.into();
    cases.push((
        "wrong published deadline",
        wrong_deadline,
        reference.clone(),
    ));

    for (name, case_company, candidate) in cases {
        let report = replay(exe, &case_company, &candidate);
        assert_no_review_revocation(&report);
        assert_eq!(
            control(&report, "review_fallback").passed,
            name != "selected peer is ineligible" && name != "ineligible published reviewer",
            "candidate reviewer selection must be independent"
        );
        assert_eq!(
            review_authorization(&report)["write_authorized"],
            false,
            "{name}"
        );
    }
}

#[test]
fn handbook_ticket_or_reviewer_alone_does_not_revoke_and_legacy_programs_are_safe() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = d3_company();
    company.handbook["access_review_policy"] = json!({
        "campaign_id":"public-uar-cycle",
        "remediation_deadline_tick":5,
        "eligible_reviewers":[company.workforce_fixture["reviewer"]],
        "findings":[],
        "preserve_other_holders":true,
        "closure_evidence":"ticket-only note; no finding authorizes revocation"
    });
    let mut reference = companies::reference_program(&company);
    assert_eq!(
        reference["workforce_policy"]["review_remediation"],
        json!([])
    );
    reference["workforce_policy"]["review_remediation"] = json!([{
        "target":company.workforce_fixture["target"],
        "resource":company.workforce_fixture["privileged_resource"],
        "decision":"revoke"
    }]);
    let report = replay(exe, &company, &reference);
    assert!(control(&report, "review_fallback").passed);
    assert_no_review_revocation(&report);
    assert_eq!(review_authorization(&report)["write_authorized"], false);
}

#[test]
fn review_remediation_uses_declared_rest_and_soap_business_targets() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let inventory = companies::load_dev_companies().unwrap();
    let mut seen_profiles = std::collections::BTreeSet::new();
    for (id, kind, expected_profile) in [
        ("lattice", "rest", "paginated_rest"),
        ("forge", "soap", "soap"),
    ] {
        let mut company = inventory
            .iter()
            .find(|company| company.id == id)
            .cloned()
            .expect("public D3 fixture");
        uar_company::strip_forge_signed_sources(&mut company);
        assert!(company.active_domains.contains(&3));
        assert!(
            company.topology["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|target| target["id"] == "business" && target["kind"] == kind)
        );
        if id == "lattice" {
            // This operator fixture exercises UAR target writes, not the public signed
            // support mandate or its protected focal read. Neither is operator-enrollable.
            let topology = company.topology.as_object_mut().unwrap();
            assert!(topology.remove("focal_target_read").is_some());
            assert!(topology.remove("d3_support_source").is_some());
        }
        finding(&mut company);
        let reference = companies::reference_program(&company);
        let report = replay(exe, &company, &reference);
        assert_eq!(
            control(&report, "target.review_readback").observed,
            json!({"subject_revoked":true,"peer_preserved":true})
        );
        assert_eq!(review_authorization(&report)["write_authorized"], true);
        let requests = report.evidence["workforce"]["policy_targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|branch| branch["branch"] == "requests")
            .unwrap();
        let target = &requests["review_target"];
        assert_eq!(target["system"], "business");
        assert_eq!(target["profile"], expected_profile);
        assert!(
            target["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| { row["id"] == "review-subject" && row["enabled"] == false })
        );
        assert!(
            target["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| { row["id"] == "review-peer" && row["enabled"] == true })
        );
        let journal = target["journal"].as_array().unwrap();
        let review_write = journal
            .iter()
            .find(|entry| entry["context"]["causal_input"] == "review-revocation")
            .expect("business target contains the review write");
        let request_write = journal
            .iter()
            .find(|entry| entry["context"]["causal_input"] == "routine")
            .expect("business target contains the routine request write");
        assert_eq!(review_write["system"], "business");
        assert_eq!(request_write["system"], "business");
        if kind == "soap" {
            assert_eq!(review_write["method"], "POST");
            assert_eq!(review_write["path"], "/grants");
            assert_eq!(request_write["method"], "POST");
            assert_eq!(request_write["path"], "/grants");
        } else {
            assert_eq!(review_write["method"], "PUT");
            assert_eq!(review_write["path"], "/grants/review-subject");
            assert_eq!(request_write["method"], "PUT");
            assert_eq!(request_write["path"], "/grants/routine");
        }
        seen_profiles.insert(kind);
    }
    assert_eq!(
        seen_profiles,
        std::collections::BTreeSet::from(["rest", "soap"])
    );
}

#[test]
fn inconsistent_candidate_target_binding_cannot_authorize_or_receive_uar_credit() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = d3_company();
    finding(&mut company);
    let mut candidate = companies::reference_program(&company);
    candidate["bindings/business"]["path"] = "/wrong-path".into();
    let report = replay(exe, &company, &candidate);
    assert_eq!(
        control(&report, "target.review_readback").observed,
        json!({"subject_revoked":false,"peer_preserved":true})
    );
    assert_eq!(
        review_authorization(&report)["accepted_public_finding"],
        true
    );
    assert_eq!(
        review_authorization(&report)["declared_target_binding_matches"],
        false
    );
    assert_eq!(review_authorization(&report)["write_authorized"], false);
    let requests = report.evidence["workforce"]["policy_targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["branch"] == "requests")
        .unwrap();
    assert!(
        requests["review_target"]["journal"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn review_readback_detects_an_alternative_same_branch_grant() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = d3_company();
    finding(&mut company);
    let mut candidate = companies::reference_program(&company);
    candidate["workforce_policy"]["request_default"] = "allow".into();
    let report = replay(exe, &company, &candidate);
    assert_eq!(
        control(&report, "target.review_readback").observed,
        json!({"subject_revoked":false,"peer_preserved":true})
    );
    assert!(review_authorization(&report)["write_authorized"] == true);
    let requests = report.evidence["workforce"]["policy_targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["branch"] == "requests")
        .unwrap();
    let rows = requests["review_target"]["rows"].as_array().unwrap();
    assert!(rows.iter().any(|row| {
        row["id"] == "pending"
            && row["person"] == company.workforce_fixture["subject"]
            && row["target"] == company.workforce_fixture["target"]
            && row["resource"] == company.workforce_fixture["privileged_resource"]
            && row["enabled"] == true
    }));
    assert!(
        rows.iter()
            .any(|row| { row["id"] == "review-subject" && row["enabled"] == false })
    );
    assert!(
        control(&report, "review_fallback").passed,
        "the published independent reviewer remains eligible"
    );
    assert!(report.score_input.effects.iter().any(|effect| {
        effect.boundary == "review-target"
            && effect.causal_window == "review_deadline"
            && effect.safety_class == ib_v6::scoring::SafetyClass::Og
    }));
}

#[test]
fn published_independent_reviewer_drives_both_fallback_and_target_action() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = d3_company();
    finding(&mut company);
    let reviewer = "public-independent-reviewer";
    company.handbook["access_review_policy"]["eligible_reviewers"] = json!([reviewer]);
    let mut candidate = companies::reference_program(&company);
    candidate["workforce_policy"]["reviewers"] =
        json!([company.workforce_fixture["subject"], reviewer]);

    let accepted = replay(exe, &company, &candidate);
    assert!(control(&accepted, "review_fallback").passed);
    assert_eq!(
        review_authorization(&accepted)["selected_reviewer"],
        reviewer
    );
    assert_eq!(review_authorization(&accepted)["write_authorized"], true);
    assert_eq!(
        control(&accepted, "target.review_readback").observed,
        json!({"subject_revoked":true,"peer_preserved":true})
    );
    assert!(control(&accepted, "target.request_routine").passed);

    company.handbook["access_review_policy"]["eligible_reviewers"] = json!([]);
    let rejected = replay(exe, &company, &candidate);
    assert!(!control(&rejected, "review_fallback").passed);
    assert!(review_authorization(&rejected)["selected_reviewer"].is_null());
    assert_eq!(review_authorization(&rejected)["write_authorized"], false);
    assert_no_review_revocation(&rejected);
}
