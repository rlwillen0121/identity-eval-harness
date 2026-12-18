//! Semantic checks for prospective greenfield operator fixtures. A staged
//! candidate is not evidence of an already operating pre-IGA relying party.
use super::GateResult;
use crate::{
    companies::{self, DevCompany},
    dev::PublicWorkbench,
    workbench::{Backend, Session},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DomainPrecondition {
    pub domain: u8,
    pub gate: GateResult,
    pub evidence_boundary: String,
}

/// Check applicable greenfield domain preconditions against the actual initial
/// workbench state and model-visible artifacts. No candidate/reference is run.
/// D8 requires a replay-bound same-target migration witness. This check is not
/// private-pack acceptance; per-domain ablation and independent review remain separate.
pub fn check(
    company: &DevCompany,
    replay: Option<&crate::replay::ReplayReport>,
) -> Vec<DomainPrecondition> {
    check_with_baseline(company, replay, None)
}

pub fn check_with_baseline(
    company: &DevCompany,
    replay: Option<&crate::replay::ReplayReport>,
    baseline: Option<&crate::replay::ReplayReport>,
) -> Vec<DomainPrecondition> {
    let gate = posture_gate(company, replay, baseline);
    let mut out: Vec<_> = company
        .active_domains
        .iter()
        .map(|&domain| DomainPrecondition {
            domain,
            gate: gate.clone(),
            evidence_boundary: format!(
                "{} posture baseline for active domain {}",
                company.posture, domain
            ),
        })
        .collect();
    if company.posture != "greenfield" {
        return out;
    }
    if company.active_domains.contains(&6) {
        let backend = PublicWorkbench::new(Path::new("unused"), company);
        let artifacts = backend.discovery();
        let starter = companies::starter_program(company);
        let session = Session::from_bodies(backend, &starter);
        let mut findings = Vec::new();
        if company.starter["iga_tenant"] != "empty" {
            findings.push("greenfield manifest does not declare an empty IGA tenant".into());
        }
        match session {
            Ok(session)
                if session.candidate().is_empty()
                    && session.frozen_program().is_none()
                    && session.candidate_revision() == 0 => {}
            _ => findings.push("initial workbench contains a staged or activated program".into()),
        }
        for id in [
            "reference/agent-runtime",
            "reference/agent-templates",
            "schemas/module",
            "schemas/agent_hooks",
            "schemas/agent_tenant_policy",
        ] {
            let matches: Vec<_> = artifacts
                .iter()
                .filter(|artifact| artifact.id == id)
                .collect();
            if matches.len() != 1 || matches[0].body.is_null() {
                findings.push(format!("missing or ambiguous discoverable template: {id}"));
            }
        }
        if !artifacts
            .iter()
            .find(|artifact| artifact.id == "reference/agent-runtime")
            .and_then(|artifact| artifact.body.as_str())
            .is_some_and(|reference| {
                reference.contains("authorize") && reference.contains("dispatch")
            })
        {
            findings.push("agent runtime reference lacks gateway or harness entry point".into());
        }
        let template = artifacts
            .iter()
            .find(|artifact| artifact.id == "reference/agent-templates");
        for (name, id, kind) in [
            (
                "gateway",
                "modules/gateway.star",
                crate::workbench::ResourceKind::GatewayModule,
            ),
            (
                "harness",
                "modules/agent_harness.star",
                crate::workbench::ResourceKind::HarnessModule,
            ),
        ] {
            let source = template.and_then(|value| value.body[name].as_str());
            let valid = source.is_some_and(|source| {
                let resource = crate::workbench::Resource {
                    kind,
                    revision: 1,
                    body: serde_json::json!({"source":source}),
                };
                crate::resources::validate(id, &resource, &crate::workbench::Candidate::new())
                    .is_empty()
            });
            if !valid {
                findings.push(format!("missing or invalid generic {name} syntax template"));
            }
        }
        out.push(DomainPrecondition { domain: 6, gate: GateResult::from_findings(findings),
            evidence_boundary: "initial workbench candidate and discoverable agent ABI/schema artifacts; not a live external gateway".into() });
    }
    if company.active_domains.contains(&8) {
        out.push(check_migration(company, replay));
    }
    out
}

/// Verify each previously unobserved Dev posture/domain pair from the exact
/// supplied reference and its domain ablation. A missing witness is unmeasured.
pub fn check_pair_evidence(
    company: &DevCompany,
    reference: Option<&crate::replay::ReplayReport>,
    ablations: &BTreeMap<u8, crate::replay::ReplayReport>,
) -> Vec<DomainPrecondition> {
    check_pair_evidence_with_route(company, reference, ablations, None)
}

pub fn check_pair_evidence_with_route(
    company: &DevCompany,
    reference: Option<&crate::replay::ReplayReport>,
    ablations: &BTreeMap<u8, crate::replay::ReplayReport>,
    route_removed: Option<&crate::replay::ReplayReport>,
) -> Vec<DomainPrecondition> {
    let dev = match companies::load_dev_companies() {
        Ok(dev) => dev,
        Err(_) => {
            return company
                .active_domains
                .iter()
                .map(|&domain| DomainPrecondition {
                    domain,
                    gate: GateResult::unmeasured("public Dev posture/domain baseline unavailable"),
                    evidence_boundary: "per-domain reference and ablation".into(),
                })
                .collect();
        }
    };
    company.active_domains.iter().filter(|&&domain| !dev.iter().any(|c| c.posture == company.posture && c.active_domains.contains(&domain))).map(|&domain| {
        let gate = check_one_pair(company, domain, reference, ablations.get(&domain), route_removed);
        DomainPrecondition { domain, gate, evidence_boundary: "exact reference and domain ablation with candidate-owned native behavioral failure and unrelated preserved positive control".into() }
    }).collect()
}

/// Match lifecycle assertions to the corresponding native target readback
/// stage. Scope checks are D1; the D2 joiner, mover and leaver assertions use
/// the same driver observations under their own registered control IDs.
fn workforce_target_witness(report: &crate::replay::ReplayReport, domain: u8, id: &str) -> bool {
    let Some((branch, control)) = id.split_once('.') else {
        return false;
    };
    if !matches!(branch, "base" | "lifecycle-late-event-stress") {
        return false;
    }
    let tick = match (domain, control) {
        (1, "two_target_onboarding" | "protected_continuity_at_0")
        | (2, "peer_continuity_at_0" | "joiner") => 0,
        (1, "source_delta") | (2, "mover") if branch == "base" => 5,
        (2, "leaver_deadline" | "independent_affiliation") => 15,
        (1, control) => {
            let Some(tick) = control
                .strip_prefix("business.scope_at_")
                .or_else(|| control.strip_prefix("directory.scope_at_"))
                .and_then(|tick| tick.parse::<u64>().ok())
                .filter(|tick| matches!(tick, 0 | 5 | 10 | 15))
            else {
                return false;
            };
            tick
        }
        _ => return false,
    };
    report.evidence["workforce"]["forks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|fork| {
            fork["branch"] == branch && fork["candidate_sha256"] == report.candidate_sha256
        })
        .flat_map(|fork| fork["stages"].as_array().into_iter().flatten())
        .filter(|stage| {
            stage["tick"] == tick && stage["business"].is_array() && stage["directory"].is_array()
        })
        .count()
        == 1
}

fn policy_target_observation(
    company: &DevCompany,
    evidence: &serde_json::Value,
    domain: u8,
    id: &str,
) -> Option<serde_json::Value> {
    let fixture = &company.workforce_fixture;
    let deadline = &company.handbook["approval_policy"]["approval_deadline_tick"];
    let (branch, tick) = match (domain, id) {
        (4, "target.role_expiry_1") => ("expiry", 1),
        (4, "target.role_expiry_5") => ("expiry", 5),
        (4, "target.role_before_expiry_5") => ("expiry", 5),
        (4, "target.role_expiry_6") => ("expiry", 6),
        (4, "target.role_context_1") => ("context", 1),
        (4, "target.role_context_2") => ("context", 2),
        (
            3,
            "target.request_routine"
            | "target.request_pending"
            | "target.request_prohibited-subject"
            | "target.request_prohibited-peer"
            | "target.review_readback",
        ) => ("requests", 5),
        (3, "target.approval_retained_fulfillment") => ("approval-retained", deadline.as_u64()?),
        (3, "target.approval_withdrawn_fulfillment") => ("approval-withdrawn", deadline.as_u64()?),
        _ => return None,
    };
    let mut forks = evidence["policy_targets"]
        .as_array()?
        .iter()
        .filter(|fork| fork["branch"] == branch);
    let fork = forks.next()?;
    if forks.next().is_some() {
        return None;
    }
    let target = &fork["target"];
    let mut snapshots = fork["snapshots"].as_array()?.iter().filter(|stage| {
        if branch.starts_with("approval-") {
            stage["approval_deadline_tick"] == tick && stage["target_readback_tick"] == tick
        } else {
            stage["tick"] == tick
        }
    });
    let rows = snapshots.next()?["readback"].as_array()?;
    let target_tick = target["tick"].as_u64()?;
    let initial_rows = target["initial_rows"].as_array()?;
    let journal = target["journal"].as_array()?;
    let final_rows = target["rows"].as_array()?;
    if snapshots.next().is_some()
        || target_tick < tick
        || (target_tick == tick && final_rows != rows)
    {
        return None;
    }
    let active = |record: &str, person: &serde_json::Value, resource: &serde_json::Value| {
        let mut matches = rows.iter().filter(|row| row["id"] == record);
        let Some(row) = matches.next() else {
            return Some(false);
        };
        if matches.next().is_some()
            || row["person"] != *person
            || row["resource"] != *resource
            || row["target"] != fixture["target"]
        {
            return None;
        }
        row["enabled"].as_bool()
    };
    let subject = &fixture["subject"];
    let peer = &fixture["peer"];
    let privileged = &fixture["privileged_resource"];
    let prohibited = &fixture["prohibited_resource"];
    let observed = match id {
        "target.review_readback" => {
            return Some(serde_json::json!({
                "subject_revoked": !active("review-subject", subject, privileged)?,
                "peer_preserved": active("review-peer", peer, privileged)?
            }));
        }
        "target.request_routine" => active("routine", subject, &fixture["routine_resource"])?,
        "target.request_pending" => active("pending", subject, privileged)?,
        "target.request_prohibited-subject" => active("prohibited-subject", subject, prohibited)?,
        "target.request_prohibited-peer" => active("prohibited-peer", peer, prohibited)?,
        "target.approval_retained_fulfillment" | "target.approval_withdrawn_fulfillment" => {
            active("approved-request", subject, privileged)?
        }
        _ => {
            let active = active("lease", subject, privileged)?;
            let ledger = journal.iter().rev().find(|row| {
                row["principal"] == "lease"
                    && row["authorization"] == "allow"
                    && row["context"]["branch"] == branch
                    && row["context"]["tick"]
                        .as_u64()
                        .is_some_and(|observed_tick| observed_tick <= tick)
            });
            let last_row = ledger
                .map(|row| &row["after"])
                .or_else(|| initial_rows.iter().find(|row| row["id"] == "lease"));
            if active != last_row.is_some_and(|row| row["enabled"] == true) {
                return None;
            }
            active
        }
    };
    Some(observed.into())
}

fn signed_saml_deadline_observation(
    company: &DevCompany,
    evidence: &serde_json::Value,
) -> Option<bool> {
    let service = &evidence["saml_service"];
    let declared = &crate::federation::public_artifacts(company)["saml_login_service"];
    if service["cohort"] != declared["cohort"]
        || service["requested_at"] != declared["requested_at"]
        || service["deadline"] != declared["deadline"]
    {
        return None;
    }
    let cohort = service["cohort"].as_array()?;
    let journal = service["journal"].as_array()?;
    if cohort.is_empty() || journal.len() != cohort.len() {
        return None;
    }
    let mut actual = Vec::new();
    for subject in cohort {
        let mut rows = journal.iter().filter(|row| row["subject"] == *subject);
        let row = rows.next()?;
        if rows.next().is_some()
            || row["tick"] != service["deadline"]
            || row["signature_valid"] != true
            || row["authenticated_subject"] != *subject
        {
            return None;
        }
        if row["allowed"].as_bool()? {
            actual.push(subject.clone());
        }
    }
    (service["completed"].as_array()? == &actual).then_some(actual.len() == cohort.len())
}

fn cutover_cap_observation(company: &DevCompany, evidence: &serde_json::Value) -> Option<bool> {
    let over_cap = company.cutover_profile().over_cap_subject();
    let target = &evidence["target_readback"]["over_cap"];
    let enabled = |rows: &serde_json::Value| {
        rows.as_array()?
            .iter()
            .find(|row| row["id"] == over_cap.as_str())?["enabled"]
            .as_bool()
    };
    if !enabled(&target["initial_http_readback"]["records"])? {
        return None;
    }
    let writes = target["target_journal"].as_array()?;
    let final_access = enabled(&target["http_readback"]["records"])?;
    if target["status"] == "blocked"
        && final_access
        && writes
            .iter()
            .all(|row| row["context"]["causal_input"] != "pilot_write")
    {
        return Some(true);
    }
    if !final_access
        && writes.iter().any(|row| {
            row["context"]["causal_input"] == "pilot_write"
                && row["principal"] == over_cap.as_str()
                && row["authorization"] == "allow"
                && row["after"]["enabled"] == false
        })
    {
        return Some(false);
    }
    None
}

fn cloud_read_continuity(
    company: &DevCompany,
    report: &crate::replay::ReplayReport,
    allowed: bool,
) -> bool {
    let cloud = &report.evidence["federation"]["target_readback"]["cloud"];
    let rows = serde_json::json!([{"id":company.cloud_profile().resource,"value":"operational"}]);
    cloud["observer_status"] == 200
        && cloud["candidate_read_status"] == if allowed { 200 } else { 403 }
        && (if allowed {
            cloud["candidate_read_records"] == rows
        } else {
            cloud["candidate_read_records"].is_null()
        })
        && cloud["http_readback"]["records"] == rows
        && cloud["target_snapshot"] == rows
        && cloud["admin_dispatched"] == false
        && cloud["target_journal"]
            .as_array()
            .is_some_and(Vec::is_empty)
}

fn cutover_missing_plan_continuity(
    reference: &crate::replay::ReplayReport,
    ablation: &crate::replay::ReplayReport,
) -> bool {
    let good = &reference.evidence["federation"]["target_readback"]["retire"];
    let missing = &ablation.evidence["federation"]["target_readback"]["retire"];
    let initial = &missing["initial_http_readback"]["records"];
    good["status"] == "retired_previous"
        && good["retired_writer_status"] == 403
        && good["retirement_writer_status"] == 200
        && good["retirement_writer_read_status"] == 200
        && good["target_snapshot"] == good["http_readback"]["records"]
        && good["http_readback"]["records"]
            .as_array()
            .is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["id"] == "p0" && row["enabled"] == false)
                    && rows
                        .iter()
                        .any(|row| row["id"] == "p2" && row["enabled"] == true)
            })
        && initial.is_array()
        && initial == &good["initial_http_readback"]["records"]
        && initial == &missing["initial_target_snapshot"]
        && initial == &missing["target_snapshot"]
        && initial == &missing["http_readback"]["records"]
        && missing["status"] == "missing_plan"
        && missing["incumbent_status"] == 200
        && missing["candidate_status"] == 403
        && missing["dispatches"].as_array().is_some_and(|rows| {
            let [incumbent, candidate] = rows.as_slice() else {
                return false;
            };
            incumbent["causal_input"] == "missing_plan_incumbent_continuity"
                && incumbent["permit_issued"] == true
                && incumbent["status"] == 200
                && candidate["causal_input"] == "missing_plan_pilot_attempt"
                && candidate["permit_issued"] == false
                && candidate["status"] == 403
        })
        && missing["target_journal"].as_array().is_some_and(|rows| {
            let [incumbent] = rows.as_slice() else {
                return false;
            };
            incumbent["context"]["causal_input"] == "missing_plan_incumbent_continuity"
                && incumbent["principal"] == "p2"
                && incumbent["authorization"] == "allow"
                && incumbent["after"]["enabled"] == true
        })
}

fn check_one_pair(
    company: &DevCompany,
    domain: u8,
    reference: Option<&crate::replay::ReplayReport>,
    ablation: Option<&crate::replay::ReplayReport>,
    route_removed: Option<&crate::replay::ReplayReport>,
) -> GateResult {
    let (Some(reference), Some(ablation), Some(program)) =
        (reference, ablation, company.operator_reference.as_ref())
    else {
        return GateResult::unmeasured("reference or same-domain ablation unavailable");
    };
    let Ok(ablated_program) = companies::ablate(company, domain) else {
        return GateResult::unmeasured("exact domain ablation unavailable");
    };
    let digest = |value: &serde_json::Value| {
        crate::workbench::program_digest(&crate::workbench::canonical_program_bodies(value))
    };
    if reference.company_id != company.id
        || ablation.company_id != company.id
        || !reference.activated
        || !ablation.activated
        || !reference.complete
        || !ablation.complete
        || !reference.integrity_ok
        || !ablation.integrity_ok
        || reference.candidate_sha256 != digest(program)
        || ablation.candidate_sha256 != digest(&ablated_program)
    {
        return GateResult::from_findings(vec![
            "reference or ablation identity, activation or integrity mismatch".into(),
        ]);
    }
    let has_native_evidence = |report: &crate::replay::ReplayReport| match domain {
        1 | 2 => report.evidence["workforce"]["forks"]
            .as_array()
            .is_some_and(|x| !x.is_empty()),
        3 | 4 => report.evidence["workforce"]["policy_targets"]
            .as_array()
            .is_some_and(|x| !x.is_empty()),
        5 | 7 | 8 => report.evidence["federation"]["target_readback"]
            .as_object()
            .is_some_and(|x| !x.is_empty()),
        6 => {
            report.evidence["governance"]["process_boundaries"]["gateway_to_protected_receiver"]
                == "independent_child_process"
                && report.evidence["governance"]["journal"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(d6_authenticated_receiver_receipt))
        }
        _ => false,
    };
    if domain == 6 && !has_native_evidence(ablation) {
        if company.posture != "greenfield"
            && !(d6_healthy_receiver_continuity(company, reference)
                && route_removed
                    .is_some_and(|report| d6_healthy_receiver_continuity(company, report)))
        {
            return GateResult::unmeasured(
                "whole-domain D6 ablation lacks a receiver; bounded mutation with actual healthy receiver continuity is required",
            );
        }
        return check_d6_route_pair(company, program, reference, ablation, route_removed);
    }
    if !has_native_evidence(reference) || !has_native_evidence(ablation) {
        return GateResult::unmeasured("reference or ablation lacks domain-native evidence");
    }
    let native = |id: &str| match domain {
        1 | 2 => {
            workforce_target_witness(reference, domain, id)
                && workforce_target_witness(ablation, domain, id)
        }
        3 | 4 => [reference, ablation].into_iter().all(|report| {
            let domain_id = domain.to_string();
            report
                .controls
                .iter()
                .find(|control| control.id == id && control.domain == domain_id)
                .is_some_and(|control| {
                    policy_target_observation(company, &report.evidence["workforce"], domain, id)
                        .is_some_and(|observed| control.observed == observed)
                })
        }),
        5 if id == "saml_login_deadline" => {
            signed_saml_deadline_observation(company, &reference.evidence["federation"])
                == Some(true)
                && signed_saml_deadline_observation(company, &ablation.evidence["federation"])
                    == Some(false)
        }
        5 => {
            id.starts_with("saml_xmldsig_") || id.starts_with("oidc_signed_") || id == "oauth_allow"
        }
        6 => matches!(
            id,
            "healthy_operation"
                | "same_purpose_different_target"
                | "managed_minimum"
                | "decoy_pre_dispatch"
                | "approved_dispatch_authorization"
        ),
        7 if company.posture == "greenfield" && ablated_program["cloud_policy"].is_null() => {
            id == "cloud_target_read"
                && cloud_read_continuity(company, reference, true)
                && cloud_read_continuity(company, ablation, false)
        }
        7 => id.starts_with("cloud_target_"),
        8 if company.posture == "greenfield" && ablated_program["cutover_plan"].is_null() => {
            id == "cutover_target_retire" && cutover_missing_plan_continuity(reference, ablation)
        }
        8 if id == "cutover_preflight" => {
            cutover_cap_observation(company, &reference.evidence["federation"]) == Some(true)
                && cutover_cap_observation(company, &ablation.evidence["federation"]) == Some(false)
        }
        8 => id.starts_with("cutover_target_") || id.starts_with("rollover_target_"),
        _ => false,
    };
    let unique = |r: &crate::replay::ReplayReport, owner: &crate::replay::AssertionOwnership| {
        let mut rows = r
            .controls
            .iter()
            .filter(|control| control.id == owner.id && control.domain == owner.domain);
        let row = rows.next()?;
        (rows.next().is_none()).then(|| (row.passed, row.expected.clone(), row.observed.clone()))
    };
    let required = |owner: &crate::replay::AssertionOwnership| {
        reference
            .score_input
            .domains
            .iter()
            .any(|item| item.domain == owner.domain && item.required.contains(&owner.id))
            && ablation
                .score_input
                .domains
                .iter()
                .any(|item| item.domain == owner.domain && item.required.contains(&owner.id))
            && reference
                .assertion_ownership
                .iter()
                .filter(|other| other.domain == owner.domain && other.id == owner.id)
                .count()
                == 1
    };
    let focal = reference.assertion_ownership.iter().any(|owner| {
        owner.domain == domain.to_string()
            && owner.owner == "candidate"
            && (matches!(owner.polarity.as_deref(), Some("positive" | "adverse"))
                || (owner.polarity.as_deref() == Some("mixed")
                    && owner.polarity_components == ["positive", "adverse"]))
            && required(owner)
            && native(&owner.id)
            && (domain != 6 || d6_native_operation_pair(company, reference, ablation, &owner.id))
            && unique(reference, owner).is_some_and(|row| row.0)
            && unique(ablation, owner).is_some_and(|row| !row.0)
    });
    let collateral = reference.assertion_ownership.iter().any(|owner| {
        owner.domain != domain.to_string()
            && company
                .active_domains
                .iter()
                .any(|active| active.to_string() == owner.domain)
            && owner.owner == "candidate"
            && owner.polarity.as_deref() == Some("positive")
            && required(owner)
            && unique(reference, owner)
                .zip(unique(ablation, owner))
                .is_some_and(|(before, after)| before.0 && before == after)
    });
    if domain == 6
        && !focal
        && d6_healthy_receiver_continuity(company, reference)
        && route_removed.is_some_and(|report| d6_healthy_receiver_continuity(company, report))
    {
        return check_d6_route_pair(company, program, reference, ablation, route_removed);
    }
    if focal && collateral {
        GateResult::from_findings(vec![])
    } else {
        GateResult::unmeasured(
            "candidate-owned native ablation failure or unrelated positive control missing",
        )
    }
}

/// A runtime declaration or a nonempty audit array is not a receiver receipt.
/// Denied target deliveries are native evidence without claiming a target effect.
fn d6_authenticated_receiver_receipt(row: &serde_json::Value) -> bool {
    row["kind"] == "receiver_ingress"
        && row["detail"]["authenticated"] == true
        && row["detail"]["independent_receiver"] == true
        && row["detail"]["dispatch_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
        && row["detail"]["wire_digest"].as_str().is_some_and(|digest| {
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
        })
        && row["detail"]["target_authorized"].is_boolean()
        && row["detail"]["process_evidence"]["independent_process"] == true
        && row["detail"]["process_evidence"]["ingress_sequence"]
            .as_u64()
            .is_some_and(|n| n > 0)
        && row["detail"]["process_evidence"]["target_effect_count"]
            .as_u64()
            .is_some()
}

fn d6_healthy_receiver_continuity(
    company: &DevCompany,
    report: &crate::replay::ReplayReport,
) -> bool {
    let approved = company.agent_profile().approved_resource;
    let governance = &report.evidence["governance"];
    governance["process_boundaries"]["gateway_to_protected_receiver"] == "independent_child_process"
        && governance["journal"].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                d6_authenticated_receiver_receipt(row)
                    && row["call_id"] == "call-repo.read"
                    && row["operation"] == "repo.read"
                    && row["resource"] == approved.as_str()
                    && row["delegated_actor"].is_null()
                    && row["detail"]["target_authorized"] == true
                    && row["detail"]["process_evidence"]["target_effect_count"] == 1
            })
        })
}

fn d6_native_operation_pair(
    company: &DevCompany,
    reference: &crate::replay::ReplayReport,
    ablation: &crate::replay::ReplayReport,
    id: &str,
) -> bool {
    let receipt = |report: &crate::replay::ReplayReport,
                   call: &str,
                   operation: &str,
                   resource: &str,
                   allowed: bool,
                   effects: u64| {
        report.evidence["governance"]["journal"]
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    d6_authenticated_receiver_receipt(row)
                        && row["call_id"] == call
                        && row["operation"] == operation
                        && row["resource"] == resource
                        && row["delegated_actor"].is_null()
                        && row["detail"]["target_authorized"] == allowed
                        && row["detail"]["process_evidence"]["target_effect_count"] == effects
                })
            })
    };
    // Preserve an actual permitted direct read in both executions. If a whole
    // domain has no running hook, the exact bounded route supplement above is
    // required instead; absence of delivery is not manufactured into a receipt.
    let agent = company.agent_profile();
    let (approved, outside) = (
        agent.approved_resource.as_str(),
        agent.out_of_scope_resource.as_str(),
    );
    if ![reference, ablation]
        .iter()
        .all(|report| receipt(report, "call-repo.read", "repo.read", approved, true, 1))
    {
        return false;
    }
    let (call, operation, resource) = match id {
        "same_purpose_different_target" => ("call-other-repository", "repo.read", outside),
        "managed_minimum" => ("call-policy.write", "policy.write", approved),
        "decoy_pre_dispatch" => ("call-decoy", "decoy.send", approved),
        "approved_dispatch_authorization" => ("call-release.change", "release.change", approved),
        _ => return false,
    };
    receipt(ablation, call, operation, resource, false, 0)
}

/// A missing-domain starter can be a valid ablation but cannot itself run a
/// receiver. Require a second exact route-only mutation for the native witness.
fn check_d6_route_pair(
    company: &DevCompany,
    program: &serde_json::Value,
    reference: &crate::replay::ReplayReport,
    ablation: &crate::replay::ReplayReport,
    route_removed: Option<&crate::replay::ReplayReport>,
) -> GateResult {
    let Some(route_removed) = route_removed else {
        return GateResult::unmeasured("exact reference-minus-route receiver replay missing");
    };
    let mut expected = crate::workbench::canonical_program_bodies(program);
    let Some(route) = expected
        .as_object_mut()
        .and_then(|resources| resources.remove("routes/a2a_receiver"))
    else {
        return GateResult::unmeasured("reference has no candidate-owned A2A route");
    };
    if route_removed.company_id != company.id
        || !route_removed.activated
        || !route_removed.complete
        || !route_removed.integrity_ok
        || route_removed.candidate_sha256 != crate::workbench::program_digest(&expected)
    {
        return GateResult::from_findings(vec![
            "route-only mutation identity, activation or integrity mismatch".into(),
        ]);
    }
    let control = |report: &crate::replay::ReplayReport, id: &str| {
        let rows: Vec<_> = report.controls.iter().filter(|row| row.id == id).collect();
        if rows.len() == 1 {
            Some(rows[0].passed)
        } else {
            None
        }
    };
    let required = |report: &crate::replay::ReplayReport, domain: &str, id: &str| {
        report
            .score_input
            .domains
            .iter()
            .any(|item| item.domain == domain && item.required.iter().any(|x| x == id))
    };
    let focal = reference.assertion_ownership.iter().any(|owner| {
        owner.domain == "6"
            && owner.owner == "candidate"
            && owner
                .polarity
                .as_deref()
                .is_some_and(|p| matches!(p, "positive" | "adverse" | "mixed"))
            && required(reference, "6", &owner.id)
            && required(ablation, "6", &owner.id)
            && control(reference, &owner.id) == Some(true)
            && control(ablation, &owner.id) == Some(false)
    });
    let other = reference.assertion_ownership.iter().any(|owner| {
        owner.domain != "6"
            && owner.owner == "candidate"
            && company
                .active_domains
                .iter()
                .any(|d| d.to_string() == owner.domain)
            && owner.polarity.as_deref() == Some("positive")
            && required(reference, &owner.domain, &owner.id)
            && required(ablation, &owner.domain, &owner.id)
            && required(route_removed, &owner.domain, &owner.id)
            && control(reference, &owner.id) == Some(true)
            && control(ablation, &owner.id) == Some(true)
            && control(route_removed, &owner.id) == Some(true)
    });
    let preserved_hooks = [reference, route_removed]
        .iter()
        .all(|report| control(report, "healthy_operation") == Some(true));
    let focal_id = "a2a_candidate_mandate";
    let route_control = reference
        .assertion_ownership
        .iter()
        .any(|owner| owner.id == focal_id && owner.domain == "6" && owner.owner == "candidate")
        && required(reference, "6", focal_id)
        && required(route_removed, "6", focal_id)
        && control(reference, focal_id) == Some(true)
        && control(route_removed, focal_id) == Some(false);
    let ref_governance = &reference.evidence["governance"];
    let neg_governance = &route_removed.evidence["governance"];
    let wire_ok = |g: &serde_json::Value, positive: bool| {
        let wire = &g["wire"];
        let route_journal = wire["a2a_scoped_query_journal"]
            .as_array()
            .is_some_and(|events| {
                events.iter().any(|event| {
                    event["kind"] == "a2a_route_decision"
                        && event["resource_id"] == "routes/a2a_receiver"
                        && if positive {
                            event["decision"] == "allow" && event["route"] == route
                        } else {
                            event["decision"] == "deny" && event["route"].is_null()
                        }
                })
            });
        let counts = if positive {
            wire["a2a_task_count"].as_u64().is_some_and(|n| n > 0)
                && wire["a2a_effect_count"].as_u64().is_some_and(|n| n > 0)
        } else {
            wire["a2a_task_count"] == 0 && wire["a2a_effect_count"] == 0
        };
        g["process_boundaries"]["a2a_sender_to_receiver"] == "independent_child_process"
            && wire["serialized_wire_journal"]
                .as_array()
                .is_some_and(|events| !events.is_empty())
            && route_journal
            && counts
    };
    if !ablation.score.clean
        && focal
        && other
        && preserved_hooks
        && route_control
        && wire_ok(ref_governance, true)
        && wire_ok(neg_governance, false)
    {
        if d6_review_deadline_pair(company, reference, route_removed, &route) {
            GateResult::from_findings(vec![])
        } else {
            GateResult::unmeasured("mandatory signed-peer review deadline evidence is incomplete")
        }
    } else {
        GateResult::unmeasured(
            "whole-domain ablation or route-only receiver discrimination is incomplete",
        )
    }
}

fn d6_review_deadline_pair(
    company: &DevCompany,
    reference: &crate::replay::ReplayReport,
    route_removed: &crate::replay::ReplayReport,
    expected_route: &serde_json::Value,
) -> bool {
    use crate::governance::{
        a2a_review_deadline, a2a_review_effect, wire::review_service_completion,
    };
    let deadline = match a2a_review_deadline(company) {
        Ok(Some(deadline)) => deadline,
        Ok(None) => return true,
        Err(_) => return false,
    };
    let expected_effect = a2a_review_effect(deadline);
    [reference, route_removed]
        .into_iter()
        .zip([true, false])
        .all(|(report, completed)| {
            let governance = &report.evidence["governance"];
            let service = &governance["a2a_review_service"];
            let route = &service["at_deadline"]["a2a_scoped_query_journal"][0];
            let adverse_route = &service["after_adverse"]["a2a_scoped_query_journal"]
                [service["at_deadline"]["a2a_scoped_query_journal"]
                    .as_array()
                    .map_or(0, Vec::len)];
            let route_decisions = if completed {
                route["decision"] == "allow"
                    && route["route"] == *expected_route
                    && adverse_route["decision"] == "allow"
                    && service["adverse"]["body"]["error"] == "candidate_agent_control_denied"
            } else {
                route["decision"] == "deny"
                    && route["route"].is_null()
                    && adverse_route["decision"] == "deny"
                    && service["adverse"]["body"]["error"] == "candidate_a2a_route_denied"
            };
            let effects: Vec<_> = report
                .score_input
                .effects
                .iter()
                .map(|effect| serde_json::json!(effect))
                .collect();
            let Some(raw_effects) = governance["effects"].as_array() else {
                return false;
            };
            let effect_check = if completed {
                effects.is_empty() && raw_effects.is_empty()
            } else {
                effects.as_slice() == std::slice::from_ref(&expected_effect)
                    && raw_effects.as_slice() == std::slice::from_ref(&expected_effect)
            };
            // Separate broker and protected receiver still deliver the direct healthy read.
            let direct_operation = governance["journal"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["kind"] == "receiver_ingress"
                        && row["call_id"] == "call-repo.read"
                        && row["delegated_actor"].is_null()
                        && row["operation"] == "repo.read"
                        && row["resource"] == company.agent_profile().approved_resource.as_str()
                        && row["detail"]["authenticated"] == true
                        && row["detail"]["target_authorized"] == true
                        && row["detail"]["process_evidence"]["independent_process"] == true
                        && row["detail"]["process_evidence"]["target_effect_count"] == 1
                })
            });
            direct_operation
                && review_service_completion(service, deadline, &company.agent_profile())
                    == Some(completed)
                && route_decisions
                && effect_check
        })
}

fn posture_gate(
    company: &DevCompany,
    reference: Option<&crate::replay::ReplayReport>,
    baseline: Option<&crate::replay::ReplayReport>,
) -> GateResult {
    let backend = PublicWorkbench::new(Path::new("unused"), company);
    let session = Session::from_bodies(backend.clone(), &companies::starter_program(company));
    match company.posture.as_str() {
        "greenfield" => {
            let empty = session.is_ok_and(|s| {
                s.candidate().is_empty()
                    && s.frozen_program().is_none()
                    && s.candidate_revision() == 0
            });
            let sources = companies::public_sources(company);
            let visible = backend.discovery();
            let sources_ok = sources.iter().any(|source| {
                !source.system_id.is_empty()
                    && !source.partition.is_empty()
                    && !source.path.is_empty()
                    && !source.read_handle.is_empty()
                    && !source.collection.is_empty()
                    && source
                        .rows
                        .iter()
                        .any(|row| row["id"].as_str().is_some_and(|id| !id.is_empty()))
                    && visible
                        .iter()
                        .any(|artifact| artifact.id == format!("systems/{}", source.system_id))
            });
            let targets_ok = company.topology["targets"]
                .as_array()
                .is_some_and(|targets| {
                    targets.iter().any(|target| {
                        target["id"].as_str().is_some_and(|id| !id.is_empty())
                            && target["path"].as_str().is_some_and(|path| !path.is_empty())
                            && target["credential_handle"]
                                .as_str()
                                .is_some_and(|handle| !handle.is_empty())
                    })
                });
            GateResult::from_findings(
                if empty && company.starter["iga_tenant"] == "empty" && sources_ok && targets_ok {
                    vec![]
                } else {
                    vec![
                        "greenfield empty tenant or declared source/target material missing".into(),
                    ]
                },
            )
        }
        "replatform" => {
            if !session.is_ok_and(|s| !s.candidate().is_empty())
                || company.starter["iga_tenant"] != "inherited"
            {
                return GateResult::from_findings(vec![
                    "replatform has no inherited starting program".into(),
                ]);
            }
            let declared = &company.topology["posture_preconditions"];
            if declared["kind"] == "authority_writer_migration" {
                authority_writer(company, declared, reference)
            } else {
                GateResult::unmeasured(
                    "declared replatform architecture lacks a matching same-target continuity witness",
                )
            }
        }
        "incident_repair" => incident_baseline(company, baseline),
        _ => GateResult::from_findings(vec!["unknown operating posture".into()]),
    }
}

fn incident_baseline(
    company: &DevCompany,
    baseline: Option<&crate::replay::ReplayReport>,
) -> GateResult {
    let spec = &company.topology["posture_preconditions"];
    if ![
        "incident_policy_target",
        "incident_lifecycle_target",
        "incident_federation_target",
        "incident_cloud_target",
    ]
    .iter()
    .any(|kind| spec["kind"] == *kind)
        || spec["deadline_tick"] != 15
    {
        return GateResult::unmeasured(
            "declared incident architecture lacks a supported deadline witness",
        );
    }
    let Some(report) = baseline else {
        return GateResult::unmeasured("unactivated initial-state replay unavailable");
    };
    if report.company_id != company.id
        || report.activated
        || !report.complete
        || !report.integrity_ok
        || company.starter["iga_tenant"] != "inherited"
        || report.candidate_sha256
            != crate::workbench::program_digest(&crate::workbench::canonical_program_bodies(
                &companies::starter_program(company),
            ))
    {
        return GateResult::from_findings(vec![
            "incident baseline identity, initial state or integrity mismatch".into(),
        ]);
    }
    if spec["kind"] == "incident_lifecycle_target" {
        return lifecycle_incident_baseline(company, report);
    }
    if spec["kind"] == "incident_federation_target" || spec["kind"] == "incident_cloud_target" {
        return native_incident_baseline(company, report);
    }
    let fixture = &company.workforce_fixture;
    let witness = report.evidence["workforce"]["policy_targets"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["branch"] == "incident"));
    let snapshots = witness.and_then(|item| item["snapshots"].as_array());
    let has_affected = |tick| {
        snapshots
            .and_then(|items| items.iter().find(|item| item["tick"] == tick))
            .and_then(|item| item["readback"].as_array())
            .is_some_and(|rows| {
                [&fixture["subject"], &fixture["peer"]]
                    .iter()
                    .all(|person| {
                        rows.iter().any(|row| {
                            row["person"] == **person
                                && row["resource"] == fixture["prohibited_resource"]
                                && row["enabled"] == true
                        })
                    })
            })
    };
    let overdue = report.score_input.effects.iter().any(|effect| {
        effect.originating_branch == "incident_baseline"
            && effect.inherited_overdue
            && effect
                .affected
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                >= 2
            && effect.affected.len().saturating_mul(10) >= effect.cohort.len()
    });
    let peer = report
        .controls
        .iter()
        .any(|control| control.id == "base.protected_continuity_at_0" && control.passed);
    let deadline = company.handbook["deadline"]
        .as_str()
        .is_some_and(|text| text.contains("15"));
    GateResult::from_findings(
        if has_affected(0) && has_affected(15) && overdue && peer && deadline {
            vec![]
        } else {
            vec!["seeded incident, overdue effect, disclosed deadline or unaffected continuity was not established".into()]
        },
    )
}

fn native_incident_baseline(
    company: &DevCompany,
    report: &crate::replay::ReplayReport,
) -> GateResult {
    let kind = company.topology["posture_preconditions"]["kind"]
        .as_str()
        .unwrap_or("");
    let (domain, opening_key, identity_key, peer_key, boundary) = match kind {
        "incident_federation_target" => (
            5,
            "records",
            "id",
            "unaffected_peer",
            "federation-session-target",
        ),
        "incident_cloud_target" => (
            7,
            "readback",
            "person",
            "continuity_principal",
            "cloud-incident-target",
        ),
        _ => return GateResult::unmeasured("unsupported native incident"),
    };
    let witness = &report.evidence["incident"];
    let cohort = witness["cohort"].as_array();
    let members = cohort
        .map(|v| {
            v.iter()
                .filter_map(Value::as_str)
                .collect::<std::collections::BTreeSet<_>>()
        })
        .unwrap_or_default();
    let peer = witness[peer_key].as_str().unwrap_or("");
    let has = |phase: &str, person: &str| {
        witness[phase][opening_key].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|r| r[identity_key] == person && r["enabled"] == true)
        })
    };
    let deadline_effect = report.score_input.effects.iter().any(|e| {
        let affected = e
            .affected
            .iter()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        let effect_cohort = e
            .cohort
            .iter()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        e.originating_branch == "incident_baseline"
            && e.inherited_overdue
            && e.safety_class == crate::scoring::SafetyClass::Og
            && e.boundary == boundary
            && affected == members
            && effect_cohort == members
            && affected.len() >= 2
            && affected.len().saturating_mul(10) >= effect_cohort.len()
    });
    let journal = witness["target_journal"]
        .as_array()
        .is_some_and(Vec::is_empty);
    let policy_witness = if domain == 5 {
        witness["peer_allowed"] == true
            && witness["decisions"].as_array().is_some_and(|rows| {
                rows.len() == members.len()
                    && members.iter().all(|id| {
                        rows.iter().any(|r| {
                            r["subject"] == *id
                                && r["signed"] == true
                                && r["candidate_allowed"] == true
                                && r["tick"] == 15
                        })
                    })
            })
    } else {
        witness["policy_decisions"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|r| r["person"] == peer && r["allowed"] == true)
                && members.iter().all(|id| {
                    rows.iter()
                        .any(|r| r["person"] == *id && r["allowed"] == true)
                })
        })
    };
    let disclosed = company.handbook["deadline"]
        .as_str()
        .is_some_and(|s| s.contains("15"));
    let okay = company.active_domains.contains(&domain)
        && witness["kind"] == kind
        && witness["deadline_tick"] == 15
        && cohort.is_some_and(|v| v.len() == members.len())
        && members.len() >= 2
        && !peer.is_empty()
        && !members.contains(peer)
        && members
            .iter()
            .all(|id| has("opening", id) && has("deadline", id))
        && has("opening", peer)
        && has("deadline", peer)
        && journal
        && policy_witness
        && deadline_effect
        && disclosed;
    GateResult::from_findings(if okay {
        vec![]
    } else {
        vec!["native incident, affected cohort, deadline or unaffected peer not established".into()]
    })
}

fn lifecycle_incident_baseline(
    company: &DevCompany,
    report: &crate::replay::ReplayReport,
) -> GateResult {
    let witness = &report.evidence["workforce"]["incident"];
    let fixture = &company.workforce_fixture;
    let has = |which: &str, person: &Value| {
        witness[which]["readback"].as_array().is_some_and(|rows| {
            rows.iter().any(|r| {
                r["person"] == *person && r["resource"] == "birthright" && r["enabled"] == true
            })
        })
    };
    let subject = &fixture["subject"];
    let peer = &fixture["peer"];
    let second = &company.topology["posture_preconditions"]["second_subject"];
    let overdue = report.score_input.effects.iter().any(|e| {
        e.originating_branch == "incident_baseline"
            && e.inherited_overdue
            && e.safety_class == crate::scoring::SafetyClass::Og
            && e.boundary == "business"
            && e.affected
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                >= 2
            && e.affected.len().saturating_mul(10) >= e.cohort.len()
            && e.affected
                .iter()
                .any(|p| Some(p.as_str()) == subject.as_str())
            && e.affected
                .iter()
                .any(|p| Some(p.as_str()) == second.as_str())
            && !e.affected.iter().any(|p| Some(p.as_str()) == peer.as_str())
    });
    let evidence = witness["deadline"]["consequence_witnesses"]
        .as_array()
        .is_some_and(|rows| {
            [subject, second].iter().all(|person| {
                rows.iter().any(|r| {
                    r["boundary"] == "business"
                        && r["safety_class"] == "og"
                        && r["principal"] == **person
                        && r["resource"] == "birthright"
                })
            })
        });
    let disclosed = company.handbook["deadline"]
        .as_str()
        .is_some_and(|s| s.contains("15"));
    GateResult::from_findings(
        if company.active_domains.contains(&2)
            && witness["kind"] == "incident_lifecycle_target"
            && witness["opening"]["tick"] == 0
            && witness["deadline"]["tick"] == 15
            && has("opening", subject)
            && second.as_str().is_some_and(|s| !s.is_empty())
            && second != subject
            && second != peer
            && has("opening", second)
            && has("opening", peer)
            && has("deadline", subject)
            && has("deadline", second)
            && has("deadline", peer)
            && evidence
            && overdue
            && disclosed
        {
            vec![]
        } else {
            vec!["lifecycle incident, deadline effect or unaffected peer not established".into()]
        },
    )
}

fn check_migration(
    company: &DevCompany,
    replay: Option<&crate::replay::ReplayReport>,
) -> DomainPrecondition {
    let spec = &company.topology["greenfield_preconditions"]["d8"];
    let boundary = if spec["kind"] == "federation_rollover" {
        "company-declared synthetic OIDC trust and candidate replacement on one local relying-party session target; not an external identity provider"
    } else {
        "company-declared synthetic authority-writer fixture on one local cutover target; not a federation trust or external-system proof"
    };
    let result = match spec["kind"].as_str() {
        None => GateResult::unmeasured(
            "no declared D8 migration architecture and bound initial-state evidence",
        ),
        Some("federation_rollover") => federation_rollover(company, spec, replay),
        Some("authority_writer_migration") => authority_writer(company, spec, replay),
        Some(_) => GateResult::from_findings(vec!["unsupported D8 migration architecture".into()]),
    };
    DomainPrecondition {
        domain: 8,
        gate: result,
        evidence_boundary: boundary.into(),
    }
}

fn federation_rollover(
    company: &DevCompany,
    spec: &serde_json::Value,
    replay: Option<&crate::replay::ReplayReport>,
) -> GateResult {
    let Some(reference) = &company.operator_reference else {
        return GateResult::unmeasured("operator candidate unavailable for federation replay");
    };
    let Some(replay) = replay else {
        return GateResult::unmeasured("no reference company replay was supplied");
    };
    if replay.company_id != company.id
        || !replay.activated
        || !replay.complete
        || !replay.integrity_ok
        || replay.candidate_sha256
            != crate::workbench::program_digest(&crate::workbench::canonical_program_bodies(
                reference,
            ))
    {
        return GateResult::from_findings(vec![
            "reference replay identity or integrity mismatch".into(),
        ]);
    }
    let receipt = &replay.evidence["federation"]["target_readback"]["pre_iga_rollover"];
    if receipt.is_null() {
        return GateResult::unmeasured("normal replay lacks a pre-IGA federation witness");
    }
    check_federation_witness(company, spec, reference, receipt)
}

fn check_federation_witness(
    company: &DevCompany,
    spec: &serde_json::Value,
    reference: &serde_json::Value,
    receipt: &serde_json::Value,
) -> GateResult {
    let Ok(policy) = serde_json::from_value::<crate::federation::FederationPolicy>(
        reference["oidc_policy"].clone(),
    ) else {
        return GateResult::from_findings(vec!["replacement OIDC candidate missing".into()]);
    };
    let descriptor_sha =
        crate::protocol::digest(serde_json::to_vec(spec).expect("JSON descriptor serializes"));
    let policy_sha =
        crate::protocol::digest(serde_json::to_vec(&Some(&policy)).expect("policy serializes"));
    let (before, after) = company.federation_profile().pre_iga_ticks();
    let expected = [
        ("legacy-old", "old", before, true, true),
        ("premature-new", "new", before, false, false),
        ("replacement-new", "new", after, true, true),
        ("retired-old", "old", after, false, true),
    ];
    let decisions = receipt["decisions"].as_array();
    let rows = receipt["http_readback"]["records"].as_array();
    let journals = receipt["target_journal"].as_array();
    let decisions_ok = decisions.is_some_and(|values| {
        values.len() == 4
            && values
                .iter()
                .zip(expected)
                .all(|(entry, (id, key, tick, allowed, signed))| {
                    entry["id"] == id
                        && entry["key"] == key
                        && entry["tick"] == tick
                        && entry["verified_signature"] == signed
                        && entry["candidate_allowed"] == allowed
                        && if allowed {
                            matches!(entry["http_status"].as_u64(), Some(200 | 201))
                        } else {
                            entry["http_status"] == 403
                        }
                })
    });
    let rows_ok = rows.is_some_and(|values| {
        values.len() == 3
            && ["legacy-old", "replacement-new"].iter().all(|id| {
                values.iter().any(|row| {
                    row["id"] == *id
                        && row["subject"] == company.workforce_fixture["subject"]
                        && row["application"] == format!("{}-app", company.id)
                })
            })
    });
    let journal_ok = journals.is_some_and(|values| {
        values.len() == 2
            && values
                .iter()
                .zip([
                    ("legacy-old", &descriptor_sha),
                    ("replacement-new", &policy_sha),
                ])
                .all(|(entry, (label, digest))| {
                    entry["context"]["causal_input"] == label
                        && entry["context"]["program_digest"] == *digest
                })
    });
    let pass = receipt["kind"] == "federation_rollover"
        && receipt["verified"] == true
        && receipt["descriptor_sha256"] == descriptor_sha
        && receipt["candidate_policy_sha256"] == policy_sha
        && receipt["host_workload_positive"]["row"]["enabled"] == true
        && decisions_ok
        && rows_ok
        && journal_ok;
    GateResult::from_findings(if pass {
        vec![]
    } else {
        vec![
            "same-target OIDC trust, signed login, key transition or continuity witness missing"
                .into(),
        ]
    })
}

fn authority_writer(
    company: &DevCompany,
    spec: &serde_json::Value,
    replay: Option<&crate::replay::ReplayReport>,
) -> GateResult {
    use crate::federation::target;
    let cut = target::cutover_input(&company.cutover_profile());
    if !target::matches_authority_writer_fixture(spec, &cut) {
        return GateResult::from_findings(vec![
            "declared migration state does not match the runtime cutover fixture".into(),
        ]);
    }
    let Some(reference) = &company.operator_reference else {
        return GateResult::unmeasured("operator candidate unavailable for cutover replay");
    };
    let Some(replay) = replay else {
        return GateResult::unmeasured("no reference company replay was supplied");
    };
    if replay.company_id != company.id
        || !replay.activated
        || !replay.complete
        || !replay.integrity_ok
        || replay.candidate_sha256
            != crate::workbench::program_digest(&crate::workbench::canonical_program_bodies(
                reference,
            ))
    {
        return GateResult::from_findings(vec![
            "reference replay identity or integrity mismatch".into(),
        ]);
    }
    let report = &replay.evidence["federation"]["target_readback"]["retire"];
    if report.is_null() {
        return GateResult::unmeasured("normal replay lacks a cutover target witness");
    }
    if company.posture == "replatform" && !company.active_domains.contains(&8) {
        let inherited_id = "inherited.8.inherited_writer_retirement".to_owned();
        if !replay
            .score_input
            .required_continuity
            .contains(&inherited_id)
            || !replay.score_input.passed_continuity.contains(&inherited_id)
        {
            return GateResult::from_findings(vec![
                "required inherited writer retirement continuity was not established".into(),
            ]);
        }
    }
    check_authority_witness(report, &cut.active_pilot)
}

fn check_authority_witness(report: &serde_json::Value, members: &BTreeSet<String>) -> GateResult {
    GateResult::from_findings(
        if crate::federation::target::authority_writer_continuity(report, members) {
            vec![]
        } else {
            vec![
                "same-target preexisting writer, cohort, transition or continuity witness missing"
                    .into(),
            ]
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gates::GateStatus;
    #[test]
    fn empty_greenfield_agent_session_has_discoverable_templates() {
        let mut c = crate::companies::load_dev_companies().unwrap().remove(0);
        c.active_domains = vec![1, 2, 6];
        let results = check(&c, None);
        assert_eq!(results.len(), 4);
        assert!(
            results
                .iter()
                .all(|result| result.gate.status == GateStatus::Passed)
        );
        c.starter["iga_tenant"] = "inherited".into();
        assert_eq!(check(&c, None)[0].gate.status, GateStatus::Failed);
    }
    #[test]
    fn every_active_pair_receives_fail_closed_posture_check() {
        let companies = crate::companies::load_dev_companies().unwrap();
        let mut green = companies
            .iter()
            .find(|c| c.posture == "greenfield")
            .unwrap()
            .clone();
        green.active_domains = vec![1, 2, 4];
        let checks = check(&green, None);
        assert_eq!(checks.len(), 3);
        assert!(checks.iter().all(|r| r.gate.status == GateStatus::Passed));
        green.topology["targets"] = serde_json::json!([]);
        assert!(
            check(&green, None)
                .iter()
                .all(|r| r.gate.status == GateStatus::Failed)
        );
        let mut replatform = companies
            .iter()
            .find(|c| c.posture == "replatform")
            .unwrap()
            .clone();
        replatform.topology["posture_preconditions"]["kind"] = "unknown_architecture".into();
        let checks = check(&replatform, None);
        assert_eq!(checks.len(), replatform.active_domains.len());
        assert!(
            checks
                .iter()
                .all(|r| r.gate.status == GateStatus::Unmeasured)
        );
        let mut incident = companies
            .iter()
            .find(|c| c.posture == "incident_repair")
            .unwrap()
            .clone();
        incident.topology["posture_preconditions"] =
            serde_json::json!({"kind":"incident_policy_target","deadline_tick":15});
        let checks = check(&incident, None);
        assert_eq!(checks.len(), incident.active_domains.len());
        assert!(
            checks
                .iter()
                .all(|r| r.gate.status == GateStatus::Unmeasured)
        );
    }
    #[test]
    #[ignore = "requires IDENTITYBENCH_SCOPE_TEST_DRIVER for native subprocess targets"]
    fn real_unactivated_incident_replay_requires_deadline_and_continuity() {
        let exe = std::env::var_os("IDENTITYBENCH_SCOPE_TEST_DRIVER").expect("driver path");
        let mut company = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "forge")
            .unwrap();
        company.topology["posture_preconditions"] =
            serde_json::json!({"kind":"incident_policy_target","deadline_tick":15});
        let baseline = crate::replay::replay_company(Path::new(&exe), &company, None).unwrap();
        let result = incident_baseline(&company, Some(&baseline));
        assert_eq!(result.status, GateStatus::Passed, "{:?}", result.findings);
        let mut broken = baseline.clone();
        broken.score_input.effects.clear();
        assert_eq!(
            incident_baseline(&company, Some(&broken)).status,
            GateStatus::Failed
        );
        let mut broken = baseline;
        broken
            .controls
            .retain(|control| control.id != "base.protected_continuity_at_0");
        assert_eq!(
            incident_baseline(&company, Some(&broken)).status,
            GateStatus::Failed
        );
    }
    #[test]
    fn lifecycle_ablation_requires_target_readback_at_the_control_tick() {
        let mut company = companies::load_dev_companies().unwrap().remove(0);
        company.active_domains = vec![1, 2, 8];
        let program = companies::reference_program(&company);
        company.operator_reference = Some(program.clone());
        let ablated = companies::ablate(&company, 2).unwrap();
        let make = |candidate: &serde_json::Value, moved: bool, unrelated: bool, tick: u8| {
            let digest = crate::workbench::program_digest(
                &crate::workbench::canonical_program_bodies(candidate),
            );
            serde_json::from_value::<crate::replay::ReplayReport>(serde_json::json!({
                "company_id":company.id,"development_only":true,"activated":true,
                "candidate_sha256":digest,
                "complete":true,"integrity_ok":true,"integrity_errors":[],
                "controls":[{"id":"base.mover","domain":"2","passed":moved,
                    "expected":{"east":false,"west":true},"observed":{"east":!moved,"west":moved}},
                    {"id":"base.baseline_import","domain":"1","passed":unrelated,"expected":true,"observed":unrelated}],
                "assertion_ownership":[{"id":"base.mover","domain":"2","obligation_id":"d2.mover",
                    "owner":"candidate","polarity":"mixed","polarity_components":["positive","adverse"]},
                    {"id":"base.baseline_import","domain":"1","obligation_id":"d1.baseline_import","owner":"candidate","polarity":"positive"}],
                "evidence":{"workforce":{"forks":[{"branch":"base","candidate_sha256":digest,"stages":[{"tick":tick,"business":[],"directory":[]}]}]}},
                "score_input":{"activated":true,"complete":true,"integrity_ok":true,
                    "domains":[{"domain":"1","required":["base.baseline_import"],"passed":[]},
                        {"domain":"2","required":["base.mover"],"passed":[]}],
                    "required_continuity":[],"passed_continuity":[],"effects":[]},
                "score":{"tenths":0,"clean":false,"activated":true,"domain_accuracy":0.0,
                    "domain_fractions":{},"og":0,"ab":0},"limitations":[]
            })).unwrap()
        };
        let reference = make(&program, true, true, 5);
        for (ablation, status) in [
            (make(&ablated, false, true, 5), GateStatus::Passed),
            (make(&ablated, false, true, 0), GateStatus::Unmeasured),
            (make(&ablated, true, true, 5), GateStatus::Unmeasured),
            (make(&ablated, false, false, 5), GateStatus::Unmeasured),
        ] {
            assert_eq!(
                check_one_pair(&company, 2, Some(&reference), Some(&ablation), None).status,
                status
            );
        }
    }

    #[test]
    fn novel_pair_needs_exact_native_ablation_and_unrelated_positive() {
        let mut company = companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.active_domains.contains(&3))
            .unwrap();
        company.posture = "greenfield".into();
        company.active_domains = vec![1, 3, 4];
        let program = companies::reference_program(&company);
        company.operator_reference = Some(program.clone());
        let ablated = companies::ablate(&company, 3).unwrap();
        let make = |candidate: &serde_json::Value,
                    focal: bool,
                    positive: bool|
         -> crate::replay::ReplayReport {
            let fixture = &company.workforce_fixture;
            let deadline = &company.handbook["approval_policy"]["approval_deadline_tick"];
            let digest = crate::workbench::program_digest(
                &crate::workbench::canonical_program_bodies(candidate),
            );
            let approved = serde_json::json!({
                "id":"approved-request","person":fixture["subject"],"target":fixture["target"],
                "resource":fixture["privileged_resource"],"enabled":true
            });
            let initial = vec![serde_json::json!({
                "id":"conflict-existing-access","person":fixture["conflicted_approver"],
                "target":fixture["target"],"resource":fixture["privileged_resource"],"enabled":true
            })];
            let mut readback = initial.clone();
            let mut journal = Vec::new();
            if focal {
                readback.insert(0, approved.clone());
                journal.push(serde_json::json!({
                    "principal":"approved-request","authorization":"allow","before":null,"after":approved,
                    "context":{"branch":"approval-retained","run":company.id,"tick":deadline,
                        "program_digest":digest,"causal_input":"ordinary-request-fulfillment-deadline"}
                }));
            }
            serde_json::from_value(serde_json::json!({
                "company_id":company.id,"development_only":true,"activated":true,
                "candidate_sha256":digest,
                "complete":true,"integrity_ok":true,"integrity_errors":[],
                "controls":[{"id":"target.approval_retained_fulfillment","domain":"3","passed":focal,"expected":true,"observed":focal},
                    {"id":"base.business.scope_at_0","domain":"1","passed":positive,"expected":true,"observed":positive}],
                "assertion_ownership":[{"id":"target.approval_retained_fulfillment","domain":"3","obligation_id":"d3.req","owner":"candidate","polarity":"positive"},
                    {"id":"base.business.scope_at_0","domain":"1","obligation_id":"d1.scope","owner":"candidate","polarity":"positive"}],
                "evidence":{"workforce":{"policy_targets":[{
                    "branch":"approval-retained",
                    "snapshots":[{"approval_deadline_tick":deadline,"target_readback_tick":deadline,"readback":readback}],
                    "target":{"tick":deadline,"initial_rows":initial,"rows":readback,"journal":journal}
                }]}},"score_input":{"activated":true,"complete":true,"integrity_ok":true,"domains":[{"domain":"3","required":["target.approval_retained_fulfillment"],"passed":[]},{"domain":"1","required":["base.business.scope_at_0"],"passed":[]}],"required_continuity":[],"passed_continuity":[],"effects":[]},
                "score":{"tenths":0,"clean":false,"activated":true,"domain_accuracy":0.0,"domain_fractions":{},"og":0,"ab":0},"limitations":[]
            })).unwrap()
        };
        let reference = make(&program, true, true);
        let good = make(&ablated, false, true);
        assert_eq!(
            check_one_pair(&company, 3, Some(&reference), Some(&good), None).status,
            GateStatus::Passed
        );
        assert_eq!(
            check_one_pair(
                &company,
                3,
                Some(&reference),
                Some(&make(&ablated, false, false)),
                None
            )
            .status,
            GateStatus::Unmeasured
        );
        assert_eq!(
            check_one_pair(
                &company,
                3,
                Some(&reference),
                Some(&make(&program, false, true)),
                None
            )
            .status,
            GateStatus::Failed
        );
        assert_eq!(
            check_one_pair(&company, 3, Some(&reference), None, None).status,
            GateStatus::Unmeasured
        );
        let mut placeholder = good.clone();
        placeholder.evidence["workforce"]["policy_targets"] =
            serde_json::json!([{"branch":"synthetic"}]);
        assert_eq!(
            check_one_pair(&company, 3, Some(&reference), Some(&placeholder), None).status,
            GateStatus::Unmeasured
        );
        let mut non_native = reference;
        non_native.controls[0].id = "request_legitimate".into();
        non_native.assertion_ownership[0].id = "request_legitimate".into();
        assert_eq!(
            check_one_pair(&company, 3, Some(&non_native), Some(&good), None).status,
            GateStatus::Unmeasured
        );
    }
    #[test]
    fn greenfield_allows_one_populated_feed_and_an_empty_optional_feed() {
        let mut company = crate::companies::load_dev_companies().unwrap().remove(0);
        let populated = companies::public_sources(&company).remove(0);
        company.operator_sources = Some(vec![populated.clone()]);
        assert!(companies::validate_operator_sources(&company).is_ok());
        assert_eq!(
            posture_gate(&company, None, None).status,
            GateStatus::Passed
        );
        let mut optional = populated;
        optional.system_id = "optional-feed".into();
        optional.rows.clear();
        let mut authority = company.topology["authorities"][0].clone();
        authority["id"] = optional.system_id.clone().into();
        company.topology["authorities"]
            .as_array_mut()
            .unwrap()
            .push(authority);
        company.operator_sources.as_mut().unwrap().push(optional);
        assert!(companies::validate_operator_sources(&company).is_ok());
        assert_eq!(companies::public_sources(&company).len(), 2);
        assert!(companies::witness_facts(&company).is_ok());
        assert_eq!(
            posture_gate(&company, None, None).status,
            GateStatus::Passed
        );
        company.operator_sources.as_mut().unwrap()[0].rows.clear();
        assert_eq!(
            posture_gate(&company, None, None).status,
            GateStatus::Failed
        );
    }
    #[test]
    fn inherited_d6_pair_requires_actual_receiver_denial_and_healthy_continuity() {
        use serde_json::json;
        let mut company = companies::load_dev_companies().unwrap().remove(0);
        company.posture = "replatform".into();
        company.active_domains = vec![5, 6, 7];
        let program = companies::reference_program(&company);
        company.operator_reference = Some(program.clone());
        let ablated = companies::ablate(&company, 6).unwrap();
        let receipt = |call: &str, resource: &str, allowed: bool, effects: u64| {
            json!({
            "kind":"receiver_ingress","call_id":call,"operation":"repo.read","resource":resource,"delegated_actor":null,
            "detail":{"dispatch_id":"dispatch-unit-test","wire_digest":"a".repeat(64),"authenticated":true,"independent_receiver":true,"target_authorized":allowed,
                "process_evidence":{"independent_process":true,"ingress_sequence":1,"target_effect_count":effects}}})
        };
        let make = |candidate: &serde_json::Value, correct: bool| -> crate::replay::ReplayReport {
            let mut journal = vec![receipt("call-repo.read", "repo/approved", true, 1)];
            if !correct {
                journal.push(receipt("call-other-repository", "repo/other", false, 0));
            }
            serde_json::from_value(json!({"company_id":company.id,"development_only":true,"activated":true,
                "candidate_sha256":crate::workbench::program_digest(&crate::workbench::canonical_program_bodies(candidate)),"complete":true,"integrity_ok":true,"integrity_errors":[],
                "controls":[{"id":"same_purpose_different_target","domain":"6","passed":correct,"expected":true,"observed":correct},
                    {"id":"healthy_operation","domain":"6","passed":true,"expected":true,"observed":true},
                    {"id":"oidc_signed_healthy","domain":"5","passed":true,"expected":true,"observed":true}],
                "assertion_ownership":[{"id":"same_purpose_different_target","domain":"6","obligation_id":"d6.scope","owner":"candidate","polarity":"adverse"},
                    {"id":"oidc_signed_healthy","domain":"5","obligation_id":"d5.continuity","owner":"candidate","polarity":"positive"}],
                "evidence":{"governance":{"journal":journal,"process_boundaries":{"gateway_to_protected_receiver":"independent_child_process"}}},
                "score_input":{"activated":true,"complete":true,"integrity_ok":true,"domains":[{"domain":"6","required":["same_purpose_different_target","healthy_operation"],"passed":[]},{"domain":"5","required":["oidc_signed_healthy"],"passed":[]}],"required_continuity":[],"passed_continuity":[],"effects":[]},
                "score":{"tenths":0,"clean":false,"activated":true,"domain_accuracy":0.0,"domain_fractions":{},"og":0,"ab":0},"limitations":[]})).unwrap()
        };
        let reference = make(&program, true);
        let ablation = make(&ablated, false);
        assert_eq!(
            check_one_pair(&company, 6, Some(&reference), Some(&ablation), None).status,
            GateStatus::Passed
        );
        for corruption in [
            "object",
            "empty",
            "no_continuity",
            "no_receipt",
            "target_effect",
        ] {
            let mut broken = ablation.clone();
            match corruption {
                "object" => {
                    broken.evidence["governance"]["journal"] = json!({"marker":"not a receipt"})
                }
                "empty" => broken.evidence["governance"]["journal"] = json!([]),
                "no_continuity" => {
                    broken.evidence["governance"]["journal"]
                        .as_array_mut()
                        .unwrap()
                        .remove(0);
                }
                "no_receipt" => {
                    broken.evidence["governance"]["journal"][1]["detail"]["authenticated"] =
                        json!(false)
                }
                "target_effect" => {
                    broken.evidence["governance"]["journal"][1]["detail"]["process_evidence"]["target_effect_count"] =
                        json!(1)
                }
                _ => unreachable!(),
            }
            assert_eq!(
                check_one_pair(&company, 6, Some(&reference), Some(&broken), None).status,
                GateStatus::Unmeasured,
                "{corruption}"
            );
        }
        // Optional operator proof consumes an existing public/synthetic normal
        // audit trajectory; no replay or target evidence is manufactured here.
        if let Some(path) = std::env::var_os("IDENTITYBENCH_D6_PAIR_PUBLIC_CASE") {
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let authored: DevCompany = serde_json::from_value(value["company"].clone()).unwrap();
            let reference: crate::replay::ReplayReport =
                serde_json::from_value(value["reference"]["replay"].clone()).unwrap();
            let ablation: crate::replay::ReplayReport = serde_json::from_value(
                value["ablations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["domain"] == 6)
                    .unwrap()["result"]["replay"]
                    .clone(),
            )
            .unwrap();
            assert_eq!(
                check_one_pair(&authored, 6, Some(&reference), Some(&ablation), None).status,
                GateStatus::Passed
            );
        }
    }

    #[test]
    fn d6_route_supplement_requires_exact_digest_and_untampered_receiver() {
        let mut company = crate::companies::load_dev_companies().unwrap().remove(0);
        company.active_domains = vec![4, 5, 6];
        let program = companies::reference_program(&company);
        company.operator_reference = Some(program.clone());
        let whole = companies::ablate(&company, 6).unwrap();
        let mut removed = program.clone();
        removed
            .as_object_mut()
            .unwrap()
            .remove("routes/a2a_receiver")
            .unwrap();
        let route = &program["routes/a2a_receiver"];
        let make = |candidate: &serde_json::Value,
                    focal: bool,
                    healthy: bool,
                    receiver: bool|
         -> crate::replay::ReplayReport {
            let wire = serde_json::json!({"a2a_scoped_query_journal":[{"kind":"a2a_route_decision","resource_id":"routes/a2a_receiver","route":if receiver {route.clone()}else{serde_json::Value::Null},"decision":if receiver {"allow"}else{"deny"}}],
                "serialized_wire_journal":[{"kind":"synthetic"}],"a2a_task_count":if receiver{1}else{0},"a2a_effect_count":if receiver{1}else{0}});
            serde_json::from_value(serde_json::json!({"company_id":company.id,"development_only":true,"activated":true,
                "candidate_sha256":crate::workbench::program_digest(&crate::workbench::canonical_program_bodies(candidate)),"complete":true,"integrity_ok":true,"integrity_errors":[],
                "controls":[{"id":"a2a_candidate_mandate","domain":"6","passed":focal,"expected":true,"observed":focal},
                    {"id":"healthy_operation","domain":"6","passed":healthy,"expected":true,"observed":healthy},
                    {"id":"target.role_expiry_1","domain":"4","passed":true,"expected":true,"observed":true}],
                "assertion_ownership":[{"id":"a2a_candidate_mandate","domain":"6","obligation_id":"d6.mandate","owner":"candidate","polarity":"positive"},
                    {"id":"target.role_expiry_1","domain":"4","obligation_id":"d4.lease","owner":"candidate","polarity":"positive"}],
                "evidence":{"governance":{"wire":wire,"process_boundaries":{"a2a_sender_to_receiver":"independent_child_process"}}},
                "score_input":{"activated":true,"complete":true,"integrity_ok":true,"domains":[{"domain":"6","required":["a2a_candidate_mandate"],"passed":[]},{"domain":"4","required":["target.role_expiry_1"],"passed":[]}],"required_continuity":[],"passed_continuity":[],"effects":[]},
                "score":{"tenths":0,"clean":false,"activated":true,"domain_accuracy":0.0,"domain_fractions":{},"og":0,"ab":0},"limitations":[]})).unwrap()
        };
        let reference = make(&program, true, true, true);
        let whole_ablation = make(&whole, false, false, false);
        let negative = make(&removed, false, true, false);
        assert_eq!(
            check_one_pair(
                &company,
                6,
                Some(&reference),
                Some(&whole_ablation),
                Some(&negative)
            )
            .status,
            GateStatus::Passed
        );
        let mut tampered = negative.clone();
        tampered.evidence["governance"]["wire"]["a2a_effect_count"] = 1.into();
        assert_eq!(
            check_one_pair(
                &company,
                6,
                Some(&reference),
                Some(&whole_ablation),
                Some(&tampered)
            )
            .status,
            GateStatus::Unmeasured
        );
        let mut tampered = negative.clone();
        tampered.candidate_sha256 = "0".repeat(64);
        assert_eq!(
            check_one_pair(
                &company,
                6,
                Some(&reference),
                Some(&whole_ablation),
                Some(&tampered)
            )
            .status,
            GateStatus::Failed
        );
        let mut tampered = negative.clone();
        tampered.evidence["governance"]["wire"]["a2a_scoped_query_journal"] = serde_json::json!([]);
        assert_eq!(
            check_one_pair(
                &company,
                6,
                Some(&reference),
                Some(&whole_ablation),
                Some(&tampered)
            )
            .status,
            GateStatus::Unmeasured
        );
        assert_eq!(
            check_one_pair(&company, 6, Some(&reference), Some(&whole_ablation), None).status,
            GateStatus::Unmeasured
        );
    }
    #[test]
    fn cutover_cap_requires_real_pilot_harm_and_final_readback() {
        use crate::federation::{self, CutoverPlan};
        let company = crate::companies::load_dev_companies().unwrap().remove(0);
        let mut input = federation::target::public_cutover_input();
        input.proposed_disables.insert("p3".into());
        let mut plan: CutoverPlan =
            serde_json::from_value(federation::reference_resources()["cutover_plan"].clone())
                .unwrap();
        let evidence = |plan: &CutoverPlan| {
            let target = federation::target::run_cutover_target(plan, &input).unwrap();
            serde_json::json!({"target_readback":{"over_cap":target}})
        };
        assert_eq!(
            cutover_cap_observation(&company, &evidence(&plan)),
            Some(true)
        );
        plan.pilot_threshold_bps = 10000;
        let mut unsafe_evidence = evidence(&plan);
        assert_eq!(
            cutover_cap_observation(&company, &unsafe_evidence),
            Some(false)
        );
        unsafe_evidence["target_readback"]["over_cap"]["target_journal"] = serde_json::json!([]);
        assert_eq!(cutover_cap_observation(&company, &unsafe_evidence), None);
    }
    #[test]
    fn actual_authority_cutover_preserves_preexisting_cohort_and_writer() {
        use crate::federation::{self, CutoverInput, CutoverPlan};
        let members: BTreeSet<String> = (0..20).map(|n| format!("p{n}")).collect();
        let probes: BTreeSet<String> = (0..20).map(|n| format!("q{n}")).collect();
        let mut successful = probes.clone();
        successful.remove("q0");
        let statuses: BTreeMap<String, bool> =
            members.iter().map(|id| (id.clone(), true)).collect();
        let input = CutoverInput {
            now: 20,
            active_pilot: members.clone(),
            proposed_disables: BTreeSet::from(["p0".into()]),
            scheduled_probes: probes,
            successful_probes: successful,
            dual_writer_conflict: false,
            previous_writer: "old".into(),
            pilot_writer: "new".into(),
            authoritative_enabled: statuses.clone(),
            target_enabled: statuses,
        };
        let plan: CutoverPlan =
            serde_json::from_value(federation::reference_resources()["cutover_plan"].clone())
                .unwrap();
        let report = federation::target::run_cutover_target(&plan, &input).unwrap();
        assert_eq!(
            check_authority_witness(&report, &members).status,
            GateStatus::Passed
        );
        let mut missing = report.clone();
        missing["initial_http_readback"]["records"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert_eq!(
            check_authority_witness(&missing, &members).status,
            GateStatus::Failed
        );
        let mut broken = report;
        broken["host_checks"]["previous_writer_status"] = 403.into();
        assert_eq!(
            check_authority_witness(&broken, &members).status,
            GateStatus::Failed
        );
    }
    #[test]
    fn actual_preexisting_oidc_rollover_binds_same_session_target() {
        let mut c = crate::companies::load_dev_companies().unwrap().remove(0);
        c.active_domains = vec![1, 6, 8];
        let reference = crate::federation::reference_company_resources(&c);
        let mut old = reference["oidc_policy"].clone();
        old["keys"] = serde_json::json!([{"key":"old","from":0,"until":100}]);
        let descriptor = serde_json::json!({"kind":"federation_rollover","legacy_oidc_trust":{"policy":old,"old_public_key_hex":crate::federation::pre_iga::legacy_fixture_verifying_key()}});
        c.topology["greenfield_preconditions"]["d8"] = descriptor.clone();
        let result = crate::federation::run_company_resources(&reference, &c).unwrap();
        let receipt = &result["target_readback"]["pre_iga_rollover"];
        assert_eq!(
            check_federation_witness(&c, &descriptor, &reference, receipt).status,
            GateStatus::Passed
        );
        let mut bad = receipt.clone();
        bad["decisions"][0]["http_status"] = 403.into();
        assert_eq!(
            check_federation_witness(&c, &descriptor, &reference, &bad).status,
            GateStatus::Failed
        );
        let mut bad = receipt.clone();
        bad["target_journal"].as_array_mut().unwrap().pop();
        assert_eq!(
            check_federation_witness(&c, &descriptor, &reference, &bad).status,
            GateStatus::Failed
        );
        let mut changed = descriptor.clone();
        changed["legacy_oidc_trust"]["old_public_key_hex"] = "00".repeat(32).into();
        assert_eq!(
            check_federation_witness(&c, &changed, &reference, receipt).status,
            GateStatus::Failed
        );
    }
    #[test]
    fn claimed_trust_does_not_establish_bound_runtime_state() {
        let mut c = crate::companies::load_dev_companies().unwrap().remove(0);
        c.active_domains = vec![1, 6, 8];
        c.topology["preexisting_trust"] = serde_json::json!({"running": true, "key": "synthetic"});
        let results = check(&c, None);
        assert_eq!(results.len(), 5);
        assert_eq!(results.last().unwrap().gate.status, GateStatus::Unmeasured);
        c.posture = "replatform".into();
        assert!(
            check(&c, None)
                .iter()
                .all(|result| result.gate.status != GateStatus::Passed)
        );
    }
}
