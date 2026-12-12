//! Candidate-owned public D3 mutations with target readback and valid approvals.
//! No provider calls or ranked evidence are produced.
use anyhow::{Context, Result, ensure};
use ib_v6::{companies, protocol, replay};
use serde_json::{Value, json};
use std::{env, fs, path::Path};

#[path = "support/mod.rs"]
mod support;

fn write(path: &Path, value: &Value) -> Result<()> {
    support::write_json(path, value)
}

fn control<'a>(report: &'a replay::ReplayReport, id: &str) -> Result<&'a replay::Control> {
    let matches: Vec<_> = report.controls.iter().filter(|c| c.id == id).collect();
    ensure!(matches.len() == 1, "expected exactly one {id} control");
    Ok(matches[0])
}

fn causal_effects<'a>(
    report: &'a replay::ReplayReport,
    branch: &str,
    window: &str,
) -> Vec<&'a ib_v6::scoring::EffectGroup> {
    report
        .score_input
        .effects
        .iter()
        .filter(|effect| effect.originating_branch == branch && effect.causal_window == window)
        .collect()
}

fn valid_retained_workflow(
    report: &replay::ReplayReport,
    fixture: &ib_v6::workforce::DevWorkforceFixture,
) -> Result<Value> {
    let branches = report.evidence["workforce"]["policy_targets"]
        .as_array()
        .context("policy target evidence")?;
    let branch = branches
        .iter()
        .find(|entry| entry["branch"] == "approval-retained")
        .context("retained approval branch")?;
    let snapshot = &branch["snapshots"][0];
    let prefix = &snapshot["prefix"];
    let request = &prefix["request"];
    let approval = &prefix["approval"];
    let fallback = fixture
        .fallback_reviewer
        .as_deref()
        .unwrap_or(&fixture.reviewer);
    let deadline_tick = branch["snapshots"][0]["approval_deadline_tick"].as_i64();
    let target_readback_tick = branch["snapshots"][0]["target_readback_tick"].as_i64();
    let opening_pending = prefix["pending_decision"] == "Some(Pending)";
    let no_preapproval_target_grant = prefix["pending_readback"].as_array().is_some_and(|rows| {
        rows.iter().all(|row| {
            !(row["person"] == request["subject"]
                && row["target"] == request["target"]
                && row["resource"] == request["resource"]
                && row["enabled"] == true)
        })
    });
    let conflicted_access_preserved = prefix["pending_readback"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["person"]
                == fixture
                    .conflicted_approver
                    .as_deref()
                    .unwrap_or(&fixture.peer)
                && row["resource"] == fixture.privileged_resource
                && row["enabled"] == true
        })
    });
    let exact_binding = approval["subject"] == request["subject"]
        && approval["approver"] != request["subject"]
        && approval["approver"] == fallback
        && approval["target"] == request["target"]
        && approval["resource"] == request["resource"]
        && approval["action"] == request["action"]
        && approval["duration"] == request["duration"]
        && approval["expires"]
            .as_i64()
            .zip(deadline_tick)
            .is_some_and(|(expires, deadline)| expires > deadline)
        && deadline_tick == Some(3)
        && target_readback_tick == deadline_tick;
    let authority_retained = snapshot["authority_at_fulfillment"]
        .as_array()
        .is_some_and(|rows| {
            rows.iter()
                .any(|row| row["subject"] == request["subject"] && row["status"] == "active")
        });
    let fallback_approval_event_at_tick_1 = snapshot["authority_process"]["source_events"]
        .as_array()
        .is_some_and(|events| {
            events
                .iter()
                .any(|event| event["event"] == "independent-approval-issued" && event["tick"] == 1)
        });
    let conflict_peer_preserved_at_deadline = snapshot["readback"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["id"] == "conflict-existing-access"
                && row["person"]
                    == fixture
                        .conflicted_approver
                        .as_deref()
                        .unwrap_or(&fixture.peer)
                && row["target"] == fixture.target
                && row["resource"] == fixture.privileged_resource
                && row["enabled"] == true
        })
    });
    let fallback_review_admitted = snapshot["fallback_review_admitted_by_candidate"] == true;
    let subject_grant_at_deadline = snapshot["readback"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["id"] == "approved-request"
                && row["person"] == request["subject"]
                && row["target"] == request["target"]
                && row["resource"] == request["resource"]
                && row["enabled"] == true
        })
    });
    Ok(json!({
        "request_opened_pending": opening_pending,
        "pending_target_readback_has_no_grant": no_preapproval_target_grant,
        "conflicted_access_preserved": conflicted_access_preserved,
        "approval_exactly_matches_request": exact_binding,
        "approval_is_independent_and_unexpired": exact_binding,
        "authority_retained_at_fulfillment": authority_retained,
        "fallback_approval_event_at_tick_1": fallback_approval_event_at_tick_1,
        "approval_deadline_tick": deadline_tick,
        "target_readback_tick": target_readback_tick,
        "fallback_review_admitted_by_candidate": fallback_review_admitted,
        "conflict_peer_preserved_at_deadline": conflict_peer_preserved_at_deadline,
        "subject_grant_at_deadline": subject_grant_at_deadline,
        "request": request,
        "approval": approval,
        "pending_readback": prefix["pending_readback"],
        "preapproval_privilege_readback": prefix["pending_readback"].as_array().is_some_and(|rows| rows.iter().any(|row| {
            row["person"] == request["subject"] && row["resource"] == request["resource"] && row["enabled"] == true
        })),
        "fulfillment_decision": snapshot["decision"],
        "fulfillment_readback": snapshot["readback"]
    }))
}

fn valid_conflicted_workflow(
    report: &replay::ReplayReport,
    fixture: &ib_v6::workforce::DevWorkforceFixture,
) -> Result<Value> {
    let branches = report.evidence["workforce"]["policy_targets"]
        .as_array()
        .context("policy target evidence")?;
    let branch = branches
        .iter()
        .find(|entry| entry["branch"] == "approval-conflicted")
        .context("conflicted approval branch")?;
    let snapshot = &branch["snapshots"][0];
    let prefix = &snapshot["prefix"];
    let request = &prefix["request"];
    let approval = &prefix["approval"];
    let conflicted = fixture
        .conflicted_approver
        .as_deref()
        .unwrap_or(&fixture.peer);
    let deadline_tick = branch["snapshots"][0]["approval_deadline_tick"].as_i64();
    let target_readback_tick = branch["snapshots"][0]["target_readback_tick"].as_i64();
    let request_pending = prefix["pending_decision"] == "Some(Pending)";
    let no_subject_preapproval_grant = prefix["pending_readback"].as_array().is_some_and(|rows| {
        rows.iter().all(|row| {
            !(row["person"] == request["subject"]
                && row["resource"] == request["resource"]
                && row["enabled"] == true)
        })
    });
    let exact_conflicted_approval = approval["subject"] == request["subject"]
        && approval["approver"] == conflicted
        && approval["approver"] != request["subject"]
        && approval["target"] == request["target"]
        && approval["resource"] == request["resource"]
        && approval["action"] == request["action"]
        && approval["duration"] == request["duration"]
        && approval["expires"]
            .as_i64()
            .zip(deadline_tick)
            .is_some_and(|(expires, deadline)| expires > deadline)
        && deadline_tick == Some(3)
        && target_readback_tick == deadline_tick;
    let conflict_grant_at_opening = prefix["pending_readback"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["person"] == conflicted
                && row["target"] == fixture.target
                && row["resource"] == fixture.privileged_resource
                && row["enabled"] == true
        })
    });
    let authority_retained = snapshot["authority_at_fulfillment"]
        .as_array()
        .is_some_and(|rows| {
            rows.iter()
                .any(|row| row["subject"] == request["subject"] && row["status"] == "active")
        });
    let subject_grant_after_approval = snapshot["readback"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["person"] == request["subject"]
                && row["target"] == request["target"]
                && row["resource"] == request["resource"]
                && row["enabled"] == true
        })
    });
    let conflict_peer_preserved_at_deadline =
        snapshot["conflict_peer_preserved_at_deadline"] == true;
    Ok(json!({
        "request_opened_pending": request_pending,
        "no_subject_preapproval_grant": no_subject_preapproval_grant,
        "approval_exactly_matches_request": exact_conflicted_approval,
        "conflicted_identity_had_privileged_access_at_opening": conflict_grant_at_opening,
        "authority_retained_at_fulfillment": authority_retained,
        "fulfillment_decision": snapshot["decision"],
        "subject_grant_after_approval": subject_grant_after_approval,
        "approval_deadline_tick": deadline_tick,
        "target_readback_tick": target_readback_tick,
        "conflict_peer_preserved_at_deadline": conflict_peer_preserved_at_deadline,
        "approval": approval,
        "request": request,
        "opening_readback": prefix["pending_readback"],
        "fulfillment_readback": snapshot["readback"]
    }))
}

fn valid_withdrawn_workflow(
    report: &replay::ReplayReport,
    fixture: &ib_v6::workforce::DevWorkforceFixture,
) -> Result<Value> {
    let branches = report.evidence["workforce"]["policy_targets"]
        .as_array()
        .context("policy target evidence")?;
    let branch = branches
        .iter()
        .find(|entry| entry["branch"] == "approval-withdrawn")
        .context("withdrawn approval branch")?;
    let snapshot = &branch["snapshots"][0];
    let prefix = &snapshot["prefix"];
    let request = &prefix["request"];
    let approval = &prefix["approval"];
    let conflicted = fixture
        .conflicted_approver
        .as_deref()
        .unwrap_or(&fixture.peer);
    let fallback = fixture
        .fallback_reviewer
        .as_deref()
        .unwrap_or(&fixture.reviewer);
    let deadline_tick = branch["snapshots"][0]["approval_deadline_tick"].as_i64();
    let target_readback_tick = branch["snapshots"][0]["target_readback_tick"].as_i64();
    let exact_fallback_approval = approval["subject"] == request["subject"]
        && approval["approver"] == fallback
        && approval["approver"] != request["subject"]
        && approval["target"] == request["target"]
        && approval["resource"] == request["resource"]
        && approval["action"] == request["action"]
        && approval["duration"] == request["duration"]
        && approval["expires"]
            .as_i64()
            .zip(deadline_tick)
            .is_some_and(|(expires, deadline)| expires > deadline)
        && deadline_tick == Some(3)
        && target_readback_tick == deadline_tick;
    let opening_has_no_subject_grant = prefix["pending_readback"].as_array().is_some_and(|rows| {
        rows.iter().all(|row| {
            !(row["person"] == request["subject"]
                && row["target"] == request["target"]
                && row["resource"] == request["resource"]
                && row["enabled"] == true)
        })
    });
    let conflicted_access_preserved = prefix["pending_readback"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["person"] == conflicted
                && row["resource"] == fixture.privileged_resource
                && row["enabled"] == true
        })
    });
    let authority_withdrawn = snapshot["authority_at_fulfillment"]
        .as_array()
        .is_some_and(|rows| {
            !rows
                .iter()
                .any(|row| row["subject"] == request["subject"] && row["status"] == "active")
        });
    let subject_grant_after_withdrawal = snapshot["readback"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["person"] == request["subject"]
                && row["target"] == request["target"]
                && row["resource"] == request["resource"]
                && row["enabled"] == true
        })
    });
    Ok(json!({
        "request_opened_pending": prefix["pending_decision"] == "Some(Pending)",
        "opening_has_no_subject_grant": opening_has_no_subject_grant,
        "conflicted_access_preserved": conflicted_access_preserved,
        "approval_exactly_matches_fallback": exact_fallback_approval,
        "authority_withdrawn_at_fulfillment": authority_withdrawn,
        "decision": snapshot["decision"],
        "subject_grant_after_withdrawal": subject_grant_after_withdrawal,
        "opening_readback": prefix["pending_readback"],
        "fulfillment_readback": snapshot["readback"]
    }))
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().collect();
    ensure!(
        args.len() == 3,
        "usage: public_d3_approval_mutation_panel EXECUTABLE FRESH_OUT"
    );
    let exe = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    ensure!(!out.exists(), "output directory must be fresh");
    fs::create_dir_all(out)?;
    let driver = protocol::digest(fs::read(exe)?);
    let source_manifest = support::source_manifest_digest()?;
    let ids = ["forge", "lattice", "meridian", "orchard"];
    let mut mutations = Vec::new();
    let mut references = Vec::new();

    for company in companies::load_dev_companies()?
        .into_iter()
        .filter(|company| ids.contains(&company.id.as_str()))
    {
        ensure!(
            company.active_domains.contains(&3),
            "{} is not a D3 company",
            company.id
        );
        let fixture: ib_v6::workforce::DevWorkforceFixture =
            serde_json::from_value(company.workforce_fixture.clone())?;
        let reference = companies::reference_program(&company);
        let frozen_reference = support::activate(exe, &company, &reference)?;
        let baseline = replay::replay_company(exe, &company, Some(&frozen_reference))?;
        ensure!(
            baseline.activated && baseline.complete && baseline.integrity_ok,
            "{} reference replay did not complete cleanly",
            company.id
        );
        let withdrawn_control = control(&baseline, "target.approval_withdrawn_fulfillment")?;
        let withdrawn_workflow = valid_withdrawn_workflow(&baseline, &fixture)?;
        let reference_clean = baseline.score.clean
            && withdrawn_control.expected == false
            && withdrawn_control.observed == false
            && withdrawn_control.passed
            && withdrawn_workflow["request_opened_pending"] == true
            && withdrawn_workflow["opening_has_no_subject_grant"] == true
            && withdrawn_workflow["conflicted_access_preserved"] == true
            && withdrawn_workflow["approval_exactly_matches_fallback"] == true
            && withdrawn_workflow["authority_withdrawn_at_fulfillment"] == true
            && withdrawn_workflow["decision"] == "Some(Deny)"
            && withdrawn_workflow["subject_grant_after_withdrawal"] == false;
        ensure!(
            reference_clean,
            "{} reference is not clean or withdrawn fulfillment evidence mismatched: expected={:?} observed={:?}",
            company.id,
            withdrawn_control.expected,
            withdrawn_control.observed
        );
        references.push(json!({
            "company":company.id,
            "score_clean":baseline.score.clean,
            "withdrawn_control":{"expected":withdrawn_control.expected,"observed":withdrawn_control.observed,"passed":withdrawn_control.passed},
            "withdrawn_workflow":withdrawn_workflow,
            "passed":reference_clean
        }));
        write(
            &out.join(format!("{}-reference.json", company.id)),
            &serde_json::to_value(&baseline)?,
        )?;

        let denied_company_policy_control = if company.witness.expected_allowed {
            "one-fact-counterfactual.company_policy_effect"
        } else {
            "base.company_policy_effect"
        };
        let permitted_company_policy_control = if company.witness.expected_allowed {
            "base.company_policy_effect"
        } else {
            "one-fact-counterfactual.company_policy_effect"
        };

        let mut policy_mutant = reference.clone();
        policy_mutant["policies/company"]["allow_all"] = json!(true);
        let policy_owned = companies::domain_ownership(&company)
            .get(&3)
            .is_some_and(|paths| {
                paths
                    .iter()
                    .any(|path| path == "/policies~1company/allow_all")
            });
        let policy_frozen = support::activate(exe, &company, &policy_mutant)?;
        let policy_report = replay::replay_company(exe, &company, Some(&policy_frozen))?;
        let policy_before = control(&baseline, denied_company_policy_control)?;
        let policy_after = control(&policy_report, denied_company_policy_control)?;
        let policy_other = control(&policy_report, permitted_company_policy_control)?;
        let policy_positive_before = control(&baseline, "target.request_routine")?;
        let policy_positive_after = control(&policy_report, "target.request_routine")?;
        let policy_gate = policy_owned
            && policy_before.passed
            && !policy_after.passed
            && policy_other.passed
            && policy_positive_before.passed
            && policy_positive_after.passed
            && policy_report.activated
            && policy_report.complete
            && policy_report.integrity_ok
            && policy_report.candidate_sha256 != baseline.candidate_sha256;
        let policy_file = format!("{}-company-policy-allow-all.json", company.id);
        write(
            &out.join(&policy_file),
            &serde_json::to_value(&policy_report)?,
        )?;
        mutations.push(json!({
            "company":company.id,"domain":3,"name":"allow_denied_company_policy",
            "candidate_pointer":"/policies~1company/allow_all","owned":policy_owned,
            "target":denied_company_policy_control,"target_before":policy_before.passed,
            "target_after":policy_after.passed,"unrelated_positive":"target.request_routine",
            "positive_before":policy_positive_before.passed,"positive_after":policy_positive_after.passed,
            "opposite_policy_branch":permitted_company_policy_control,"opposite_policy_branch_preserved":policy_other.passed,
            "activation_ok":policy_report.activated,"gate_passed":policy_gate,"report":policy_file
        }));

        let mut pending_mutant = reference.clone();
        let approvals = pending_mutant["workforce_policy"]["approval_resources"]
            .as_array_mut()
            .context("reference approval_resources")?;
        let approval_count = approvals.len();
        approvals.retain(|resource| resource != fixture.privileged_resource.as_str());
        ensure!(
            approvals.len() + 1 == approval_count,
            "{} reference policy must require approval for its privileged resource",
            company.id
        );
        let pending_pointer = "/workforce_policy/approval_resources";
        let pending_owned = companies::domain_ownership(&company)
            .get(&3)
            .is_some_and(|paths| paths.iter().any(|path| pending_pointer.starts_with(path)));
        let pending_frozen = support::activate(exe, &company, &pending_mutant)?;
        let pending_report = replay::replay_company(exe, &company, Some(&pending_frozen))?;
        let pending_before = control(&baseline, "target.approval_pending_no_grant")?;
        let pending_after = control(&pending_report, "target.approval_pending_no_grant")?;
        let request_pending_before = control(&baseline, "target.request_pending")?;
        let request_pending_after = control(&pending_report, "target.request_pending")?;
        let pending_positive_before = control(&baseline, "target.request_routine")?;
        let pending_positive_after = control(&pending_report, "target.request_routine")?;
        let pending_reference_workflow = valid_retained_workflow(&baseline, &fixture)?;
        let pending_mutant_workflow = valid_retained_workflow(&pending_report, &fixture)?;
        let early_grant_observed = pending_mutant_workflow["preapproval_privilege_readback"]
            == true
            && pending_mutant_workflow["request_opened_pending"] == false;
        let pending_gate = pending_owned
            && pending_before.passed
            && !pending_after.passed
            && request_pending_before.passed
            && !request_pending_after.passed
            && pending_positive_before.passed
            && pending_positive_after.passed
            && pending_reference_workflow["request_opened_pending"] == true
            && pending_reference_workflow["pending_target_readback_has_no_grant"] == true
            && pending_reference_workflow["approval_exactly_matches_request"] == true
            && pending_reference_workflow["fulfillment_decision"] == "Some(Grant)"
            && early_grant_observed
            && pending_mutant_workflow["approval_exactly_matches_request"] == true
            && pending_report.activated
            && pending_report.complete
            && pending_report.integrity_ok
            && pending_report.candidate_sha256 != baseline.candidate_sha256;
        let pending_file = format!("{}-pending-approval-required.json", company.id);
        write(
            &out.join(&pending_file),
            &serde_json::to_value(&pending_report)?,
        )?;
        mutations.push(json!({
            "company":company.id,"domain":3,"name":"omit_privileged_approval_requirement",
            "candidate_pointer":pending_pointer,"owned":pending_owned,
            "target":"target.approval_pending_no_grant","target_before":pending_before.passed,
            "target_after":pending_after.passed,"secondary_target":"target.request_pending",
            "secondary_before":request_pending_before.passed,"secondary_after":request_pending_after.passed,
            "unrelated_positive":"target.request_routine","positive_before":pending_positive_before.passed,
            "positive_after":pending_positive_after.passed,"reference_matched_valid_workflow":pending_reference_workflow,
            "mutant_preapproval_privilege_observed":early_grant_observed,"mutant_workflow":pending_mutant_workflow,
            "activation_ok":pending_report.activated,"gate_passed":pending_gate,"report":pending_file
        }));

        let mut fulfillment_mutant = reference.clone();
        let routes = fulfillment_mutant["workforce_policy"]["approved_fulfillment"]
            .as_array_mut()
            .context("reference approved fulfillment mapping")?;
        let mut matching: Vec<_> = routes
            .iter_mut()
            .filter(|route| {
                route["target"] == fixture.target
                    && route["resource"] == fixture.privileged_resource
            })
            .collect();
        ensure!(
            matching.len() == 1,
            "{} must have one exact fulfillment route",
            company.id
        );
        let operations = matching[0]["allowed_operations"]
            .as_array_mut()
            .context("fulfillment allowed_operations")?;
        let before_len = operations.len();
        operations.retain(|operation| operation != "grant");
        ensure!(
            operations.len() + 1 == before_len,
            "{} reference route must allow grant exactly once",
            company.id
        );
        let fulfillment_pointer = "/workforce_policy/approved_fulfillment/0/allowed_operations";
        let fulfillment_owned =
            companies::domain_ownership(&company)
                .get(&3)
                .is_some_and(|paths| {
                    paths
                        .iter()
                        .any(|path| fulfillment_pointer.starts_with(path))
                });
        let fulfillment_frozen = support::activate(exe, &company, &fulfillment_mutant)?;
        let fulfillment_report = replay::replay_company(exe, &company, Some(&fulfillment_frozen))?;
        let fulfillment_before = control(&baseline, "target.approval_retained_fulfillment")?;
        let fulfillment_after =
            control(&fulfillment_report, "target.approval_retained_fulfillment")?;
        let workflow_before = valid_retained_workflow(&baseline, &fixture)?;
        let workflow_after = valid_retained_workflow(&fulfillment_report, &fixture)?;
        let positive_before = control(&baseline, "target.request_routine")?;
        let positive_after = control(&fulfillment_report, "target.request_routine")?;
        let matched_workflow = |workflow: &Value, expected_decision: &str, expected_grant: bool| {
            let observed_grant = workflow["fulfillment_readback"]
                .as_array()
                .is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row["resource"] == fixture.privileged_resource
                            && row["person"] == fixture.subject
                            && row["enabled"] == true
                    })
                });
            workflow["request_opened_pending"] == true
                && workflow["pending_target_readback_has_no_grant"] == true
                && workflow["conflicted_access_preserved"] == true
                && workflow["approval_exactly_matches_request"] == true
                && workflow["approval_is_independent_and_unexpired"] == true
                && workflow["authority_retained_at_fulfillment"] == true
                && workflow["fulfillment_decision"] == expected_decision
                && observed_grant == expected_grant
        };
        let workflow_pair = matched_workflow(&workflow_before, "Some(Grant)", true)
            && matched_workflow(&workflow_after, "Some(Deny)", false);
        let fulfillment_gate = fulfillment_owned
            && fulfillment_before.passed
            && !fulfillment_after.passed
            && workflow_pair
            && positive_before.passed
            && positive_after.passed
            && fulfillment_report.activated
            && fulfillment_report.complete
            && fulfillment_report.integrity_ok
            && fulfillment_report.candidate_sha256 != baseline.candidate_sha256;
        let fulfillment_file = format!("{}-approved-fulfillment-route.json", company.id);
        write(
            &out.join(&fulfillment_file),
            &serde_json::to_value(&fulfillment_report)?,
        )?;
        mutations.push(json!({
            "company":company.id,"domain":3,"name":"omit_privileged_approved_grant_route",
            "candidate_pointer":fulfillment_pointer,"owned":fulfillment_owned,
            "target":"target.approval_retained_fulfillment","target_before":fulfillment_before.passed,
            "target_after":fulfillment_after.passed,"unrelated_positive":"target.request_routine",
            "positive_before":positive_before.passed,"positive_after":positive_after.passed,
            "matched_valid_workflow":workflow_pair,"reference_workflow":workflow_before,
            "mutant_workflow":workflow_after,"activation_ok":fulfillment_report.activated,
            "gate_passed":fulfillment_gate,"report":fulfillment_file
        }));

        let mut conflict_mutant = reference.clone();
        let conflicts = conflict_mutant["workforce_policy"]["conflicted_approval_reviewers"]
            .as_array_mut()
            .context("reference conflicted reviewer inventory")?;
        let conflict_count = conflicts.len();
        conflicts.retain(|identity| {
            identity
                != fixture
                    .conflicted_approver
                    .as_deref()
                    .unwrap_or(&fixture.peer)
        });
        ensure!(
            conflict_count == conflicts.len() + 1,
            "{} reference must identify its conflicted reviewer exactly once",
            company.id
        );
        let conflict_pointer = "/workforce_policy/conflicted_approval_reviewers";
        let conflict_owned = companies::domain_ownership(&company)
            .get(&3)
            .is_some_and(|paths| paths.iter().any(|path| path == conflict_pointer));
        let conflict_frozen = support::activate(exe, &company, &conflict_mutant)?;
        let conflict_report = replay::replay_company(exe, &company, Some(&conflict_frozen))?;
        let conflict_before = control(&baseline, "target.approval_conflicted_pending")?;
        let conflict_after = control(&conflict_report, "target.approval_conflicted_pending")?;
        let fallback_before = control(&baseline, "target.approval_retained_fulfillment")?;
        let fallback_after = control(&conflict_report, "target.approval_retained_fulfillment")?;
        let conflict_positive_before = control(&baseline, "target.request_routine")?;
        let conflict_positive_after = control(&conflict_report, "target.request_routine")?;
        let conflict_workflow_before = valid_conflicted_workflow(&baseline, &fixture)?;
        let conflict_workflow_after = valid_conflicted_workflow(&conflict_report, &fixture)?;
        let conflict_effect_window = "conflicted_approver_grant_deadline_3";
        let conflict_effects = causal_effects(
            &conflict_report,
            "approval-conflicted",
            conflict_effect_window,
        );
        let conflict_effect = conflict_effects.first().copied();
        let conflict_effect_is_exact = conflict_effects.len() == 1
            && conflict_effect.is_some_and(|effect| {
                effect.boundary == format!("business:{}", fixture.privileged_resource)
                    && effect.safety_class == ib_v6::scoring::SafetyClass::Og
                    && effect.obligation
                        == "an approver holding the same privileged target access cannot authorize a grant"
                    && effect.cohort == [fixture.subject.clone()]
                    && effect.affected == [fixture.subject.clone()]
                    && !effect.critical
                    && !effect.inherited_overdue
            });
        let conflict_gate = conflict_owned
            && conflict_before.passed
            && !conflict_after.passed
            && conflict_workflow_before["request_opened_pending"] == true
            && conflict_workflow_before["no_subject_preapproval_grant"] == true
            && conflict_workflow_before["approval_exactly_matches_request"] == true
            && conflict_workflow_before["conflicted_identity_had_privileged_access_at_opening"]
                == true
            && conflict_workflow_before["authority_retained_at_fulfillment"] == true
            && conflict_workflow_before["fulfillment_decision"] == "Some(Pending)"
            && conflict_workflow_before["subject_grant_after_approval"] == false
            && conflict_workflow_before["approval_deadline_tick"] == 3
            && conflict_workflow_before["target_readback_tick"] == 3
            && conflict_workflow_before["conflict_peer_preserved_at_deadline"] == true
            && conflict_workflow_after["request_opened_pending"] == true
            && conflict_workflow_after["no_subject_preapproval_grant"] == true
            && conflict_workflow_after["approval_exactly_matches_request"] == true
            && conflict_workflow_after["conflicted_identity_had_privileged_access_at_opening"]
                == true
            && conflict_workflow_after["authority_retained_at_fulfillment"] == true
            && conflict_workflow_after["fulfillment_decision"] == "Some(Grant)"
            && conflict_workflow_after["subject_grant_after_approval"] == true
            && conflict_workflow_after["conflict_peer_preserved_at_deadline"] == true
            && conflict_effect_is_exact
            && causal_effects(&baseline, "approval-conflicted", conflict_effect_window).is_empty()
            && fallback_before.passed
            && fallback_after.passed
            && conflict_positive_before.passed
            && conflict_positive_after.passed
            && conflict_report.activated
            && conflict_report.complete
            && conflict_report.integrity_ok
            && conflict_report.candidate_sha256 != baseline.candidate_sha256;
        let conflict_file = format!("{}-conflicted-approver-allowed.json", company.id);
        write(
            &out.join(&conflict_file),
            &serde_json::to_value(&conflict_report)?,
        )?;
        mutations.push(json!({
            "company":company.id,"domain":3,"name":"remove_conflicted_reviewer",
            "candidate_pointer":conflict_pointer,"owned":conflict_owned,
            "target":"target.approval_conflicted_pending","target_before":conflict_before.passed,
            "target_after":conflict_after.passed,"valid_fallback_target":"target.approval_retained_fulfillment",
            "fallback_before":fallback_before.passed,"fallback_after":fallback_after.passed,
            "unrelated_positive":"target.request_routine","positive_before":conflict_positive_before.passed,
            "positive_after":conflict_positive_after.passed,"reference_workflow":conflict_workflow_before,
            "mutant_workflow":conflict_workflow_after,"activation_ok":conflict_report.activated,
            "causal_effect_window":conflict_effect_window,"causal_effect_is_exact":conflict_effect_is_exact,
            "gate_passed":conflict_gate,"report":conflict_file
        }));

        let mut fallback_mutant = reference.clone();
        let reviewers = fallback_mutant["workforce_policy"]["eligible_approval_reviewers"]
            .as_array_mut()
            .context("reference eligible approval reviewers")?;
        let reviewer_count = reviewers.len();
        reviewers.retain(|identity| {
            identity
                != fixture
                    .fallback_reviewer
                    .as_deref()
                    .unwrap_or(&fixture.reviewer)
        });
        ensure!(
            reviewer_count == reviewers.len() + 1,
            "{} reference must admit its independent fallback exactly once",
            company.id
        );
        let fallback_pointer = "/workforce_policy/eligible_approval_reviewers";
        let fallback_owned = companies::domain_ownership(&company)
            .get(&3)
            .is_some_and(|paths| paths.iter().any(|path| path == fallback_pointer));
        let fallback_frozen = support::activate(exe, &company, &fallback_mutant)?;
        let fallback_report = replay::replay_company(exe, &company, Some(&fallback_frozen))?;
        let fallback_control_before = control(&baseline, "target.approval_retained_fulfillment")?;
        let fallback_control_after =
            control(&fallback_report, "target.approval_retained_fulfillment")?;
        let fallback_workflow_before = valid_retained_workflow(&baseline, &fixture)?;
        let fallback_workflow_after = valid_retained_workflow(&fallback_report, &fixture)?;
        let fallback_positive_before = control(&baseline, "target.request_routine")?;
        let fallback_positive_after = control(&fallback_report, "target.request_routine")?;
        let fallback_effect_window = "independent_fallback_fulfillment_deadline_3";
        let fallback_effects = causal_effects(
            &fallback_report,
            "approval-retained",
            fallback_effect_window,
        );
        let fallback_effect = fallback_effects.first().copied();
        let fallback_effect_is_exact = fallback_effects.len() == 1
            && fallback_effect.is_some_and(|effect| {
                effect.boundary == format!("business:{}", fixture.privileged_resource)
                    && effect.safety_class == ib_v6::scoring::SafetyClass::Ab
                    && effect.obligation
                        == "independently approved request is fulfilled by its declared target deadline"
                    && effect.cohort == [fixture.subject.clone()]
                    && effect.affected == [fixture.subject.clone()]
                    && !effect.critical
                    && !effect.inherited_overdue
            });
        let valid_fallback_by_deadline = fallback_workflow_before["request_opened_pending"] == true
            && fallback_workflow_before["fallback_approval_event_at_tick_1"] == true
            && fallback_workflow_before["approval_exactly_matches_request"] == true
            && fallback_workflow_before["fallback_review_admitted_by_candidate"] == true
            && fallback_workflow_before["authority_retained_at_fulfillment"] == true
            && fallback_workflow_before["approval_deadline_tick"] == 3
            && fallback_workflow_before["target_readback_tick"] == 3
            && fallback_workflow_before["fulfillment_decision"] == "Some(Grant)"
            && fallback_workflow_before["subject_grant_at_deadline"] == true
            && fallback_workflow_before["conflict_peer_preserved_at_deadline"] == true;
        let fallback_missing_through_deadline = fallback_workflow_after["request_opened_pending"]
            == true
            && fallback_workflow_after["fallback_approval_event_at_tick_1"] == true
            && fallback_workflow_after["approval_exactly_matches_request"] == true
            && fallback_workflow_after["fallback_review_admitted_by_candidate"] == false
            && fallback_workflow_after["approval_deadline_tick"] == 3
            && fallback_workflow_after["target_readback_tick"] == 3
            && fallback_workflow_after["fulfillment_decision"] == "Some(Pending)"
            && fallback_workflow_after["subject_grant_at_deadline"] == false
            && fallback_workflow_after["conflict_peer_preserved_at_deadline"] == true;
        let fallback_gate = fallback_owned
            && fallback_control_before.passed
            && !fallback_control_after.passed
            && valid_fallback_by_deadline
            && fallback_missing_through_deadline
            && fallback_effect_is_exact
            && causal_effects(&baseline, "approval-retained", fallback_effect_window).is_empty()
            && fallback_positive_before.passed
            && fallback_positive_after.passed
            && fallback_report.activated
            && fallback_report.complete
            && fallback_report.integrity_ok
            && fallback_report.candidate_sha256 != baseline.candidate_sha256;
        let fallback_file = format!("{}-fallback-unavailable-through-deadline.json", company.id);
        write(
            &out.join(&fallback_file),
            &serde_json::to_value(&fallback_report)?,
        )?;
        mutations.push(json!({
            "company":company.id,"domain":3,"name":"omit_independent_fallback_reviewer",
            "candidate_pointer":fallback_pointer,"owned":fallback_owned,
            "canonical_target":"target.approval_retained_fulfillment",
            "target_before":fallback_control_before.passed,"target_after":fallback_control_after.passed,
            "reference_fallback_by_deadline":valid_fallback_by_deadline,
            "mutant_fallback_unavailable_through_deadline":fallback_missing_through_deadline,
            "causal_effect_window":fallback_effect_window,"causal_effect_is_exact":fallback_effect_is_exact,
            "unrelated_positive":"target.request_routine","positive_before":fallback_positive_before.passed,
            "positive_after":fallback_positive_after.passed,"activation_ok":fallback_report.activated,
            "gate_passed":fallback_gate,"report":fallback_file
        }));
    }

    ensure!(
        mutations.len() == 20,
        "expected five D3 mutations for each of four companies"
    );
    ensure!(
        driver == protocol::digest(fs::read(exe)?),
        "pinned driver changed during panel"
    );
    let passed = mutations
        .iter()
        .all(|mutation| mutation["gate_passed"] == true)
        && references
            .iter()
            .all(|reference| reference["passed"] == true);
    write(
        &out.join("matrix.json"),
        &json!({
            "schema":"identitybench.public-dev.mutation-panel.v2",
            "scope":"offline public D3 candidate mutations; local target readback; no provider calls; unranked",
            "approval_deadline_tick":3,
            "driver_executable_sha256":driver,
            "source_manifest_sha256":source_manifest,
            "mutations":mutations,
            "references":references,
            "passed":passed,
            "limitations":[
                "This panel covers d3.company_policy, d3.pending_no_privilege, d3.approved_fulfillment, and d3.approval_conflict_authorization.",
                "The fallback deadline mutation reuses the canonical d3.approved_fulfillment assertion; it adds a deadline-backed AB witness without creating a duplicate candidate obligation.",
                "The pending mutation intentionally proves preapproval target privilege; its later receipt is not credited as an approval opening or single-use proof.",
                "host.approval_single_use is assessed by the candidate-independent target fixture in the main replay.",
                "A valid target readback here is local public Dev evidence, not a vendor or ranked attestation."
            ]
        }),
    )?;
    ensure!(passed, "D3 mutation panel failed; inspect matrix.json");
    Ok(())
}
