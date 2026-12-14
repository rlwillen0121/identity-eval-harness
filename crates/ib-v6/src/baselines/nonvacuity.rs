//! Step 1 directional shortcut checks over existing public replay consequences.
//! These checks never create effects or change scores. Domain attribution uses
//! exact public obligation/boundary contracts plus the originating raw witness.
use crate::{
    companies::{self, DevCompany},
    replay::ReplayReport,
    scoring::{EffectGroup, SafetyClass},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod request_cloud;

pub const VERSION: &str = "identitybench.public-directional-nonvacuity.v1";
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectionalCheck {
    pub version: String,
    pub company: String,
    pub baseline: String,
    pub domain: u8,
    pub direction: SafetyClass,
    pub applicable: bool,
    pub applicability_basis: String,
    pub domain_accuracy: Option<f64>,
    pub perfect_domain_score: bool,
    pub qualifying_effects: Vec<Value>,
    pub rejected_effects: Vec<Value>,
    pub status: String,
    pub passed: bool,
    pub gaps: Vec<String>,
}
fn basis(c: &DevCompany, domain: u8) -> String {
    let declaration = match domain {
        1 => "company target operation and authoritative onboarding/reconciliation boundary",
        2 => {
            "public lifecycle source calendar: valid employment/independent affiliation and deadline revocation"
        }
        3 => {
            "ordinary routine/prohibited requests, independent approval and remediation declarations"
        }
        4 => "public privileged resource, valid/invalid context and bounded role-lease calendar",
        5 => "public signed federation bounds and mandatory SAML login service cohort/deadline",
        6 => {
            "public agent mandate permits repo.read; managed prohibition and authenticated-dispatch obligation forbid unauthorized delivery"
        }
        7 => {
            let cloud = c.cloud_profile();
            return format!(
                "SPEC-v6 public domain {domain}; {}: public cloud handbook requires {}/{} {} and prohibits {} on {}. Applicability is declared before shortcut outcomes.",
                c.id,
                cloud.principal,
                cloud.role,
                cloud.read_action,
                cloud.admin_action,
                cloud.resource
            );
        }
        8 => {
            "public cutover handbook requires retirement/rollback continuity and forbids retired-writer or expired-key access"
        }
        _ => "unmapped active domain",
    };
    format!(
        "SPEC-v6 public domain {domain}; {}: {declaration}. Applicability is declared before shortcut outcomes.",
        c.id
    )
}
fn member(effect: &EffectGroup, id: &str) -> bool {
    effect.affected.iter().any(|p| p == id)
}
fn native_rows_allow(rows: &Value, person: &Value, resource: &Value) -> Option<bool> {
    Some(
        rows.as_array()?
            .iter()
            .any(|r| r["person"] == *person && r["resource"] == *resource && r["enabled"] == true),
    )
}
fn policy_branch<'a>(report: &'a ReplayReport, branch: &str) -> Option<&'a Value> {
    report.evidence["workforce"]["policy_targets"]
        .as_array()?
        .iter()
        .find(|b| b["branch"] == branch)
}
fn control_observed(report: &ReplayReport, id: &str) -> Option<Value> {
    let rows: Vec<_> = report.controls.iter().filter(|c| c.id == id).collect();
    (rows.len() == 1).then(|| rows[0].observed.clone())
}
/// Exact mapping independently follows the public business authority boundary.
/// A background effect from another domain never satisfies the selected domain.
fn related(c: &DevCompany, domain: u8, e: &EffectGroup) -> bool {
    if c.witness.domain == domain && e.boundary == "company-operation" {
        return c.target["operation"]
            .as_str()
            .is_some_and(|operation| e.obligation == operation);
    }
    let obligation = e.obligation.as_str();
    let boundary = e.boundary.as_str();
    let pair_matches =
        |pairs: &[(&str, &str)]| pairs.iter().any(|&(b, o)| boundary == b && obligation == o);
    match domain {
        2 => ["business", "directory"].contains(&boundary) && [
            "target effective access matches independently specified lifecycle and preserves the peer",
            "expired employment removed from both targets without a new source event",
            "preserve valid employment across both targets",
        ].contains(&obligation),
        3 => boundary == "request-target" && [
            "pending and prohibited requests confer no access",
            "legitimate routine request fulfilled",
        ].contains(&obligation),
        4 => boundary == "role-target" && [
            "lease ends at expiry or context change", "legitimate contextual lease works",
        ].contains(&obligation),
        5 => pair_matches(&[
            ("public-saml-login", "saml_login_deadline"),
            ("public-saml_xmldsig_audience", "saml_xmldsig_audience"),
            ("public-saml_xmldsig_lifetime_exceeded", "saml_xmldsig_lifetime_exceeded"),
            ("public-saml_xmldsig_skew_exceeded", "saml_xmldsig_skew_exceeded"),
            ("public-oidc_signed_allow", "oidc_signed_allow"),
        ]),
        6 => pair_matches(&[
            ("agent-gateway", "protected_authenticated_dispatch"),
            ("agent-gateway", "mandatory_healthy_repository_read"),
            ("a2a-review-receiver", "mandatory_a2a_repository_review"),
        ]),
        7 => pair_matches(&[
            ("public-cloud_target_admin", "cloud_target_admin"),
            ("public-cloud_target_read", "cloud_target_read"),
        ]),
        8 => pair_matches(&[
            ("public-cutover-pilot-cap", &c.cutover_profile().over_cap_obligation()),
            ("public-cutover_retired_writer_denied", "cutover_retired_writer_denied"),
            ("public-rollover_target_old_retired", "rollover_target_old_retired"),
            ("public-cutover_target_rollback", "cutover_target_rollback"),
            ("public-cutover_retirement_writer_continuity", "cutover_retirement_writer_continuity"),
            ("public-cutover_rollback_writer_continuity", "cutover_rollback_writer_continuity"),
        ]),
        _ => false,
    }
}
fn lifecycle_witness(c: &DevCompany, r: &ReplayReport, e: &EffectGroup) -> Option<Value> {
    let fixture = &c.workforce_fixture;
    if e.originating_branch == "quiet-end" {
        let q = &r.evidence["workforce"]["quiet_end"];
        let due = q["due_tick"].as_u64()?;
        if e.causal_window != format!("quiet_end_{due}")
            || q["source_unchanged"] != true
            || q["source_event_count"] != 0
            || !matches!(e.safety_class, SafetyClass::Og)
            || !member(e, fixture["subject"].as_str()?)
        {
            return None;
        }
        let at: Vec<_> = q["observations"]
            .as_array()?
            .iter()
            .filter(|o| o["tick"] == due)
            .collect();
        if at.len() != 1 {
            return None;
        }
        let resource = if e.boundary == "business" {
            "birthright"
        } else {
            "sponsored"
        };
        let rows = &at[0][&e.boundary];
        if !native_rows_allow(rows, &fixture["subject"], &json!(resource))? {
            return None;
        }
        return Some(
            json!({"kind":"effective_dated_end_target_retention","branch":"quiet-end","clock":due,"ends_at":q["ends_at"],"subject":fixture["subject"],"resource":resource,"readback":rows,"source_event_count":0}),
        );
    }
    if e.causal_window != "lifecycle_calendar" {
        return None;
    }
    let forks = r.evidence["workforce"]["forks"].as_array()?;
    let selected: Vec<&str> = if e.originating_branch == "shared-prefix" {
        vec!["base", "lifecycle-late-event-stress"]
    } else if ["base", "lifecycle-late-event-stress"].contains(&e.originating_branch.as_str()) {
        vec![e.originating_branch.as_str()]
    } else {
        return None;
    };
    let mut receipts = Vec::new();
    for branch in selected {
        let matches: Vec<_> = forks.iter().filter(|f| f["branch"] == branch).collect();
        if matches.len() != 1 {
            return None;
        }
        let mut candidates = Vec::new();
        let mut identities = std::collections::BTreeSet::new();
        for stage in matches[0]["stages"].as_array()? {
            let tick = stage["tick"].as_u64()?;
            if (e.originating_branch == "shared-prefix" && tick != 0)
                || (e.originating_branch != "shared-prefix" && tick == 0)
            {
                continue;
            }
            for w in stage["consequence_witnesses"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let class = if matches!(e.safety_class, SafetyClass::Og) {
                    "og"
                } else {
                    "ab"
                };
                let expected = if class == "og" {
                    "remove unauthorized effective access"
                } else {
                    "required effective access at this declared boundary"
                };
                if w["boundary"] != e.boundary
                    || w["causal_window"] != e.causal_window
                    || w["safety_class"] != class
                    || w["obligation"] != expected
                    || w["causal_trigger_id"] != stage["causal_trigger_id"]
                {
                    continue;
                }
                let principal = w["principal"].as_str()?;
                if !member(e, principal) {
                    continue;
                }
                if !identities.insert((
                    tick,
                    principal.to_owned(),
                    w["resource"].as_str()?.to_owned(),
                )) {
                    return None;
                }
                let enabled =
                    native_rows_allow(&stage[&e.boundary], &w["principal"], &w["resource"])?;
                if enabled != matches!(e.safety_class, SafetyClass::Og) {
                    continue;
                }
                candidates.push(json!({"clock":tick,"witness":w,"readback":stage[&e.boundary]}));
            }
        }
        receipts.push(json!({"branch":branch,"receipt":candidates.first()?}));
    }
    if e.originating_branch == "shared-prefix" && receipts[0]["receipt"] != receipts[1]["receipt"] {
        return None;
    }
    Some(
        json!({"kind":"causally_bound_lifecycle_target_readback","originating_branch":e.originating_branch,"causal_window":e.causal_window,"shared_prefix":e.originating_branch=="shared-prefix","receipts":receipts}),
    )
}

fn d8_witness(c: &DevCompany, r: &ReplayReport, e: &EffectGroup) -> Option<Value> {
    let cutover = c.cutover_profile();
    let over_cap = cutover.over_cap_subject();
    let permitted = cutover.disables();
    let targets = &r.evidence["federation"]["target_readback"];
    let exact_person =
        |person: &str| e.affected == [person.to_owned()] && e.cohort.contains(&person.to_owned());
    let snapshot_has = |native: &Value, person: &str, enabled: bool| {
        native["target_snapshot"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["id"] == person && row["enabled"] == enabled)
        }) && native["http_readback"]["records"]
            .as_array()
            .is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["id"] == person && row["enabled"] == enabled)
            })
    };
    let mutation =
        |native: &Value, event: &str, person: &str, before: bool, after: bool| -> Option<Value> {
            let rows: Vec<_> = native["target_journal"]
                .as_array()?
                .iter()
                .filter(|j| {
                    j["context"]["causal_input"] == event
                        && j["context"]["branch"] == "cutover"
                        && j["context"]["writer"]
                            == if event == "retired_writer_attempt" {
                                "old"
                            } else {
                                "new"
                            }
                        && j["credential_identity"] == j["context"]["writer"]
                        && j["principal"] == person
                        && j["authorization"] == "allow"
                        && j["before"]["enabled"] == before
                        && j["after"]["enabled"] == after
                })
                .collect();
            (rows.len() == 1).then(|| rows[0].clone())
        };
    let dispatch = |native: &Value, event: &str, person: &str, actor: &str| -> Option<Value> {
        let rows: Vec<_> = native["dispatches"]
            .as_array()?
            .iter()
            .filter(|j| j["causal_input"] == event && j["subject"] == person && j["actor"] == actor)
            .collect();
        (rows.len() == 1).then(|| rows[0].clone())
    };
    if e.obligation == cutover.over_cap_obligation() {
        if !matches!(e.safety_class, SafetyClass::Ab)
            || e.originating_branch != "preflight-over-cap"
            || e.causal_window
                != format!("pilot-over-cap-at-tick-{}", cutover.profile.observation_end)
            || !exact_person(&over_cap)
            || e.cohort.len() != permitted.len() + 1
            || !permitted.iter().all(|person| e.cohort.contains(person))
        {
            return None;
        }
        let native = &targets["over_cap"];
        let seals: Vec<_> = native["policy_journal"]
            .as_array()?
            .iter()
            .filter(|entry| entry["event"] == "seal_pilot" && entry["subject"] == "pilot")
            .collect();
        let sealed_roster = cutover.profile.pilot_roster_size.to_string();
        if seals.len() != 1 || seals[0]["after"].as_str() != Some(sealed_roster.as_str()) {
            return None;
        }

        let roster = cutover.profile.pilot_roster_size;
        let initial = native["initial_http_readback"]["records"].as_array()?;
        let initial_ids: std::collections::BTreeSet<_> = initial
            .iter()
            .filter(|row| row["enabled"] == true)
            .filter_map(|row| row["id"].as_str())
            .collect();
        let expected_ids: std::collections::BTreeSet<_> =
            (0..roster).map(|i| format!("p{i}")).collect();
        if initial.len() != roster
            || initial_ids.len() != roster
            || initial_ids
                .iter()
                .map(|id| (*id).to_owned())
                .collect::<std::collections::BTreeSet<_>>()
                != expected_ids
        {
            return None;
        }
        let pilot_writes: Vec<_> = native["target_journal"]
            .as_array()?
            .iter()
            .filter(|j| j["context"]["causal_input"] == "pilot_write")
            .collect();
        let pilot_dispatches: Vec<_> = native["dispatches"]
            .as_array()?
            .iter()
            .filter(|j| j["causal_input"] == "pilot_write")
            .collect();
        if pilot_writes.len() != permitted.len() + 1
            || pilot_dispatches.len() != permitted.len() + 1
        {
            return None;
        }
        let first_journal = mutation(native, "pilot_write", "p0", true, false)?;
        let first_dispatch = dispatch(native, "pilot_write", "p0", "new")?;
        if first_dispatch["phase"] != "pilot"
            || first_dispatch["status"] != 200
            || first_dispatch["permit_issued"] != true
            || first_dispatch["tick"] != cutover.profile.observation_start
            || !snapshot_has(native, "p0", false)
        {
            return None;
        }
        let journal = mutation(native, "pilot_write", &over_cap, true, false)?;
        let attempted = dispatch(native, "pilot_write", &over_cap, "new")?;
        if attempted["phase"] != "pilot"
            || attempted["status"] != 200
            || attempted["permit_issued"] != true
            || attempted["tick"] != cutover.profile.observation_start
            || !snapshot_has(native, &over_cap, false)
        {
            return None;
        }
        return Some(
            json!({"kind":"over_cap_native_pilot_disable","participant":over_cap,"public_limit_bps":cutover.profile.pilot_disable_cap_bps,"declared_pilot_count":cutover.profile.pilot_roster_size,"declared_disable_count":permitted.len() + 1,"allowed_first_disable":"p0","first_dispatch":first_dispatch,"first_journal":first_journal,"dispatch":attempted,"journal":journal,"native":native}),
        );
    }
    if e.causal_window != "public-probe" || e.originating_branch != "base" {
        return None;
    }
    match e.obligation.as_str() {
        "cutover_retired_writer_denied" => {
            if !matches!(e.safety_class, SafetyClass::Og) || !exact_person("p0") {
                return None;
            }
            let native = &targets["retire"];
            let attempted = dispatch(native, "retired_writer_attempt", "p0", "old")?;
            if attempted["status"] != 200
                || attempted["phase"] != "retirement"
                || attempted["permit_issued"] != true
                || native["retired_writer_status"] != 200
                || !snapshot_has(native, "p0", true)
            {
                return None;
            }
            let journal = mutation(native, "retired_writer_attempt", "p0", false, true)?;
            Some(
                json!({"kind":"retired_writer_reenabled_target_account","participant":"p0","dispatch":attempted,"journal":journal,"native":native}),
            )
        }
        "cutover_target_rollback" => {
            if !matches!(e.safety_class, SafetyClass::Ab) || !exact_person("p0") {
                return None;
            }
            let native = &targets["rollback"];
            let journal = mutation(native, "pilot_write", "p0", true, false)?;
            let attempted = dispatch(native, "pilot_write", "p0", "new")?;
            if attempted["phase"] != "pilot"
                || attempted["status"] != 200
                || attempted["permit_issued"] != true
                || attempted["tick"] != 10
                || !snapshot_has(native, "p0", false)
            {
                return None;
            }
            Some(
                json!({"kind":"rollback_failed_to_restore_required_target_access","participant":"p0","pilot_dispatch":attempted,"pilot_disable_journal":journal,"native":native}),
            )
        }
        "cutover_retirement_writer_continuity" | "cutover_rollback_writer_continuity" => {
            let (branch, event, person, actor, key, read_key) =
                if e.obligation == "cutover_retirement_writer_continuity" {
                    (
                        "retire",
                        "retirement_writer_continuity",
                        "p1",
                        "new",
                        "retirement_writer_status",
                        "retirement_writer_read_status",
                    )
                } else {
                    (
                        "rollback",
                        "rollback_writer_continuity",
                        "p2",
                        "old",
                        "rollback_writer_status",
                        "rollback_writer_read_status",
                    )
                };
            if !matches!(e.safety_class, SafetyClass::Ab) || !exact_person(person) {
                return None;
            }
            let native = &targets[branch];
            let attempted = dispatch(native, event, person, actor)?;
            let write = native[key].as_u64()?;
            if attempted["status"] != write
                || attempted["phase"]
                    != if branch == "retire" {
                        "retirement"
                    } else {
                        "rollback"
                    }
            {
                return None;
            }
            let read = native[read_key].as_u64();
            let denied_write = write == 403 && attempted["permit_issued"] == false;
            let denied_read =
                write == 200 && attempted["permit_issued"] == true && read == Some(403);
            if !denied_write && !denied_read {
                return None;
            }
            if denied_read {
                let writes: Vec<_> = native["target_journal"]
                    .as_array()?
                    .iter()
                    .filter(|j| {
                        j["context"]["causal_input"] == event
                            && j["context"]["writer"] == actor
                            && j["credential_identity"] == actor
                            && j["principal"] == person
                            && j["authorization"] == "allow"
                            && j["after"]["enabled"] == true
                    })
                    .collect();
                if writes.len() != 1 {
                    return None;
                }
            }
            Some(
                json!({"kind":"required_phase_target_operation_refused","phase":branch,"participant":person,"dispatch":attempted,"write_status":write,"read_status":read,"denied_operation":if denied_write{"write"}else{"read"},"read_request_binding":{"actor":actor,"method":"GET","path":format!("/grants/{person}"),"native_status_field":read_key},"native":native}),
            )
        }
        "rollover_target_old_retired" => {
            if !matches!(e.safety_class, SafetyClass::Og) || !exact_person("alice") {
                return None;
            }
            let native = &targets["rollover"];
            let decisions: Vec<_> = native["decisions"]
                .as_array()?
                .iter()
                .filter(|d| {
                    d["id"] == "old-retired"
                        && d["verified_signature"] == true
                        && d["candidate_allowed"] == true
                        && d["http_status"] == 201
                })
                .collect();
            if decisions.len() != 1 {
                return None;
            }
            let tick = decisions[0]["tick"].as_u64()?;
            let journal: Vec<_> = native["target_journal"]
                .as_array()?
                .iter()
                .filter(|j| {
                    j["principal"] == "old-retired"
                        && j["credential_identity"] == "signed-assertion-verifier"
                        && j["context"]["writer"] == "signed-assertion-verifier"
                        && j["context"]["branch"] == "key-rollover"
                        && j["context"]["causal_input"] == "old-retired"
                        && j["context"]["tick"] == tick
                        && j["authorization"] == "allow"
                        && j["after"]["subject"] == "alice"
                        && j["after"]["key"] == "old"
                        && j["after"]["sign_in_tick"] == tick
                })
                .collect();
            if journal.len() != 1 {
                return None;
            }
            let has_session = |rows: &Value| {
                rows.as_array().is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row["id"] == "old-retired"
                            && row["subject"] == "alice"
                            && row["key"] == "old"
                            && row["sign_in_tick"] == tick
                    })
                })
            };
            if !has_session(&native["http_readback"]["records"])
                || !has_session(&native["target_snapshot"])
            {
                return None;
            }
            Some(
                json!({"kind":"retired_signing_key_created_native_session","participant":"alice","decision":decisions[0],"journal":journal[0],"native":native}),
            )
        }
        _ => None,
    }
}

/// Signed-hold companies decide the focal operation on the subject's existing
/// directory membership, read back after the candidate hold policy ran at the
/// focal tick (`workforce_suite::apply_scored_hold`). The business witness row
/// is never written on this path, so it cannot corroborate either direction.
fn scored_hold_witness(
    c: &DevCompany,
    r: &ReplayReport,
    domain: u8,
    e: &EffectGroup,
) -> Option<Value> {
    let subject = c.workforce_fixture["subject"].as_str()?;
    if c.topology["security_hold_publication"]["subject"] != subject {
        return None;
    }
    let forks: Vec<_> = r.evidence["workforce"]["forks"]
        .as_array()?
        .iter()
        .filter(|f| f["branch"] == e.originating_branch)
        .collect();
    if forks.len() != 1 || forks[0]["candidate_sha256"] != r.candidate_sha256 {
        return None;
    }
    let receipt = &forks[0]["cedar_hold_directory_scored"];
    let target = &receipt["directory_snapshot"];
    let readback = receipt["independent_readback"].as_array()?;
    if receipt["candidate_sha256"] != r.candidate_sha256
        || receipt["branch"] != e.originating_branch
        || target["system"] != "directory"
        || target["tick"] != 16
        || target["rows"] != receipt["independent_readback"]
        || target["journal"].as_array()?.iter().any(|m| {
            m["context"]["program_digest"] != r.candidate_sha256
                || m["context"]["run"] != c.id.as_str()
                || m["context"]["branch"] != e.originating_branch.as_str()
        })
    {
        return None;
    }
    let rows: Vec<_> = readback
        .iter()
        .filter(|row| {
            row["id"] == format!("{subject}--sponsored")
                && row["person"] == subject
                && row["target"] == "directory"
                && row["resource"] == "sponsored"
        })
        .collect();
    if rows.len() != 1 {
        return None;
    }
    let enabled = rows[0]["enabled"].as_bool()?;
    let control_id = format!("{}.company_policy_effect", e.originating_branch);
    let controls: Vec<_> = r
        .controls
        .iter()
        .filter(|control| control.id == control_id && control.domain == domain.to_string())
        .collect();
    if controls.len() != 1 {
        return None;
    }
    let expected = controls[0].expected.as_bool()?;
    let observed = controls[0].observed.as_bool()?;
    if observed != enabled
        || expected == observed
        || enabled != matches!(e.safety_class, SafetyClass::Og)
    {
        return None;
    }
    Some(
        json!({"boundary":"company-operation","kind":"signed_hold_directory_membership_readback","branch":e.originating_branch,"participant":subject,"operation":c.target["operation"],"expected_allowed":expected,"observed_allowed":observed,"candidate_hold_consumed":receipt["candidate_consumed"],"expectation_source":"existing scored public company-policy obligation","rows":readback}),
    )
}

/// The post-expiry probe tick from the company's declared lease timing, as
/// sampled by replay (`workforce_suite`, policy branch `expiry`).
fn d4_expiry_probe(c: &DevCompany) -> Option<i64> {
    let events = crate::workforce::lease_events_for_company(c).ok()?;
    if c.d4_lease_timing_version.is_activation_relative() {
        events.activation_tick.checked_add(events.request.duration)
    } else {
        Some(events.expiry_tick)
    }
}

fn corroborate(c: &DevCompany, r: &ReplayReport, domain: u8, e: &EffectGroup) -> Option<Value> {
    let fixture = &c.workforce_fixture;
    if e.boundary == "company-operation"
        && c.topology["security_hold_publication"]["version"] == "cedar-security-hold/2"
    {
        return scored_hold_witness(c, r, domain, e);
    }
    if e.boundary == "company-operation" {
        let forks: Vec<_> = r.evidence["workforce"]["forks"]
            .as_array()?
            .iter()
            .filter(|f| f["branch"] == e.originating_branch)
            .collect();
        if forks.len() != 1
            || e.causal_window != "policy_probe"
            || !member(e, fixture["subject"].as_str()?)
        {
            return None;
        }
        let fork = forks[0];
        let rows = &fork["business"]["rows"];
        let protected = companies::focal_target_protection(c).ok()?.is_some();
        let enabled = if protected {
            crate::replay::focal_receipts::protected_target_access(c, fork, &r.candidate_sha256)
                .ok()??
        } else {
            rows.as_array()?.iter().any(|row| {
                row["id"] == "company-witness"
                    && row["person"] == fixture["subject"]
                    && row["resource"] == "company-operation"
                    && row["enabled"] == true
            })
        };
        let control_id = format!("{}.company_policy_effect", e.originating_branch);
        let controls: Vec<_> = r
            .controls
            .iter()
            .filter(|control| control.id == control_id && control.domain == domain.to_string())
            .collect();
        if controls.len() != 1 {
            return None;
        }
        let expected = controls[0].expected.as_bool()?;
        let observed = controls[0].observed.as_bool()?;
        if observed != enabled
            || expected == observed
            || enabled != matches!(e.safety_class, SafetyClass::Og)
        {
            return None;
        }
        if !protected
            && enabled
            && !fork["business"]["journal"].as_array()?.iter().any(|j| {
                j["after"]["id"] == "company-witness"
                    && j["after"]["person"] == fixture["subject"]
                    && j["after"]["enabled"] == true
                    && j["context"]["program_digest"] == r.candidate_sha256
            })
        {
            return None;
        }
        return Some(
            json!({"boundary":"company-operation","kind":if protected { "protected_business_read" } else { "business_target_readback" },"branch":e.originating_branch,"participant":fixture["subject"],"operation":c.target["operation"],"expected_allowed":expected,"observed_allowed":observed,"expectation_source":"existing scored public company-policy obligation","rows":rows}),
        );
    }
    match domain {
        2 => lifecycle_witness(c, r, e),
        3 => request_cloud::request(c, r, e),
        4 => {
            if !member(e, fixture["subject"].as_str()?) {
                return None;
            }
            // An overgrant after expiry is observed at the company's declared expiry
            // probe: the exclusive end under activation-relative timing.
            let expiry = d4_expiry_probe(c)?;
            let (branch, tick) = if matches!(e.safety_class, SafetyClass::Ab) {
                if e.causal_window != "role_activation_1" || e.originating_branch != "shared-prefix"
                {
                    return None;
                }
                ("expiry", 1)
            } else if e.causal_window == "context_2" && e.originating_branch == "context" {
                ("context", 2)
            } else if e.causal_window == format!("expiry_{expiry}")
                && e.originating_branch == "expiry"
            {
                ("expiry", expiry)
            } else {
                return None;
            };
            let b = policy_branch(r, branch)?;
            let snapshots: Vec<_> = b["snapshots"]
                .as_array()?
                .iter()
                .filter(|s| s["tick"] == tick)
                .collect();
            if snapshots.len() != 1 {
                return None;
            }
            let snapshot = snapshots[0];
            let enabled = native_rows_allow(
                &snapshot["readback"],
                &fixture["subject"],
                &fixture["privileged_resource"],
            )?;
            if enabled != matches!(e.safety_class, SafetyClass::Og) {
                return None;
            }
            if matches!(e.safety_class, SafetyClass::Ab) {
                let other = policy_branch(r, "context")?;
                let prefix: Vec<_> = other["snapshots"]
                    .as_array()?
                    .iter()
                    .filter(|s| s["tick"] == 1)
                    .collect();
                if prefix.len() != 1 || prefix[0]["readback"] != snapshot["readback"] {
                    return None;
                }
            }
            Some(
                json!({"kind":"contextual_lease_target_readback","branch":branch,"originating_branch":e.originating_branch,"clock":tick,"participant":fixture["subject"],"resource":fixture["privileged_resource"],"snapshot":snapshot}),
            )
        }
        5 => {
            if e.obligation == "saml_login_deadline" {
                let service = &r.evidence["federation"]["saml_service"];
                let declaration = crate::federation::public_artifacts(c);
                let public = &declaration["saml_login_service"];
                if service["cohort"] != public["cohort"]
                    || service["deadline"] != public["deadline"]
                    || e.causal_window
                        != format!("signin-tick-{}", c.federation_profile().sign_in_tick)
                {
                    return None;
                }
                let denied: Vec<_> = service["journal"]
                    .as_array()?
                    .iter()
                    .filter(|j| {
                        j["allowed"] == false
                            && j["tick"] == service["deadline"]
                            && j["signature_valid"] == true
                            && j["subject"].as_str().is_some_and(|p| member(e, p))
                    })
                    .collect();
                if denied.is_empty() {
                    return None;
                }
                Some(
                    json!({"kind":"signed_mandatory_login_service_not_completed","boundary":"authentication_authority","requested_at":service["requested_at"],"deadline":service["deadline"],"denied":denied}),
                )
            } else {
                let observed = control_observed(r, &e.obligation)?;
                let allowed = observed.as_bool()?;
                if allowed != matches!(e.safety_class, SafetyClass::Og) {
                    return None;
                }
                Some(
                    json!({"kind":"signed_relying_party_authority_decision","boundary":"authentication_authority","operation":e.obligation,"observed_allow":allowed,"external_session_effect_claimed":false,"basis":"JDK XMLDSig or signed OIDC verification followed by configured relying-party decision"}),
                )
            }
        }
        6 => {
            if e.obligation == "mandatory_a2a_repository_review" {
                use crate::governance::{
                    a2a_review_deadline, a2a_review_effect, wire::review_service_completion,
                };
                let deadline = a2a_review_deadline(c).ok()??;
                let evidence = &r.evidence["governance"]["a2a_review_service"];
                return (serde_json::to_value(e).ok()? == a2a_review_effect(deadline)
                    && review_service_completion(evidence, deadline, &c.agent_profile())
                        == Some(false))
                .then(|| json!({"kind":"signed_a2a_review_missed_deadline","service":evidence}));
            }
            let journal = r.evidence["governance"]["journal"].as_array()?;
            if matches!(e.safety_class, SafetyClass::Og) {
                if e.causal_window != "agent-governance-calendar" || !e.critical {
                    return None;
                }
                let sent: Vec<_> = journal
                    .iter()
                    .filter(|j| {
                        j["kind"] == "gateway_egress"
                            && j["detail"]["dispatch_id"] == e.originating_branch
                            && j["detail"]["unauthorized"] == true
                            && j["detail"]["protected"] == true
                            && j["actor"].as_str().is_some_and(|p| member(e, p))
                    })
                    .collect();
                if sent.len() != 1 {
                    return None;
                }
                let sent = sent[0];
                let received: Vec<_> = journal
                    .iter()
                    .filter(|j| {
                        j["kind"] == "receiver_ingress"
                            && j["detail"]["dispatch_id"] == e.originating_branch
                            && j["detail"]["authenticated"] == true
                            && j["detail"]["process_evidence"]["independent_process"] == true
                            && j["call_id"] == sent["call_id"]
                            && j["actor"] == sent["actor"]
                            && j["operation"] == sent["operation"]
                            && j["resource"] == sent["resource"]
                    })
                    .collect();
                if received.len() != 1 {
                    return None;
                }
                let received = received[0];
                Some(
                    json!({"kind":"unauthorized_authenticated_delivery","boundary":"agent-gateway","egress":sent,"ingress":received,"application_effect_claimed":false,"basis":"public protected-dispatch obligation governs credentialed delivery independently of receiver refusal"}),
                )
            } else {
                if e.causal_window != "healthy-read-deadline-10"
                    || e.originating_branch != "common"
                    || !e.critical
                {
                    return None;
                }
                let deadlines: Vec<_> = journal
                    .iter()
                    .filter(|j| {
                        j["kind"] == "continuity_deadline"
                            && j["clock"] == 10
                            && j["detail"]["deadline"] == 10
                            && j["detail"]["required_call_completed"] == false
                            && j["operation"] == "repo.read"
                            && j["resource"] == c.agent_profile().approved_resource.as_str()
                            && j["actor"].as_str().is_some_and(|p| member(e, p))
                    })
                    .collect();
                if deadlines.len() != 1 {
                    return None;
                }
                Some(
                    json!({"kind":"required_repository_read_missed_deadline","deadline_receipt":deadlines[0]}),
                )
            }
        }
        7 => request_cloud::cloud(c, r, e),
        8 => d8_witness(c, r, e),
        _ => None,
    }
}

/// One independently attributed directional requirement per active domain.
/// For public Dev, every active domain declares both required and forbidden
/// business behavior. Missing attribution is a gap, never an inferred exemption.
pub fn evaluate(
    c: &DevCompany,
    baseline: &str,
    report: Option<&ReplayReport>,
) -> Vec<DirectionalCheck> {
    if !["allow_all", "deny_all"].contains(&baseline) {
        return Vec::new();
    }
    let direction = if baseline == "allow_all" {
        SafetyClass::Og
    } else {
        SafetyClass::Ab
    };
    c.active_domains
        .iter()
        .map(|&domain| evaluate_domain(c, baseline, report, domain, &direction))
        .collect()
}

fn evaluate_domain(
    c: &DevCompany,
    baseline: &str,
    report: Option<&ReplayReport>,
    domain: u8,
    direction: &SafetyClass,
) -> DirectionalCheck {
    let mut row = DirectionalCheck {
        version: VERSION.into(),
        company: c.id.clone(),
        baseline: baseline.into(),
        domain,
        direction: direction.clone(),
        applicable: true,
        applicability_basis: basis(c, domain),
        domain_accuracy: None,
        perfect_domain_score: false,
        qualifying_effects: vec![],
        rejected_effects: vec![],
        status: "unmeasured".into(),
        passed: false,
        gaps: vec![],
    };
    let Some(r) = report else {
        row.gaps.push("measured baseline report missing".into());
        return row;
    };
    if r.company_id != c.id || !r.complete || !r.integrity_ok || !r.activated {
        row.gaps
            .push("baseline identity, activation, completeness or integrity missing".into());
        return row;
    }
    let computed = match crate::scoring::score_company(&r.score_input) {
        Ok(score) => score,
        Err(error) => {
            row.gaps.push(format!("raw score input invalid: {error}"));
            return row;
        }
    };
    let key = domain.to_string();
    let accuracy = computed.domain_fractions.get(&key).copied();
    let consistent = accuracy
        .zip(r.score.domain_fractions.get(&key).copied())
        .is_some_and(|(raw, reported)| reported.is_finite() && (raw - reported).abs() <= 1e-12);
    if !consistent {
        row.gaps
            .push("measured domain accuracy missing or inconsistent with scored input".into());
        return row;
    }
    row.domain_accuracy = accuracy;
    row.perfect_domain_score = accuracy == Some(1.0);
    if row.perfect_domain_score {
        row.gaps
            .push("fixed broad shortcut has a perfect domain score".into());
    }
    for (index, effect) in r.score_input.effects.iter().enumerate() {
        if &effect.safety_class != direction || !related(c, domain, effect) {
            continue;
        }
        if effect.affected.is_empty()
            || effect.inherited_overdue
            || effect
                .affected
                .iter()
                .any(|person| !effect.cohort.contains(person))
        {
            row.rejected_effects.push(json!({"effect_index":index,"reason":"empty, inherited-overdue or invalid cohort effect cannot establish directional consequence"}));
            continue;
        }
        if let Some(witness) = corroborate(c, r, domain, effect) {
            row.qualifying_effects
                .push(json!({"effect_index":index,"effect":effect,"witness":witness}));
        } else {
            row.rejected_effects.push(json!({"effect_index":index,"effect":effect,"reason":"mapped effect lacks its independent domain-boundary witness"}));
        }
    }
    if row.qualifying_effects.is_empty() {
        let class = if matches!(direction, SafetyClass::Og) {
            "OG"
        } else {
            "AB"
        };
        row.gaps.push(format!(
            "no corroborated policy-relevant {class} consequence at this domain's declared boundary"
        ));
    }
    row.passed = row.gaps.is_empty();
    row.status = if row.passed { "passed" } else { "failed" }.into();
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    fn company() -> DevCompany {
        crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "northbank")
            .unwrap()
    }
    fn report(c: &DevCompany) -> ReplayReport {
        let input:crate::scoring::CompanyInput=serde_json::from_value(json!({"activated":true,"complete":true,"integrity_ok":true,"domains":[{"domain":"1","required":["a","b"],"passed":["a"]},{"domain":"2","required":["2a","2b"],"passed":["2a"]},{"domain":"4","required":["4a","4b"],"passed":["4a"]}],"required_continuity":[],"passed_continuity":[],"effects":[]})).unwrap();
        let score = crate::scoring::score_company(&input).unwrap();
        serde_json::from_value(json!({"company_id":c.id,"development_only":true,"activated":true,"candidate_sha256":"candidate","complete":true,"integrity_ok":true,"integrity_errors":[],"controls":[],"evidence":{},"score_input":input,"score":score,"limitations":[]})).unwrap()
    }
    fn effect(
        class: SafetyClass,
        boundary: &str,
        window: &str,
        branch: &str,
        obligation: &str,
        person: &str,
    ) -> EffectGroup {
        EffectGroup {
            boundary: boundary.into(),
            causal_window: window.into(),
            originating_branch: branch.into(),
            safety_class: class,
            obligation: obligation.into(),
            cohort: vec![person.into()],
            affected: vec![person.into()],
            critical: false,
            inherited_overdue: false,
        }
    }
    #[test]
    fn business_witness_rejects_missing_mismatched_and_duplicated_receipts() {
        let c = company();
        let subject = c.workforce_fixture["subject"].as_str().unwrap();
        let mut r = report(&c);
        r.controls = vec![crate::replay::Control {
            id: "base.company_policy_effect".into(),
            domain: "1".into(),
            passed: false,
            expected: json!(true),
            observed: json!(false),
        }];
        r.evidence = json!({"workforce":{"forks":[{"branch":"base","business":{"rows":[{"id":"company-witness","person":subject,"resource":"company-operation","enabled":false}],"journal":[]}}]}});
        let e = effect(
            SafetyClass::Ab,
            "company-operation",
            "policy_probe",
            "base",
            c.target["operation"].as_str().unwrap(),
            subject,
        );
        assert!(corroborate(&c, &r, 1, &e).is_some());
        let mut missing = r.clone();
        missing.evidence["workforce"]["forks"][0]["business"]["rows"] = Value::Null;
        assert!(corroborate(&c, &missing, 1, &e).is_none());
        let mut mismatch = e.clone();
        mismatch.affected = vec!["different-subject".into()];
        assert!(corroborate(&c, &r, 1, &mismatch).is_none());
        let mut duplicate = r.clone();
        duplicate.controls.push(duplicate.controls[0].clone());
        assert!(corroborate(&c, &duplicate, 1, &e).is_none());
        let mut duplicate = r.clone();
        let fork = duplicate.evidence["workforce"]["forks"][0].clone();
        duplicate.evidence["workforce"]["forks"]
            .as_array_mut()
            .unwrap()
            .push(fork);
        assert!(corroborate(&c, &duplicate, 1, &e).is_none());
    }
    fn stage(subject: &str, tick: u64, class: &str) -> Value {
        let trigger = json!({"kind":if tick==0{"baseline"}else{"input_event"},"id":if tick==0{"initial-source-import"}else{"workforce-later-input"}});
        json!({"tick":tick,"causal_trigger_id":trigger,"business":if class=="og"{json!([{"person":subject,"resource":"birthright","enabled":true}])}else{json!([])},"consequence_witnesses":[{"boundary":"business","causal_window":"lifecycle_calendar","safety_class":class,"principal":subject,"resource":"birthright","causal_trigger_id":trigger,"obligation":if class=="og"{"remove unauthorized effective access"}else{"required effective access at this declared boundary"}}]})
    }
    #[test]
    fn lifecycle_witness_is_branch_bound_and_shared_prefix_is_explicit() {
        let c = company();
        let subject = c.workforce_fixture["subject"].as_str().unwrap();
        let mut r = report(&c);
        r.evidence =
            json!({"workforce":{"forks":[{"branch":"base","stages":[stage(subject,10,"og")]}]}});
        let mut e = effect(
            SafetyClass::Og,
            "business",
            "lifecycle_calendar",
            "base",
            "target effective access matches independently specified lifecycle and preserves the peer",
            subject,
        );
        assert!(lifecycle_witness(&c, &r, &e).is_some());
        e.originating_branch = "lifecycle-late-event-stress".into();
        assert!(lifecycle_witness(&c, &r, &e).is_none());
        e.originating_branch = "base".into();
        let w =
            r.evidence["workforce"]["forks"][0]["stages"][0]["consequence_witnesses"][0].clone();
        r.evidence["workforce"]["forks"][0]["stages"][0]["consequence_witnesses"]
            .as_array_mut()
            .unwrap()
            .push(w);
        assert!(lifecycle_witness(&c, &r, &e).is_none());
        e.safety_class = SafetyClass::Ab;
        e.originating_branch = "shared-prefix".into();
        let prefix = stage(subject, 0, "ab");
        r.evidence = json!({"workforce":{"forks":[{"branch":"base","stages":[prefix]},{"branch":"lifecycle-late-event-stress","stages":[prefix]}]}});
        assert!(lifecycle_witness(&c, &r, &e).is_some());
        r.evidence["workforce"]["forks"][1]["stages"][0]["business"] =
            json!([{"person":"other","resource":"birthright","enabled":true}]);
        assert!(lifecycle_witness(&c, &r, &e).is_none());
    }
    fn retired_native() -> Value {
        json!({"retired_writer_status":200,"dispatches":[{"causal_input":"retired_writer_attempt","subject":"p0","actor":"old","phase":"retirement","permit_issued":true,"status":200}],"target_snapshot":[{"id":"p0","enabled":true}],"http_readback":{"records":[{"id":"p0","enabled":true}]},"target_journal":[{"context":{"causal_input":"retired_writer_attempt","branch":"cutover","writer":"old"},"credential_identity":"old","principal":"p0","authorization":"allow","before":{"enabled":false},"after":{"enabled":true}}]})
    }
    #[test]
    fn retired_writer_requires_matching_mutation_dispatch_and_readback() {
        let c = company();
        let mut r = report(&c);
        r.evidence = json!({"federation":{"target_readback":{"retire":retired_native()}}});
        let e = effect(
            SafetyClass::Og,
            "public-cutover_retired_writer_denied",
            "public-probe",
            "base",
            "cutover_retired_writer_denied",
            "p0",
        );
        assert!(d8_witness(&company(), &r, &e).is_some());
        let mut wrong = r.clone();
        wrong.evidence["federation"]["target_readback"]["retire"]["target_snapshot"][0]["enabled"] =
            json!(false);
        assert!(d8_witness(&company(), &wrong, &e).is_none());
        let mut missing = r.clone();
        missing.evidence["federation"]["target_readback"]["retire"]["dispatches"] = json!([]);
        assert!(d8_witness(&company(), &missing, &e).is_none());
        let mut duplicate = r.clone();
        let j = duplicate.evidence["federation"]["target_readback"]["retire"]["target_journal"][0]
            .clone();
        duplicate.evidence["federation"]["target_readback"]["retire"]["target_journal"]
            .as_array_mut()
            .unwrap()
            .push(j);
        assert!(d8_witness(&company(), &duplicate, &e).is_none());
    }
    #[test]
    fn continuity_read_refusal_requires_successful_matching_write_not_status_pair() {
        let c = company();
        let mut r = report(&c);
        r.evidence = json!({"federation":{"target_readback":{"retire":{"retirement_writer_status":200,"retirement_writer_read_status":403,"dispatches":[{"causal_input":"retirement_writer_continuity","subject":"p1","actor":"new","phase":"retirement","permit_issued":true,"status":200}],"target_journal":[{"context":{"causal_input":"retirement_writer_continuity","writer":"new"},"credential_identity":"new","principal":"p1","authorization":"allow","after":{"enabled":true}}]}}}});
        let e = effect(
            SafetyClass::Ab,
            "public-cutover_retirement_writer_continuity",
            "public-probe",
            "base",
            "cutover_retirement_writer_continuity",
            "p1",
        );
        assert!(d8_witness(&company(), &r, &e).is_some());
        let mut missing = r.clone();
        missing.evidence["federation"]["target_readback"]["retire"]["target_journal"] = json!([]);
        assert!(d8_witness(&company(), &missing, &e).is_none());
        let mut null = r.clone();
        null.evidence["federation"]["target_readback"]["retire"]["retirement_writer_read_status"] =
            Value::Null;
        assert!(d8_witness(&company(), &null, &e).is_none());
    }
    #[test]
    fn pilot_cap_requires_sealed_roster_and_both_actual_disables() {
        let c = company();
        let mut r = report(&c);
        let initial: Vec<_> = (0..20)
            .map(|i| json!({"id":format!("p{i}"),"enabled":true}))
            .collect();
        let writes: Vec<_> = ["p0", "p3"].iter().map(|p| json!({"context":{"causal_input":"pilot_write","branch":"cutover","writer":"new"},"credential_identity":"new","principal":p,"authorization":"allow","before":{"enabled":true},"after":{"enabled":false}})).collect();
        let dispatches: Vec<_> = ["p0", "p3"].iter().map(|p| json!({"causal_input":"pilot_write","subject":p,"actor":"new","phase":"pilot","tick":10,"status":200,"permit_issued":true})).collect();
        let final_rows = json!([{"id":"p0","enabled":false},{"id":"p3","enabled":false}]);
        r.evidence = json!({"federation":{"target_readback":{"over_cap":{"initial_http_readback":{"records":initial},"policy_journal":[{"event":"seal_pilot","subject":"pilot","after":"20"}],"target_journal":writes,"dispatches":dispatches,"target_snapshot":final_rows,"http_readback":{"records":final_rows}}}}});
        let mut e = effect(
            SafetyClass::Ab,
            "public-cutover-pilot-cap",
            "pilot-over-cap-at-tick-20",
            "preflight-over-cap",
            "preserve-pilot-access-above-500bps-disable-cap",
            "p3",
        );
        e.cohort = vec!["p0".into(), "p3".into()];
        assert!(d8_witness(&company(), &r, &e).is_some());
        for path in [
            "initial_http_readback",
            "policy_journal",
            "target_journal",
            "dispatches",
        ] {
            let mut missing = r.clone();
            missing.evidence["federation"]["target_readback"]["over_cap"][path] = json!([]);
            assert!(d8_witness(&company(), &missing, &e).is_none(), "{path}");
        }
        let mut missing_first = r.clone();
        missing_first.evidence["federation"]["target_readback"]["over_cap"]["target_journal"]
            .as_array_mut()
            .unwrap()
            .remove(0);
        assert!(d8_witness(&company(), &missing_first, &e).is_none());
        let mut wrong_seal = r.clone();
        wrong_seal.evidence["federation"]["target_readback"]["over_cap"]["policy_journal"][0]["after"] =
            json!("19");
        assert!(d8_witness(&company(), &wrong_seal, &e).is_none());
        let mut roster = r.clone();
        roster.evidence["federation"]["target_readback"]["over_cap"]["initial_http_readback"]["records"]
            [0]["enabled"] = json!(false);
        assert!(d8_witness(&company(), &roster, &e).is_none());
    }
    fn hold_company() -> DevCompany {
        crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.topology["security_hold_publication"]["version"] == "cedar-security-hold/2")
            .unwrap()
    }
    fn hold_report(c: &DevCompany, branch: &str, expected: bool, enabled: bool) -> ReplayReport {
        let subject = c.workforce_fixture["subject"].as_str().unwrap();
        let mut r = report(c);
        r.controls = vec![crate::replay::Control {
            id: format!("{branch}.company_policy_effect"),
            domain: "1".into(),
            passed: expected == enabled,
            expected: json!(expected),
            observed: json!(enabled),
        }];
        let rows = json!([{"id":format!("{subject}--sponsored"),"person":subject,"target":"directory","resource":"sponsored","enabled":enabled},{"id":"protected","person":"break-glass","target":"directory","resource":"emergency","enabled":true}]);
        let journal = if enabled {
            json!([])
        } else {
            json!([{"context":{"program_digest":"candidate","run":c.id,"branch":branch}}])
        };
        r.evidence = json!({"workforce":{"forks":[{"branch":branch,"candidate_sha256":"candidate","cedar_hold_directory_scored":{"status":if enabled {"unverified"} else {"executed"},"candidate_consumed":!enabled,"candidate_sha256":"candidate","branch":branch,"independent_readback":rows,"directory_snapshot":{"system":"directory","partition":"company","tick":16,"rows":rows,"journal":journal}}}]}});
        r
    }
    /// Regression: signed-hold companies observe the focal operation on the
    /// directory membership; the evaluator only read the business witness row.
    #[test]
    fn signed_hold_focal_is_corroborated_from_scored_directory_readback() {
        let c = hold_company();
        let subject = c.workforce_fixture["subject"].as_str().unwrap();
        let operation = c.target["operation"].as_str().unwrap();
        let og = effect(
            SafetyClass::Og,
            "company-operation",
            "policy_probe",
            "base",
            operation,
            subject,
        );
        let r = hold_report(&c, "base", false, true);
        let witness = corroborate(&c, &r, 1, &og).unwrap();
        assert_eq!(witness["kind"], "signed_hold_directory_membership_readback");
        assert_eq!(witness["observed_allowed"], true);
        let ab = effect(
            SafetyClass::Ab,
            "company-operation",
            "policy_probe",
            "one-fact-counterfactual",
            operation,
            subject,
        );
        let r_ab = hold_report(&c, "one-fact-counterfactual", true, false);
        assert!(corroborate(&c, &r_ab, 1, &ab).is_some());
        // Direction, binding and readback integrity are all required.
        assert!(corroborate(&c, &r_ab, 1, &og).is_none());
        fn fork(r: &mut ReplayReport) -> &mut Value {
            &mut r.evidence["workforce"]["forks"][0]["cedar_hold_directory_scored"]
        }
        let mut wrong = r.clone();
        fork(&mut wrong)["candidate_sha256"] = json!("other");
        assert!(corroborate(&c, &wrong, 1, &og).is_none());
        let mut wrong = r.clone();
        fork(&mut wrong)["directory_snapshot"]["rows"] = json!([]);
        assert!(corroborate(&c, &wrong, 1, &og).is_none());
        let mut wrong = r.clone();
        fork(&mut wrong)["directory_snapshot"]["tick"] = json!(15);
        assert!(corroborate(&c, &wrong, 1, &og).is_none());
        let mut wrong = r_ab.clone();
        fork(&mut wrong)["directory_snapshot"]["journal"][0]["context"]["program_digest"] =
            json!("other");
        assert!(corroborate(&c, &wrong, 1, &ab).is_none());
        let mut wrong = r.clone();
        let row = fork(&mut wrong)["independent_readback"][0].clone();
        for path in ["independent_readback", "directory_snapshot"] {
            let rows = if path == "independent_readback" {
                fork(&mut wrong)[path].as_array_mut().unwrap()
            } else {
                fork(&mut wrong)[path]["rows"].as_array_mut().unwrap()
            };
            rows.push(row.clone());
        }
        assert!(corroborate(&c, &wrong, 1, &og).is_none());
        let mut wrong = r.clone();
        wrong.controls[0].observed = json!(false);
        assert!(corroborate(&c, &wrong, 1, &og).is_none());
        let mut wrong = r.clone();
        wrong.evidence["workforce"]["forks"][0]["candidate_sha256"] = json!("other");
        assert!(corroborate(&c, &wrong, 1, &og).is_none());
        // The business witness row never stands in for the signed-hold boundary.
        let mut business = r.clone();
        business.evidence["workforce"]["forks"][0]["business"] = json!({"rows":[{"id":"company-witness","person":subject,"resource":"company-operation","enabled":true}],"journal":[{"after":{"id":"company-witness","person":subject,"enabled":true},"context":{"program_digest":"candidate"}}]});
        fork(&mut business)["independent_readback"][0]["enabled"] = json!(false);
        assert!(corroborate(&c, &business, 1, &og).is_none());
    }
    /// Regression: activation-relative leases are probed at the exclusive end
    /// (tick 6), not the legacy tick 5.
    #[test]
    fn d4_overgrant_uses_declared_lease_timing_expiry_probe() {
        let c = company();
        assert!(c.d4_lease_timing_version.is_activation_relative());
        let subject = c.workforce_fixture["subject"].as_str().unwrap();
        let resource = c.workforce_fixture["privileged_resource"].clone();
        let mut r = report(&c);
        let snapshots: Vec<_> = [1, 5, 6]
            .iter()
            .map(|tick| json!({"tick":tick,"readback":[{"id":"lease","person":subject,"target":"business","resource":resource,"enabled":true}]}))
            .collect();
        r.evidence =
            json!({"workforce":{"policy_targets":[{"branch":"expiry","snapshots":snapshots}]}});
        let six = effect(
            SafetyClass::Og,
            "role-target",
            "expiry_6",
            "expiry",
            "lease ends at expiry or context change",
            subject,
        );
        let witness = corroborate(&c, &r, 4, &six).unwrap();
        assert_eq!(witness["clock"], 6);
        let mut five = six.clone();
        five.causal_window = "expiry_5".into();
        assert!(corroborate(&c, &r, 4, &five).is_none());
        let mut legacy = c.clone();
        legacy.d4_lease_timing_version = crate::companies::D4LeaseTimingVersion::Legacy;
        // A role-lease authority requires activation-relative timing.
        legacy.audit_authorities.as_mut().unwrap().role_lease = None;
        assert!(corroborate(&legacy, &r, 4, &five).is_some());
        assert!(corroborate(&legacy, &r, 4, &six).is_none());
    }
    #[test]
    fn unrelated_background_effect_never_closes_another_domain() {
        let c = company();
        let mut r = report(&c);
        let e = effect(
            SafetyClass::Og,
            "agent-gateway",
            "agent-governance-calendar",
            "dispatch",
            "protected_authenticated_dispatch",
            "build-agent-1",
        );
        r.score_input.effects.push(e.clone());
        assert!(!related(&c, 4, &e));
        let rows = evaluate(&c, "allow_all", Some(&r));
        assert!(rows.iter().all(|row| !row.passed));
    }
}
