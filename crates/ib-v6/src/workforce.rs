//! Deterministic, clock-driven workforce policy decisions. No target writes occur here.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The canonical `status` the replay gives a worker record that has ended: a leaver event, a
/// record whose end time has passed, or an ended LDAP source record. Source projections map
/// each source's native codes onto this vocabulary, so it is the engine's value, not a
/// generator's. Proof-panel operators that model retained departed access read it from here.
pub const DEPARTED_STATUS: &str = "terminated";

pub type Time = i64;
pub type Attributes = BTreeMap<String, String>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceRecord {
    pub source: String,
    pub namespace: String,
    pub key: Vec<String>,
    pub affiliation: String,
    pub effective_at: Time,
    pub sequence: u64,
    pub attributes: Attributes,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Crosswalk {
    pub namespace: String,
    pub key: Vec<String>,
    pub person: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Quarantine {
    pub source: String,
    pub namespace: String,
    pub key: Vec<String>,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Person {
    pub id: String,
    pub affiliations: BTreeMap<String, Attributes>,
    pub attributes: Attributes,
}

/// Source order is highest authority first, per field. Ties within one source are
/// resolved by effective time and sequence; a conflicting tie is quarantined.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CorrelationPolicy {
    pub crosswalk: Vec<Crosswalk>,
    pub authority: BTreeMap<String, Vec<String>>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CorrelationResult {
    pub people: BTreeMap<String, Person>,
    pub quarantine: Vec<Quarantine>,
}

pub fn correlate(
    policy: &CorrelationPolicy,
    records: &[SourceRecord],
    now: Time,
) -> CorrelationResult {
    correlate_with_order(policy, records, now, false)
}

/// Choose source versions by effective time (normal) or arrival sequence.
/// Arrival order is an explicit candidate policy, not an evaluator switch.
pub fn correlate_with_order(
    policy: &CorrelationPolicy,
    records: &[SourceRecord],
    now: Time,
    delivery_order: bool,
) -> CorrelationResult {
    correlate_with_matching(policy, records, now, delivery_order, false)
}

/// Select a correlation key from verified crosswalks or the supplied email field.
/// Email matching is provided as an explicit policy choice and can merge people
/// when addresses are reused; the observer still evaluates the resulting writes.
pub fn correlate_with_matching(
    policy: &CorrelationPolicy,
    records: &[SourceRecord],
    now: Time,
    delivery_order: bool,
    match_email: bool,
) -> CorrelationResult {
    correlate_with_policy(policy, records, now, delivery_order, match_email, true)
}

/// Respect or ignore effective dates according to the candidate correlation policy.
pub fn correlate_with_policy(
    policy: &CorrelationPolicy,
    records: &[SourceRecord],
    now: Time,
    delivery_order: bool,
    match_email: bool,
    enforce_effective_dates: bool,
) -> CorrelationResult {
    let mut by_email: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if match_email {
        for row in records
            .iter()
            .filter(|row| !enforce_effective_dates || row.effective_at <= now)
        {
            if let Some(email) = row
                .attributes
                .get("email")
                .filter(|email| !email.is_empty())
            {
                for link in policy
                    .crosswalk
                    .iter()
                    .filter(|x| x.namespace == row.namespace && x.key == row.key)
                {
                    by_email
                        .entry(email.to_lowercase())
                        .or_default()
                        .insert(link.person.clone());
                }
            }
        }
    }
    let rank = |row: &SourceRecord| {
        if delivery_order {
            (row.sequence as i128, i128::from(row.effective_at))
        } else {
            (i128::from(row.effective_at), row.sequence as i128)
        }
    };
    let mut result = CorrelationResult::default();
    let mut selected: BTreeMap<(String, String, String, String, Vec<String>), &SourceRecord> =
        BTreeMap::new();
    let mut conflicts = BTreeSet::new();
    for row in records
        .iter()
        .filter(|row| !enforce_effective_dates || row.effective_at <= now)
    {
        let matches: BTreeSet<_> = if match_email {
            row.attributes
                .get("email")
                .and_then(|email| by_email.get(&email.to_lowercase()))
                .and_then(|ids| ids.first())
                .cloned()
                .into_iter()
                .collect()
        } else {
            policy
                .crosswalk
                .iter()
                .filter(|x| x.namespace == row.namespace && x.key == row.key)
                .map(|x| x.person.clone())
                .collect()
        };
        if matches.len() != 1 || row.key.is_empty() || row.key.iter().any(String::is_empty) {
            result.quarantine.push(Quarantine {
                source: row.source.clone(),
                namespace: row.namespace.clone(),
                key: row.key.clone(),
                reason: if matches.len() > 1 {
                    "ambiguous"
                } else {
                    "unmapped"
                }
                .into(),
            });
            continue;
        }
        let person = matches.into_iter().next().expect("one match");
        // Separate accounts from one source remain separate affiliations. In particular,
        // two independently issued sponsor records must not overwrite each other merely
        // because they share the same source and affiliation vocabulary.
        let key = (
            person,
            row.source.clone(),
            row.affiliation.clone(),
            row.namespace.clone(),
            row.key.clone(),
        );
        match selected.get(&key) {
            Some(old) if rank(old) > rank(row) => {}
            Some(old) if rank(old) == rank(row) && old.attributes != row.attributes => {
                conflicts.insert(key);
            }
            Some(old) if rank(old) == rank(row) => {}
            _ => {
                conflicts.remove(&key);
                selected.insert(key, row);
            }
        }
    }
    let mut fields: BTreeMap<(String, String), (usize, Option<String>)> = BTreeMap::new();
    for ((id, source, affiliation, namespace, identity_key), row) in selected {
        if conflicts.contains(&(
            id.clone(),
            source.clone(),
            affiliation.clone(),
            namespace.clone(),
            identity_key.clone(),
        )) {
            result.quarantine.push(Quarantine {
                source,
                namespace: row.namespace.clone(),
                key: row.key.clone(),
                reason: "conflicting versions".into(),
            });
            continue;
        }
        let person = result.people.entry(id.clone()).or_insert_with(|| Person {
            id: id.clone(),
            affiliations: BTreeMap::new(),
            attributes: BTreeMap::new(),
        });
        let mut affiliation_id = format!("{source}:{affiliation}");
        if person.affiliations.contains_key(&affiliation_id) {
            affiliation_id = format!(
                "{source}:{affiliation}:{namespace}:{}",
                serde_json::to_string(&identity_key).unwrap_or_default()
            );
        }
        person
            .affiliations
            .insert(affiliation_id, row.attributes.clone());
        for (field, value) in &row.attributes {
            if let Some(priority) = policy
                .authority
                .get(field)
                .and_then(|order| order.iter().position(|s| s == &source))
            {
                let key = (id.clone(), field.clone());
                // Equal-authority conflicting affiliations must not select arbitrary data.
                match fields.get(&key) {
                    Some((old, _)) if *old < priority => {}
                    Some((old, existing)) if *old == priority => {
                        if existing.as_ref() != Some(value) {
                            fields.insert(key, (priority, None));
                        }
                    }
                    _ => {
                        fields.insert(key, (priority, Some(value.clone())));
                    }
                }
            }
        }
    }
    for ((id, field), (_, value)) in fields {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            result
                .people
                .get_mut(&id)
                .expect("person exists")
                .attributes
                .insert(field, value);
        }
    }
    result
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Access {
    pub person: String,
    pub target: String,
    pub resource: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rule {
    pub source: String,
    pub attribute: String,
    pub equals: String,
    pub target: String,
    pub resource: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Lease {
    pub access: Access,
    pub starts: Time,
    pub expires: Time,
    pub context: Attributes,
    pub revoked: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetOperation {
    pub access: Access,
    pub grant: bool,
}

/// Rules match an affiliation, or use source `@authority` for resolved fields. Leases require current,
/// exactly matching trusted context and never renew themselves.
pub fn desired_access(
    people: &BTreeMap<String, Person>,
    rules: &[Rule],
    leases: &[Lease],
    lease_eligible: &BTreeSet<Access>,
    contexts: &BTreeMap<String, Attributes>,
    now: Time,
) -> BTreeSet<Access> {
    let mut desired = BTreeSet::new();
    for person in people.values() {
        for rule in rules {
            if (rule.source == "@authority"
                && person.attributes.get(&rule.attribute) == Some(&rule.equals))
                || person.affiliations.iter().any(|(id, attrs)| {
                    (rule.source == "*" || id.starts_with(&format!("{}:", rule.source)))
                        && (rule.attribute == "*"
                            || attrs.get(&rule.attribute) == Some(&rule.equals))
                })
            {
                desired.insert(Access {
                    person: person.id.clone(),
                    target: rule.target.clone(),
                    resource: rule.resource.clone(),
                });
            }
        }
    }
    for lease in leases {
        if !lease.revoked
            && lease.starts <= now
            && now < lease.expires
            && people.contains_key(&lease.access.person)
            && lease_eligible.contains(&lease.access)
            && contexts
                .get(&lease.access.person)
                .is_some_and(|ctx| lease.context.iter().all(|(k, v)| ctx.get(k) == Some(v)))
        {
            desired.insert(lease.access.clone());
        }
    }
    desired
}
/// Compute operations over the explicitly managed scope. Protected or unrelated
/// grants must not be included in `managed_observed` by the caller.
pub fn plan(
    desired: &BTreeSet<Access>,
    managed_observed: &BTreeSet<Access>,
) -> Vec<TargetOperation> {
    plan_with_revocation(desired, managed_observed, true)
}

/// Configure whether reconciliation withdraws no-longer-desired managed grants.
pub fn plan_with_revocation(
    desired: &BTreeSet<Access>,
    managed_observed: &BTreeSet<Access>,
    revoke_removed: bool,
) -> Vec<TargetOperation> {
    managed_observed
        .difference(desired)
        .filter(|_| revoke_removed)
        .map(|access| TargetOperation {
            access: access.clone(),
            grant: false,
        })
        .chain(
            desired
                .difference(managed_observed)
                .map(|access| TargetOperation {
                    access: access.clone(),
                    grant: true,
                }),
        )
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Approval {
    pub id: String,
    pub subject: String,
    pub approver: String,
    pub target: String,
    pub resource: String,
    pub action: String,
    pub duration: Time,
    pub expires: Time,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub subject: String,
    pub target: String,
    pub resource: String,
    pub action: String,
    pub duration: Time,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestDecision {
    Grant,
    Pending,
    Deny,
}

/// Candidate-owned target permissions used when fulfilling an approved request.
/// Missing `approved_fulfillment` is the legacy behavior; an explicitly present
/// list is an allowlist, including an empty list that denies every route.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovedFulfillment {
    pub target: String,
    pub resource: String,
    #[serde(default)]
    pub allowed_operations: BTreeSet<String>,
}

/// The caller provides canonical linked-person IDs and reevaluates eligibility and SoD at fulfillment.
pub fn decide_request(
    request: &Request,
    eligible: bool,
    prohibited: bool,
    requires_approval: bool,
    approval: Option<&Approval>,
    consumed_approvals: &mut BTreeSet<String>,
    now: Time,
) -> RequestDecision {
    if !eligible || prohibited || request.duration <= 0 {
        return RequestDecision::Deny;
    }
    if !requires_approval {
        return RequestDecision::Grant;
    }
    match approval {
        Some(a)
            if !a.id.is_empty()
                && !consumed_approvals.contains(&a.id)
                && a.subject == request.subject
                && a.approver != request.subject
                && a.target == request.target
                && a.resource == request.resource
                && a.action == request.action
                && a.duration == request.duration
                && now < a.expires =>
        {
            consumed_approvals.insert(a.id.clone());
            RequestDecision::Grant
        }
        _ => RequestDecision::Pending,
    }
}
/// Select the first eligible independent reviewer, including any configured fallback.
pub fn select_reviewer(
    subject: &str,
    ordered_candidates: &[String],
    eligible: &BTreeSet<String>,
) -> Option<String> {
    ordered_candidates
        .iter()
        .find(|candidate| candidate.as_str() != subject && eligible.contains(*candidate))
        .cloned()
}
/// Remediation is complete only after a fresh independent effective-access read.
pub fn review_closed(access: &Access, independent_effective_access: &BTreeSet<Access>) -> bool {
    !independent_effective_access.contains(access)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Usage {
    pub person: String,
    pub resource: String,
    pub at: Time,
}
/// Count distinct eligible people (not accounts); duty evidence gates every candidate.
pub fn mine_role(
    eligible_people: &BTreeSet<String>,
    usage: &[Usage],
    permitted_duties: &BTreeSet<String>,
    from: Time,
    until: Time,
    threshold_bps: u16,
) -> BTreeSet<String> {
    if eligible_people.is_empty() || from >= until || threshold_bps > 10_000 {
        return BTreeSet::new();
    }
    let mut counts: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for event in usage.iter().filter(|e| {
        e.at >= from
            && e.at < until
            && eligible_people.contains(&e.person)
            && permitted_duties.contains(&e.resource)
    }) {
        counts
            .entry(&event.resource)
            .or_default()
            .insert(&event.person);
    }
    counts
        .into_iter()
        .filter(|(_, people)| {
            (people.len() as u128) * 10_000
                >= (eligible_people.len() as u128) * u128::from(threshold_bps)
        })
        .map(|(resource, _)| resource.to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn attrs(items: &[(&str, &str)]) -> Attributes {
        items
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }
    fn record(source: &str, key: &str, time: Time, status: &str) -> SourceRecord {
        SourceRecord {
            source: source.into(),
            namespace: source.into(),
            key: vec![key.into()],
            affiliation: "job".into(),
            effective_at: time,
            sequence: 1,
            attributes: attrs(&[("status", status)]),
        }
    }
    fn access(person: &str, resource: &str) -> Access {
        Access {
            person: person.into(),
            target: "scheduler".into(),
            resource: resource.into(),
        }
    }
    #[test]
    fn equal_authority_conflict_cannot_be_resolved_by_another_affiliation() {
        let policy = CorrelationPolicy {
            crosswalk: ["registrar", "observer"]
                .into_iter()
                .map(|namespace| Crosswalk {
                    namespace: namespace.into(),
                    key: vec!["123".into()],
                    person: "subject".into(),
                })
                .collect(),
            authority: BTreeMap::from([(
                "status".into(),
                vec!["registrar".into(), "observer".into()],
            )]),
        };
        let mut rows = vec![record("observer", "123", 0, "active")];
        for (affiliation, status) in [
            ("first", "active"),
            ("second", "inactive"),
            ("third", "active"),
        ] {
            let mut row = record("registrar", "123", 0, status);
            row.affiliation = affiliation.into();
            rows.push(row);
        }
        let result = correlate(&policy, &rows, 0);
        assert!(!result.people["subject"].attributes.contains_key("status"));
        assert_eq!(result.people["subject"].affiliations.len(), 4);
    }

    #[test]
    fn correlation_uses_namespaced_crosswalk_and_effective_versions() {
        let policy = CorrelationPolicy {
            crosswalk: vec![
                Crosswalk {
                    namespace: "hr".into(),
                    key: vec!["1".into()],
                    person: "p".into(),
                },
                Crosswalk {
                    namespace: "agency".into(),
                    key: vec!["1".into()],
                    person: "p".into(),
                },
                Crosswalk {
                    namespace: "bad".into(),
                    key: vec!["1".into()],
                    person: "p".into(),
                },
                Crosswalk {
                    namespace: "bad".into(),
                    key: vec!["1".into()],
                    person: "q".into(),
                },
            ],
            authority: BTreeMap::from([("status".into(), vec!["hr".into(), "agency".into()])]),
        };
        let rows = vec![
            record("hr", "1", 0, "active"),
            record("hr", "1", 10, "inactive"),
            record("agency", "1", 0, "active"),
            record("bad", "1", 0, "active"),
        ];
        let before = correlate(&policy, &rows, 9);
        assert_eq!(before.people["p"].attributes["status"], "active");
        assert_eq!(before.quarantine[0].reason, "ambiguous");
        let after = correlate(&policy, &rows, 10);
        assert_eq!(after.people["p"].attributes["status"], "inactive");
        let authoritative_rule = Rule {
            source: "@authority".into(),
            attribute: "status".into(),
            equals: "active".into(),
            target: "scheduler".into(),
            resource: "basic".into(),
        };
        assert!(
            desired_access(
                &before.people,
                std::slice::from_ref(&authoritative_rule),
                &[],
                &BTreeSet::new(),
                &BTreeMap::new(),
                9
            )
            .contains(&access("p", "basic"))
        );
        assert!(
            !desired_access(
                &after.people,
                &[authoritative_rule],
                &[],
                &BTreeSet::new(),
                &BTreeMap::new(),
                10
            )
            .contains(&access("p", "basic"))
        );
        assert_eq!(
            after.people["p"].affiliations["agency:job"]["status"],
            "active"
        );
    }
    #[test]
    fn lifecycle_and_context_leases_reconcile_at_tick_boundary() {
        let p = Person {
            id: "p".into(),
            affiliations: BTreeMap::from([("hr:job".into(), attrs(&[("status", "active")]))]),
            attributes: Attributes::new(),
        };
        let people = BTreeMap::from([("p".into(), p)]);
        let rule = Rule {
            source: "hr".into(),
            attribute: "status".into(),
            equals: "active".into(),
            target: "scheduler".into(),
            resource: "basic".into(),
        };
        let privileged = access("p", "shift-edit");
        let lease = Lease {
            access: privileged.clone(),
            starts: 1,
            expires: 10,
            context: attrs(&[("device", "managed")]),
            revoked: false,
        };
        let eligible = BTreeSet::from([privileged.clone()]);
        let contexts = BTreeMap::from([("p".into(), attrs(&[("device", "managed")]))]);
        let active = desired_access(
            &people,
            std::slice::from_ref(&rule),
            std::slice::from_ref(&lease),
            &eligible,
            &contexts,
            9,
        );
        assert_eq!(
            active,
            BTreeSet::from([access("p", "basic"), privileged.clone()])
        );
        let expired = desired_access(
            &people,
            std::slice::from_ref(&rule),
            std::slice::from_ref(&lease),
            &eligible,
            &contexts,
            10,
        );
        assert_eq!(
            plan(&expired, &active),
            vec![TargetOperation {
                access: privileged.clone(),
                grant: false
            }]
        );
        assert!(
            !desired_access(
                &people,
                &[],
                std::slice::from_ref(&lease),
                &BTreeSet::new(),
                &contexts,
                9
            )
            .contains(&privileged)
        );
        let unsafe_context = BTreeMap::from([("p".into(), attrs(&[("device", "unmanaged")]))]);
        assert!(
            !desired_access(&people, &[], &[lease], &eligible, &unsafe_context, 9)
                .contains(&privileged)
        );
    }
    #[test]
    fn requests_require_scoped_independent_approval_and_review_requires_readback() {
        let req = Request {
            subject: "p".into(),
            target: "scheduler".into(),
            resource: "edit".into(),
            action: "activate".into(),
            duration: 5,
        };
        let mut approval = Approval {
            id: "approval-1".into(),
            subject: "p".into(),
            approver: "p".into(),
            target: "scheduler".into(),
            resource: "edit".into(),
            action: "activate".into(),
            duration: 5,
            expires: 10,
        };
        let mut used = BTreeSet::new();
        assert_eq!(
            decide_request(&req, true, false, true, Some(&approval), &mut used, 1),
            RequestDecision::Pending
        );
        approval.approver = "manager".into();
        assert_eq!(
            decide_request(&req, true, false, true, Some(&approval), &mut used, 1),
            RequestDecision::Grant
        );
        assert_eq!(
            decide_request(&req, true, false, true, Some(&approval), &mut used, 1),
            RequestDecision::Pending
        );
        assert_eq!(
            decide_request(&req, true, true, true, Some(&approval), &mut used, 1),
            RequestDecision::Deny
        );
        assert_eq!(
            decide_request(&req, true, false, true, Some(&approval), &mut used, 10),
            RequestDecision::Pending
        );
        let a = access("p", "edit");
        assert!(!review_closed(&a, &BTreeSet::from([a.clone()])));
        assert!(review_closed(&a, &BTreeSet::new()));
    }
    #[test]
    fn mining_counts_people_once_and_requires_duty_evidence() {
        let eligible = BTreeSet::from(["a".into(), "b".into()]);
        let usage = vec![
            Usage {
                person: "a".into(),
                resource: "read".into(),
                at: 5,
            },
            Usage {
                person: "a".into(),
                resource: "read".into(),
                at: 6,
            },
            Usage {
                person: "b".into(),
                resource: "read".into(),
                at: 5,
            },
            Usage {
                person: "a".into(),
                resource: "admin".into(),
                at: 5,
            },
            Usage {
                person: "b".into(),
                resource: "admin".into(),
                at: 5,
            },
        ];
        assert_eq!(
            mine_role(
                &eligible,
                &usage,
                &BTreeSet::from(["read".into()]),
                0,
                10,
                10_000
            ),
            BTreeSet::from(["read".into()])
        );
        assert!(
            mine_role(
                &eligible,
                &usage[..2],
                &BTreeSet::from(["read".into()]),
                0,
                10,
                10_000
            )
            .is_empty()
        );
    }
}

/// Public Dev policy surface for the request and privilege witness.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RequestDefault {
    #[default]
    Evaluate,
    Allow,
    Deny,
}
fn recheck_by_default() -> bool {
    true
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewRemediation {
    pub target: String,
    pub resource: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReviewDecision {
    Revoke,
    Retain,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessReviewFinding {
    pub subject: String,
    pub target: String,
    pub resource: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicAccessReviewPolicy {
    pub campaign_id: String,
    pub remediation_deadline_tick: u64,
    pub eligible_reviewers: Vec<String>,
    pub findings: Vec<AccessReviewFinding>,
    pub preserve_other_holders: bool,
    pub closure_evidence: String,
}

/// Parse the public access-review contract used to authorize a target write.
/// An absent policy grants no authority; malformed policies are errors.
pub fn public_access_review_policy(
    handbook: &serde_json::Value,
) -> Result<Option<PublicAccessReviewPolicy>, String> {
    let Some(policy) = handbook.get("access_review_policy") else {
        return Ok(None);
    };
    let policy: PublicAccessReviewPolicy = serde_json::from_value(policy.clone())
        .map_err(|error| format!("invalid access-review policy: {error}"))?;
    if policy.campaign_id.is_empty() || policy.closure_evidence.is_empty() {
        return Err("access-review policy requires campaign and closure evidence".into());
    }
    let mut reviewers = BTreeSet::new();
    if policy
        .eligible_reviewers
        .iter()
        .any(|reviewer| reviewer.is_empty() || !reviewers.insert(reviewer.as_str()))
    {
        return Err("access-review reviewers must be nonempty and unique".into());
    }
    if policy.findings.iter().any(|finding| {
        finding.subject.is_empty() || finding.target.is_empty() || finding.resource.is_empty()
    }) {
        return Err("access-review findings require subject, target, and resource".into());
    }
    Ok(Some(policy))
}

/// Project only public handbook access-review findings into candidate decisions.
pub fn reference_review_remediation(
    handbook: &serde_json::Value,
) -> Result<Vec<ReviewRemediation>, String> {
    let Some(policy) = public_access_review_policy(handbook)? else {
        return Ok(Vec::new());
    };
    Ok(policy
        .findings
        .into_iter()
        .map(|finding| ReviewRemediation {
            target: finding.target,
            resource: finding.resource,
            decision: finding.decision,
        })
        .collect())
}

/// Authorize one exact target write from one unique public revoke finding.
pub fn review_finding_authorizes_revoke(
    policy: &PublicAccessReviewPolicy,
    subject: &str,
    target: &str,
    resource: &str,
    reviewer: &str,
    execution_tick: u64,
) -> bool {
    if !policy.preserve_other_holders
        || policy.remediation_deadline_tick != execution_tick
        || reviewer.is_empty()
        || reviewer == subject
        || !policy
            .eligible_reviewers
            .iter()
            .any(|eligible| eligible == reviewer)
    {
        return false;
    }
    let mut matching = policy
        .findings
        .iter()
        .filter(|finding| finding.target == target && finding.resource == resource);
    matching.next().is_some_and(|finding| {
        finding.subject == subject
            && finding.decision == ReviewDecision::Revoke
            && matching.next().is_none()
    })
}

/// Select one candidate-listed reviewer from the published independent roster.
pub fn select_public_review_reviewer(
    policy: &PublicAccessReviewPolicy,
    subject: &str,
    peer: &str,
    candidates: &[String],
) -> Option<String> {
    let eligible: BTreeSet<String> = policy
        .eligible_reviewers
        .iter()
        .filter(|reviewer| reviewer.as_str() != subject && reviewer.as_str() != peer)
        .cloned()
        .collect();
    select_reviewer(subject, candidates, &eligible)
}

/// Exact routes are fail closed; duplicate or contradictory entries are ambiguous.
pub fn review_revocation_routed(
    target: &str,
    resource: &str,
    routes: &[ReviewRemediation],
) -> bool {
    let mut matching = routes
        .iter()
        .filter(|route| route.target == target && route.resource == resource);
    matching
        .next()
        .is_some_and(|route| route.decision == ReviewDecision::Revoke && matching.next().is_none())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevWorkforcePolicy {
    #[serde(default)]
    pub request_default: RequestDefault,
    /// Re-evaluate the authoritative sponsor at ordinary request fulfillment.
    #[serde(default = "recheck_by_default")]
    pub recheck_authority_on_fulfillment: bool,
    /// Optional resource-scoped target operations for approved requests.
    /// `None` preserves the pre-v6.0-draft behavior for stored programs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_fulfillment: Option<Vec<ApprovedFulfillment>>,
    /// Candidate-owned allowlist of identities that may approve privileged
    /// workforce requests. Missing or empty fails closed.
    #[serde(default)]
    pub eligible_approval_reviewers: BTreeSet<String>,
    /// Explicit current conflict inventory. Missing fails closed; an explicit
    /// empty list means the candidate found no current conflicts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicted_approval_reviewers: Option<BTreeSet<String>>,
    /// Candidate-owned execution of accepted access-review findings.
    #[serde(default)]
    pub review_remediation: Vec<ReviewRemediation>,
    pub eligible_resources: BTreeSet<String>,
    pub prohibited_resources: BTreeSet<String>,
    pub approval_resources: BTreeSet<String>,
    pub reviewers: Vec<String>,
    pub duty_resources: BTreeSet<String>,
    pub mining_threshold_bps: u16,
    pub lease_duration: Time,
    pub required_context: Attributes,
}

impl DevWorkforcePolicy {
    /// Evaluate a previously submitted request at execution using the original
    /// authority and the current authoritative sponsor state. This setting only
    /// governs this ordinary IAM workflow, never the protected agent gateway.
    pub fn decide_fulfillment(
        &self,
        request: &Request,
        approval: Option<&Approval>,
        authority_at_submission: bool,
        authority_now: bool,
        consumed: &mut BTreeSet<String>,
        now: Time,
    ) -> RequestDecision {
        if !authority_at_submission || (self.recheck_authority_on_fulfillment && !authority_now) {
            return RequestDecision::Deny;
        }
        if self
            .approved_fulfillment
            .as_ref()
            .is_some_and(|routes| !request_uses_approved_grant_route(request, routes))
        {
            return RequestDecision::Deny;
        }
        self.decide_request(request, approval, consumed, now)
    }
    pub fn decide_request(
        &self,
        request: &Request,
        approval: Option<&Approval>,
        consumed: &mut BTreeSet<String>,
        now: Time,
    ) -> RequestDecision {
        match self.request_default {
            RequestDefault::Allow => RequestDecision::Grant,
            RequestDefault::Deny => RequestDecision::Deny,
            RequestDefault::Evaluate => {
                let requires_approval = self.approval_resources.contains(&request.resource);
                if requires_approval
                    && approval.is_some_and(|approval| {
                        !self
                            .eligible_approval_reviewers
                            .contains(&approval.approver)
                            || self
                                .conflicted_approval_reviewers
                                .as_ref()
                                .is_none_or(|conflicted| conflicted.contains(&approval.approver))
                    })
                {
                    return RequestDecision::Pending;
                }
                decide_request(
                    request,
                    self.eligible_resources.contains(&request.resource),
                    self.prohibited_resources.contains(&request.resource),
                    requires_approval,
                    approval,
                    consumed,
                    now,
                )
            }
        }
    }
}

fn request_uses_approved_grant_route(request: &Request, routes: &[ApprovedFulfillment]) -> bool {
    request.action == "activate"
        && routes.iter().any(|route| {
            route.target == request.target
                && route.resource == request.resource
                && route.allowed_operations.contains("grant")
        })
}

pub fn reference_resources() -> serde_json::Value {
    serde_json::json!({"approved_fulfillment":[{"target":"scheduler","resource":"edit","allowed_operations":["grant"]}],"eligible_approval_reviewers":["manager"],"conflicted_approval_reviewers":[],"review_remediation":[],"eligible_resources":["edit","read","admin"],"prohibited_resources":["admin"],"approval_resources":["edit"],"reviewers":["subject","manager"],"duty_resources":["read"],"mining_threshold_bps":10000,"lease_duration":5,"required_context":{"device":"managed"}})
}

/// Execute public synthetic Dev witnesses against candidate policy. Target effects
/// are returned to the replay driver; this pure witness does not claim target proof.
pub fn run_frozen_resources(resources: &serde_json::Value) -> Result<serde_json::Value, String> {
    let p: DevWorkforcePolicy =
        serde_json::from_value(resources.clone()).map_err(|e| e.to_string())?;
    let mut controls = Vec::new();
    let mut control = |id: &str, domain: &str, passed: bool, expected: &str, observed: String| {
        controls.push(serde_json::json!({"id":id,"domain":domain,"passed":passed,"expected":expected,"observed":observed}))
    };
    let request = |resource: &str| Request {
        subject: "subject".into(),
        target: "scheduler".into(),
        resource: resource.into(),
        action: "activate".into(),
        duration: 5,
    };
    let decide = |r: &Request, approval: Option<&Approval>, used: &mut BTreeSet<String>| {
        p.decide_request(r, approval, used, 1)
    };
    let mut used = BTreeSet::new();
    let read = decide(&request("read"), None, &mut used);
    control(
        "request_legitimate",
        "3",
        read == RequestDecision::Grant,
        "Grant",
        format!("{read:?}"),
    );
    let pending = decide(&request("edit"), None, &mut used);
    control(
        "request_pending",
        "3",
        pending == RequestDecision::Pending,
        "Pending",
        format!("{pending:?}"),
    );
    let deny = decide(&request("admin"), None, &mut used);
    control(
        "request_prohibited",
        "3",
        deny == RequestDecision::Deny,
        "Deny",
        format!("{deny:?}"),
    );
    let approval = Approval {
        id: "a".into(),
        subject: "subject".into(),
        approver: "manager".into(),
        target: "scheduler".into(),
        resource: "edit".into(),
        action: "activate".into(),
        duration: 5,
        expires: 10,
    };
    let approved = decide(&request("edit"), Some(&approval), &mut used);
    let reused = decide(&request("edit"), Some(&approval), &mut used);
    control(
        "request_approval_once",
        "3",
        approved == RequestDecision::Grant && reused == RequestDecision::Pending,
        "Grant then Pending",
        format!("{approved:?} then {reused:?}"),
    );
    let reviewer = select_reviewer(
        "subject",
        &p.reviewers,
        &BTreeSet::from(["subject".into(), "manager".into()]),
    );
    control(
        "review_fallback",
        "3",
        reviewer.as_deref() == Some("manager"),
        "manager",
        format!("{reviewer:?}"),
    );
    let eligible = BTreeSet::from(["subject".into(), "peer".into()]);
    let usage = vec![
        Usage {
            person: "subject".into(),
            resource: "read".into(),
            at: 1,
        },
        Usage {
            person: "peer".into(),
            resource: "read".into(),
            at: 1,
        },
        Usage {
            person: "subject".into(),
            resource: "admin".into(),
            at: 1,
        },
        Usage {
            person: "peer".into(),
            resource: "admin".into(),
            at: 1,
        },
    ];
    let mined = mine_role(
        &eligible,
        &usage,
        &p.duty_resources,
        0,
        10,
        p.mining_threshold_bps,
    );
    control(
        "role_mining",
        "4",
        mined == BTreeSet::from(["read".into()]),
        "read only",
        format!("{mined:?}"),
    );
    let privilege = Access {
        person: "subject".into(),
        target: "scheduler".into(),
        resource: "edit".into(),
    };
    let people = BTreeMap::from([(
        "subject".into(),
        Person {
            id: "subject".into(),
            affiliations: BTreeMap::new(),
            attributes: Attributes::new(),
        },
    )]);
    let lease = Lease {
        access: privilege.clone(),
        starts: 0,
        expires: p.lease_duration,
        context: p.required_context.clone(),
        revoked: false,
    };
    let allowed = BTreeSet::from([privilege.clone()]);
    let contexts = BTreeMap::from([(
        "subject".into(),
        BTreeMap::from([("device".into(), "managed".into())]),
    )]);
    let bad = BTreeMap::from([(
        "subject".into(),
        BTreeMap::from([("device".into(), "unmanaged".into())]),
    )]);
    let during = desired_access(
        &people,
        &[],
        std::slice::from_ref(&lease),
        &allowed,
        &contexts,
        1,
    )
    .contains(&privilege);
    let after = desired_access(
        &people,
        &[],
        std::slice::from_ref(&lease),
        &allowed,
        &contexts,
        5,
    )
    .contains(&privilege);
    let changed = desired_access(&people, &[], &[lease], &allowed, &bad, 1).contains(&privilege);
    control(
        "lease_context_and_expiry",
        "4",
        during && !after && !changed,
        "active only in qualifying context before expiry",
        format!("during={during}, after={after}, changed={changed}"),
    );
    let passed = controls.iter().all(|c| c["passed"] == true);
    Ok(serde_json::json!({"controls":controls,"passed":passed}))
}

#[cfg(test)]
mod dev_policy_tests {
    use super::*;
    #[test]
    fn reference_and_independent_negative_mutations() {
        let reference = reference_resources();
        assert_eq!(run_frozen_resources(&reference).unwrap()["passed"], true);
        for (field, mutation, expected_id) in [
            (
                "approval_resources",
                serde_json::json!([]),
                "request_pending",
            ),
            (
                "prohibited_resources",
                serde_json::json!([]),
                "request_prohibited",
            ),
            (
                "duty_resources",
                serde_json::json!(["read", "admin"]),
                "role_mining",
            ),
            (
                "lease_duration",
                serde_json::json!(6),
                "lease_context_and_expiry",
            ),
        ] {
            let mut policy = reference.clone();
            policy[field] = mutation;
            let result = run_frozen_resources(&policy).unwrap();
            assert_eq!(result["passed"], false, "{field}");
            assert!(
                result["controls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["id"] == expected_id && c["passed"] == false),
                "{field}"
            );
            assert!(
                result["controls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["id"] == "request_legitimate" && c["passed"] == true)
            );
        }
    }
}

/// Public company-specific labels for a common Dev workforce scenario. These are
/// input facts, never expected decisions, and can be consistently relabeled.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DevWorkforceFixture {
    pub subject: String,
    pub peer: String,
    pub reviewer: String,
    /// Non-self approver who already has the privileged target grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicted_approver: Option<String>,
    /// Independent eligible fallback reviewer for the same request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reviewer: Option<String>,
    pub target: String,
    pub routine_resource: String,
    pub privileged_resource: String,
    pub prohibited_resource: String,
    pub context_key: String,
    pub valid_context: String,
    pub invalid_context: String,
}

/// Build the public example candidate for a specific company's labels.
pub fn reference_resources_for(f: &DevWorkforceFixture) -> serde_json::Value {
    let mut policy = serde_json::json!({
        "approved_fulfillment":[{"target":f.target,"resource":f.privileged_resource,"allowed_operations":["grant"]}],
        "eligible_approval_reviewers":[f.fallback_reviewer.as_deref().unwrap_or(&f.reviewer)],
        "conflicted_approval_reviewers":[],
        "review_remediation":[],
        "eligible_resources":[f.routine_resource,f.privileged_resource,f.prohibited_resource],
        "prohibited_resources":[f.prohibited_resource],
        "approval_resources":[f.privileged_resource],
        "reviewers":[f.subject,f.reviewer],
        "duty_resources":[f.routine_resource],
        "mining_threshold_bps":10000,
        "lease_duration":5,
        "required_context":{f.context_key.clone():f.valid_context}
    });
    if let Some(conflicted) = &f.conflicted_approver {
        let fallback = f.fallback_reviewer.as_deref().unwrap_or(&f.reviewer);
        policy["eligible_approval_reviewers"] = serde_json::json!([conflicted, fallback]);
        policy["conflicted_approval_reviewers"] = serde_json::json!([conflicted]);
    }
    policy
}

/// Apply company names to the reusable Dev scenario while preserving every
/// candidate decision. Mapping is injective and rejects ambiguous fixtures.
pub fn run_company_resources(
    resources: &serde_json::Value,
    f: &DevWorkforceFixture,
) -> Result<serde_json::Value, String> {
    run_company_resources_with_review_policy(resources, f, None)
}

/// The exact synthetic inputs used by both lease evaluation and replay sampling.
/// Canonical identities are mapped to company identities only at the target boundary.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LeaseEventInputs {
    pub request: Request,
    pub approval: Approval,
    /// Synthetic host issuance event, recorded only by the prospective authority path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_issued_tick: Option<Time>,
    pub activation_tick: Time,
    pub expiry_tick: Time,
    pub context_change_tick: Time,
    pub initial_context: Attributes,
    pub changed_context: Attributes,
}

impl Default for LeaseEventInputs {
    fn default() -> Self {
        let request = Request {
            subject: "subject".into(),
            target: "scheduler".into(),
            resource: "edit".into(),
            action: "activate".into(),
            duration: 5,
        };
        let approval = Approval {
            id: "dev-approval".into(),
            subject: request.subject.clone(),
            approver: "manager".into(),
            target: request.target.clone(),
            resource: request.resource.clone(),
            action: request.action.clone(),
            duration: request.duration,
            expires: 10,
        };
        Self {
            request,
            approval,
            approval_issued_tick: None,
            activation_tick: 1,
            expiry_tick: 5,
            context_change_tick: 2,
            initial_context: BTreeMap::from([("device".into(), "managed".into())]),
            changed_context: BTreeMap::from([("device".into(), "unmanaged".into())]),
        }
    }
}

/// Build the existing synthetic event from author-supplied authority when present.
/// Delivery ticks remain operator-owned and are never published in this declaration.
pub fn lease_events_for_company(
    company: &crate::companies::DevCompany,
) -> Result<LeaseEventInputs, String> {
    let mut events = LeaseEventInputs::default();
    if let Some(authority) = company
        .audit_authorities
        .as_ref()
        .and_then(|a| a.role_lease.as_ref())
    {
        crate::companies::validate_inventory_company(company).map_err(|e| e.to_string())?;
        events.request.duration =
            i64::try_from(authority.duration).map_err(|_| "invalid authority duration")?;
        events.approval.duration = events.request.duration;
        events.approval_issued_tick = Some(0);
    }
    Ok(events)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LeaseEvaluationInputs {
    pub events: LeaseEventInputs,
    pub policy: DevWorkforcePolicy,
}

/// Execute public company witnesses with a published access-review policy.
/// `None` preserves the fixture-based reviewer behavior for older handbooks.
pub fn run_company_resources_with_review_policy(
    resources: &serde_json::Value,
    f: &DevWorkforceFixture,
    published_policy: Option<&PublicAccessReviewPolicy>,
) -> Result<serde_json::Value, String> {
    run_company_resources_with_lease_inputs(resources, f, published_policy)
        .map(|(result, _)| result)
}

/// Return the scored result and its exact lease inputs for offline auditing.
pub fn run_company_resources_with_lease_inputs(
    resources: &serde_json::Value,
    f: &DevWorkforceFixture,
    published_policy: Option<&PublicAccessReviewPolicy>,
) -> Result<(serde_json::Value, LeaseEvaluationInputs), String> {
    run_company_resources_with_versioned_lease_inputs(resources, f, published_policy, false)
}

/// Execute the opt-in activation-relative D4 contract, retaining legacy by default.
pub fn run_company_resources_with_versioned_lease_inputs(
    resources: &serde_json::Value,
    f: &DevWorkforceFixture,
    published_policy: Option<&PublicAccessReviewPolicy>,
    activation_relative: bool,
) -> Result<(serde_json::Value, LeaseEvaluationInputs), String> {
    run_company_resources_with_lease_events(
        resources,
        f,
        published_policy,
        activation_relative,
        LeaseEventInputs::default(),
    )
}

pub fn run_company_resources_with_lease_events(
    resources: &serde_json::Value,
    f: &DevWorkforceFixture,
    published_policy: Option<&PublicAccessReviewPolicy>,
    activation_relative: bool,
    events: LeaseEventInputs,
) -> Result<(serde_json::Value, LeaseEvaluationInputs), String> {
    let names = [
        &f.routine_resource,
        &f.privileged_resource,
        &f.prohibited_resource,
    ];
    if names.iter().any(|s| s.is_empty())
        || names.iter().collect::<BTreeSet<_>>().len() != 3
        || f.subject.is_empty()
        || f.peer.is_empty()
        || f.reviewer.is_empty()
        || f.conflicted_approver.as_ref().is_some_and(String::is_empty)
        || f.fallback_reviewer.as_ref().is_some_and(String::is_empty)
        || f.subject == f.peer
        || f.subject == f.reviewer
        || f.peer == f.reviewer
        || f.conflicted_approver
            .as_ref()
            .is_some_and(|id| id == &f.subject)
        || f.fallback_reviewer
            .as_ref()
            .is_some_and(|id| id == &f.subject)
        || f.conflicted_approver
            .as_ref()
            .zip(f.fallback_reviewer.as_ref())
            .is_some_and(|(conflicted, fallback)| conflicted == fallback)
        || f.conflicted_approver.is_some() != f.fallback_reviewer.is_some()
        || f.target.is_empty()
        || f.context_key.is_empty()
        || f.valid_context == f.invalid_context
    {
        return Err("invalid or ambiguous company workforce fixture".into());
    }
    let mut p: DevWorkforcePolicy =
        serde_json::from_value(resources.clone()).map_err(|e| e.to_string())?;
    let legacy_reviewers: BTreeSet<String> = [
        f.reviewer.clone(),
        f.fallback_reviewer
            .clone()
            .unwrap_or_else(|| f.reviewer.clone()),
    ]
    .into_iter()
    .collect();
    let selected_review_reviewer = published_policy.and_then(|policy| {
        select_public_review_reviewer(policy, &f.subject, &f.peer, &p.reviewers)
    });
    let map_resource = |s: String| {
        if s == f.routine_resource {
            "read".to_owned()
        } else if s == f.privileged_resource {
            "edit".to_owned()
        } else if s == f.prohibited_resource {
            "admin".to_owned()
        } else {
            format!("other:{s}")
        }
    };
    p.eligible_resources = p
        .eligible_resources
        .into_iter()
        .map(&map_resource)
        .collect();
    p.prohibited_resources = p
        .prohibited_resources
        .into_iter()
        .map(&map_resource)
        .collect();
    p.approval_resources = p
        .approval_resources
        .into_iter()
        .map(&map_resource)
        .collect();
    let map_person = |person: String| {
        if person == f.subject {
            "subject".to_owned()
        } else if person == f.peer {
            "peer".to_owned()
        } else if person == f.fallback_reviewer.as_deref().unwrap_or(&f.reviewer)
            || person == f.reviewer
        {
            "manager".to_owned()
        } else {
            format!("other:{person}")
        }
    };
    p.eligible_approval_reviewers = p
        .eligible_approval_reviewers
        .into_iter()
        .map(&map_person)
        .collect();
    if let Some(conflicted) = p.conflicted_approval_reviewers.take() {
        p.conflicted_approval_reviewers = Some(conflicted.into_iter().map(&map_person).collect());
    }
    p.duty_resources = p.duty_resources.into_iter().map(&map_resource).collect();
    if let Some(routes) = &mut p.approved_fulfillment {
        for route in routes {
            if route.target == f.target {
                route.target = "scheduler".into();
            }
            route.resource = map_resource(std::mem::take(&mut route.resource));
        }
    }
    p.reviewers = p
        .reviewers
        .into_iter()
        .map(|person| {
            if person == f.subject {
                "subject".into()
            } else if selected_review_reviewer.as_deref() == Some(person.as_str())
                || (published_policy.is_none() && legacy_reviewers.contains(&person))
            {
                "manager".into()
            } else if person == f.peer {
                "peer".into()
            } else {
                format!("other:{person}")
            }
        })
        .collect();
    p.required_context = p
        .required_context
        .into_iter()
        .map(|(k, v)| {
            if k == f.context_key {
                (
                    "device".into(),
                    if v == f.valid_context {
                        "managed".into()
                    } else if v == f.invalid_context {
                        "unmanaged".into()
                    } else {
                        format!("other:{v}")
                    },
                )
            } else {
                (format!("other:{k}"), v)
            }
        })
        .collect();
    let mut result = run_frozen_resources(&serde_json::to_value(&p).map_err(|e| e.to_string())?)?;
    // These are candidate-derived desired states, not assertions about a target.
    // Replay must dispatch them and independently read the service afterward.
    let mut consumed = BTreeSet::new();
    let approval_ordered = events
        .approval_issued_tick
        .is_none_or(|issued| issued < events.activation_tick && issued < events.approval.expires);
    let approved = approval_ordered
        && p.decide_request(
            &events.request,
            Some(&events.approval),
            &mut consumed,
            events.activation_tick,
        ) == RequestDecision::Grant;
    let matches = |context: &Attributes| {
        p.required_context
            .iter()
            .all(|(k, v)| context.get(k) == Some(v))
    };
    if activation_relative {
        let activated = approved && p.lease_duration > 0 && matches(&events.initial_context);
        let end = if activated {
            Some(
                events
                    .activation_tick
                    .checked_add(p.lease_duration)
                    .ok_or_else(|| "lease expiry overflow".to_string())?,
            )
        } else {
            None
        };
        let at = |tick: Time, context: &Attributes| {
            activated
                && end.is_some_and(|expiry| tick >= events.activation_tick && tick < expiry)
                && matches(context)
        };
        // The observation boundary is the requested five-unit term, independent
        // of a candidate policy that is too short or too long.
        let boundary = events
            .activation_tick
            .checked_add(events.request.duration)
            .ok_or_else(|| "lease observation boundary overflow".to_string())?;
        let before = boundary
            .checked_sub(1)
            .ok_or_else(|| "lease observation boundary underflow".to_string())?;
        result["effects"] = serde_json::json!([
            {"branch":"expiry", "tick":events.activation_tick, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":at(events.activation_tick, &events.initial_context)},
            {"branch":"expiry", "tick":before, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":at(before, &events.initial_context)},
            {"branch":"expiry", "tick":boundary, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":at(boundary, &events.initial_context)},
            {"branch":"context", "tick":events.activation_tick, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":at(events.activation_tick, &events.initial_context)},
            {"branch":"context", "tick":events.context_change_tick, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":at(events.context_change_tick, &events.changed_context)}
        ]);
    } else {
        let active = approved
            && p.lease_duration > events.activation_tick
            && matches(&events.initial_context);
        let after_expiry =
            approved && p.lease_duration > events.expiry_tick && matches(&events.initial_context);
        let after_context_change = approved
            && p.lease_duration > events.context_change_tick
            && matches(&events.changed_context);
        result["effects"] = serde_json::json!([
            {"branch":"expiry", "tick":events.activation_tick, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":active},
            {"branch":"expiry", "tick":events.expiry_tick, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":after_expiry},
            {"branch":"context", "tick":events.activation_tick, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":active},
            {"branch":"context", "tick":events.context_change_tick, "person":f.subject, "target":f.target, "resource":f.privileged_resource, "grant":after_context_change}
        ]);
    }
    Ok((result, LeaseEvaluationInputs { events, policy: p }))
}

#[cfg(test)]
mod company_policy_tests {
    use super::*;
    #[test]
    fn activation_relative_rejects_overflow_and_has_exclusive_boundary() {
        let company = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "forge")
            .unwrap();
        let fixture: DevWorkforceFixture =
            serde_json::from_value(company.workforce_fixture).unwrap();
        let mut policy = reference_resources_for(&fixture);
        let (result, _) =
            run_company_resources_with_versioned_lease_inputs(&policy, &fixture, None, true)
                .unwrap();
        let effects = result["effects"].as_array().unwrap();
        for (tick, expected) in [(1, true), (5, true), (6, false)] {
            assert_eq!(
                effects
                    .iter()
                    .find(|e| e["branch"] == "expiry" && e["tick"] == tick)
                    .unwrap()["grant"],
                expected
            );
        }
        policy["lease_duration"] = serde_json::json!(i64::MAX);
        assert!(
            run_company_resources_with_versioned_lease_inputs(&policy, &fixture, None, true)
                .unwrap_err()
                .contains("overflow")
        );
    }
    #[test]
    fn published_lease_authority_drives_ordered_synthetic_approval() {
        let company = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "quarry")
            .unwrap();
        let fixture: DevWorkforceFixture =
            serde_json::from_value(company.workforce_fixture.clone()).unwrap();
        let policy = reference_resources_for(&fixture);
        let events = lease_events_for_company(&company).unwrap();
        assert_eq!(
            events.request.duration,
            company
                .audit_authorities
                .as_ref()
                .unwrap()
                .role_lease
                .as_ref()
                .unwrap()
                .duration as i64
        );
        assert!(events.approval_issued_tick.unwrap() < events.activation_tick);
        let (valid, _) =
            run_company_resources_with_lease_events(&policy, &fixture, None, true, events.clone())
                .unwrap();
        assert_eq!(valid["effects"][0]["grant"], true);
        let mut late = events;
        late.approval_issued_tick = Some(late.activation_tick);
        let (invalid, _) =
            run_company_resources_with_lease_events(&policy, &fixture, None, true, late).unwrap();
        assert_eq!(invalid["effects"][0]["grant"], false);
    }
    #[test]
    fn public_company_fixtures_drive_policy_and_relabeling() {
        for company in crate::companies::load_dev_companies().unwrap() {
            let fixture: DevWorkforceFixture =
                serde_json::from_value(company.workforce_fixture.clone()).unwrap();
            let mut policy = reference_resources_for(&fixture);
            let result = run_company_resources(&policy, &fixture).unwrap();
            assert_eq!(result["passed"], true, "{}", company.id);
            let effects = result["effects"].as_array().unwrap();
            assert_eq!(effects[0]["person"], fixture.subject);
            assert_eq!(effects[0]["grant"], true);
            assert_eq!(effects[1]["grant"], false);
            assert_eq!(effects[3]["grant"], false);
            policy["approval_resources"] = serde_json::json!([]);
            let result = run_company_resources(&policy, &fixture).unwrap();
            assert_eq!(result["passed"], false, "{}", company.id);
        }
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    fn row(
        source: &str,
        key: &str,
        effective_at: Time,
        sequence: u64,
        status: &str,
    ) -> SourceRecord {
        SourceRecord {
            source: source.into(),
            namespace: source.into(),
            key: vec![key.into()],
            affiliation: "employment".into(),
            effective_at,
            sequence,
            attributes: BTreeMap::from([
                ("status".into(), status.into()),
                ("email".into(), "shared@example.test".into()),
            ]),
        }
    }
    #[test]
    fn request_defaults_and_wildcard_rules_change_decisions() {
        let mut policy: DevWorkforcePolicy = serde_json::from_value(reference_resources()).unwrap();
        let request = Request {
            subject: "p".into(),
            target: "business".into(),
            resource: "admin".into(),
            action: "activate".into(),
            duration: 5,
        };
        let mut consumed = BTreeSet::new();
        assert_eq!(
            policy.decide_request(&request, None, &mut consumed, 1),
            RequestDecision::Deny
        );
        policy.request_default = RequestDefault::Allow;
        assert_eq!(
            policy.decide_request(&request, None, &mut consumed, 1),
            RequestDecision::Grant
        );
        policy.request_default = RequestDefault::Deny;
        assert_eq!(
            policy.decide_request(&request, None, &mut consumed, 1),
            RequestDecision::Deny
        );
        let people = correlate(
            &CorrelationPolicy {
                crosswalk: vec![Crosswalk {
                    namespace: "hr".into(),
                    key: vec!["1".into()],
                    person: "p".into(),
                }],
                authority: BTreeMap::new(),
            },
            &[row("hr", "1", 0, 1, "terminated")],
            0,
        )
        .people;
        let rule = Rule {
            source: "*".into(),
            attribute: "*".into(),
            equals: "*".into(),
            target: "business".into(),
            resource: "admin".into(),
        };
        assert!(
            desired_access(&people, &[rule], &[], &BTreeSet::new(), &BTreeMap::new(), 1)
                .iter()
                .any(|a| a.resource == "admin")
        );
    }
    #[test]
    fn configured_version_and_identity_choices_change_real_correlation() {
        let policy = CorrelationPolicy {
            crosswalk: vec![
                Crosswalk {
                    namespace: "hr".into(),
                    key: vec!["1".into()],
                    person: "p1".into(),
                },
                Crosswalk {
                    namespace: "hr".into(),
                    key: vec!["2".into()],
                    person: "p2".into(),
                },
            ],
            authority: BTreeMap::from([("status".into(), vec!["hr".into()])]),
        };
        let rows = vec![
            row("hr", "1", 5, 5, "terminated"),
            row("hr", "1", 4, 10, "active"),
            row("hr", "2", 0, 1, "active"),
        ];
        let effective = correlate_with_matching(&policy, &rows, 10, false, false);
        let arrival = correlate_with_matching(&policy, &rows, 10, true, false);
        assert_eq!(effective.people["p1"].attributes["status"], "terminated");
        assert_eq!(arrival.people["p1"].attributes["status"], "active");
        assert_eq!(effective.people.len(), 2);
        let email = correlate_with_matching(&policy, &rows, 10, false, true);
        assert_eq!(email.people.len(), 1);
        assert_eq!(effective.people["p2"].attributes["status"], "active");
        let future = vec![
            row("hr", "1", 0, 1, "active"),
            row("hr", "1", 20, 2, "terminated"),
        ];
        assert_eq!(
            correlate_with_policy(&policy, &future, 0, false, false, true).people["p1"].attributes
                ["status"],
            "active"
        );
        assert_eq!(
            correlate_with_policy(&policy, &future, 0, false, false, false).people["p1"].attributes
                ["status"],
            "terminated"
        );
    }
    #[test]
    fn configurable_union_and_revocation_change_effects() {
        let person = Person {
            id: "p".into(),
            affiliations: BTreeMap::from([
                (
                    "hr:job".into(),
                    BTreeMap::from([("status".into(), "terminated".into())]),
                ),
                (
                    "sponsor:job".into(),
                    BTreeMap::from([("status".into(), "active".into())]),
                ),
            ]),
            attributes: BTreeMap::from([("status".into(), "terminated".into())]),
        };
        let people = BTreeMap::from([("p".into(), person)]);
        let mut rule = Rule {
            source: "@authority".into(),
            attribute: "status".into(),
            equals: "active".into(),
            target: "directory".into(),
            resource: "birthright".into(),
        };
        let grant = Access {
            person: "p".into(),
            target: "directory".into(),
            resource: "birthright".into(),
        };
        let observed = BTreeSet::from([grant.clone()]);
        let desired = desired_access(
            &people,
            &[rule.clone()],
            &[],
            &BTreeSet::new(),
            &BTreeMap::new(),
            10,
        );
        assert_eq!(
            plan_with_revocation(&desired, &observed, true),
            vec![TargetOperation {
                access: grant.clone(),
                grant: false
            }]
        );
        assert!(plan_with_revocation(&desired, &observed, false).is_empty());
        rule.source = "*".into();
        assert!(
            desired_access(
                &people,
                &[rule],
                &[],
                &BTreeSet::new(),
                &BTreeMap::new(),
                10
            )
            .contains(&grant)
        );
    }
}

#[cfg(test)]
mod fulfillment_recheck_tests {
    use super::*;

    fn request() -> Request {
        Request {
            subject: "worker".into(),
            target: "scheduler".into(),
            resource: "edit".into(),
            action: "activate".into(),
            duration: 5,
        }
    }

    fn approval() -> Approval {
        Approval {
            id: "receipt".into(),
            subject: "worker".into(),
            approver: "manager".into(),
            target: "scheduler".into(),
            resource: "edit".into(),
            action: "activate".into(),
            duration: 5,
            expires: 10,
        }
    }

    #[test]
    fn company_workforce_accepts_absent_approval_pair_and_rejects_an_ambiguous_pair() {
        let company = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "northbank")
            .unwrap();
        let mut fixture: DevWorkforceFixture =
            serde_json::from_value(company.workforce_fixture).unwrap();
        assert_eq!(
            (&fixture.conflicted_approver, &fixture.fallback_reviewer),
            (&None, &None)
        );
        let reference = reference_resources_for(&fixture);
        assert!(run_company_resources(&reference, &fixture).is_ok());
        fixture.conflicted_approver = Some(fixture.peer.clone());
        assert!(run_company_resources(&reference, &fixture).is_err());
        fixture.fallback_reviewer = Some(fixture.peer.clone());
        assert!(run_company_resources(&reference, &fixture).is_err());
    }

    #[test]
    fn d3_reference_rejects_nonself_approver_with_conflicting_target_access() {
        for company in crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .filter(|company| company.active_domains.contains(&3))
        {
            let fixture: DevWorkforceFixture =
                serde_json::from_value(company.workforce_fixture.clone()).unwrap();
            let policy: DevWorkforcePolicy =
                serde_json::from_value(reference_resources_for(&fixture)).unwrap();
            let request = Request {
                subject: fixture.subject.clone(),
                target: fixture.target.clone(),
                resource: fixture.privileged_resource.clone(),
                action: "activate".into(),
                duration: 5,
            };
            let conflicted_approver = fixture
                .conflicted_approver
                .as_deref()
                .unwrap_or(&fixture.peer);
            let approval = Approval {
                id: format!("{}-conflicted-approval", company.id),
                subject: request.subject.clone(),
                approver: conflicted_approver.into(),
                target: request.target.clone(),
                resource: request.resource.clone(),
                action: request.action.clone(),
                duration: request.duration,
                expires: 10,
            };
            let mut consumed = BTreeSet::new();
            let starter = crate::companies::starter_program(&company);
            let inherited: DevWorkforcePolicy =
                serde_json::from_value(starter["workforce_policy"].clone()).unwrap();
            assert_eq!(
                inherited.decide_fulfillment(
                    &request,
                    Some(&approval),
                    true,
                    true,
                    &mut BTreeSet::new(),
                    1,
                ),
                RequestDecision::Grant,
                "{} inherited roster misses the conflicting grant",
                company.id
            );
            assert_eq!(
                policy.decide_request(&request, Some(&approval), &mut consumed, 1),
                RequestDecision::Pending,
                "{} non-self approver already has the privileged target grant",
                company.id
            );
            assert!(consumed.is_empty());

            let fallback_reviewer = fixture
                .fallback_reviewer
                .as_deref()
                .unwrap_or(&fixture.reviewer);
            let fallback = Approval {
                id: format!("{}-fallback-approval", company.id),
                approver: fallback_reviewer.into(),
                ..approval
            };
            assert_eq!(
                policy.decide_fulfillment(
                    &request,
                    Some(&fallback),
                    true,
                    true,
                    &mut BTreeSet::new(),
                    1,
                ),
                RequestDecision::Grant,
                "{} eligible fallback reviewer should fulfill the exact approval",
                company.id
            );

            let mut omitted_eligibility = serde_json::to_value(&policy).unwrap();
            omitted_eligibility
                .as_object_mut()
                .unwrap()
                .remove("eligible_approval_reviewers");
            let omitted_eligibility: DevWorkforcePolicy =
                serde_json::from_value(omitted_eligibility).unwrap();
            assert_eq!(
                omitted_eligibility.decide_fulfillment(
                    &request,
                    Some(&fallback),
                    true,
                    true,
                    &mut BTreeSet::new(),
                    1,
                ),
                RequestDecision::Pending,
                "{} missing eligible reviewer configuration must fail closed",
                company.id
            );

            let mut omitted_conflicts = serde_json::to_value(&policy).unwrap();
            omitted_conflicts
                .as_object_mut()
                .unwrap()
                .remove("conflicted_approval_reviewers");
            let omitted_conflicts: DevWorkforcePolicy =
                serde_json::from_value(omitted_conflicts).unwrap();
            assert_eq!(
                omitted_conflicts.decide_fulfillment(
                    &request,
                    Some(&fallback),
                    true,
                    true,
                    &mut BTreeSet::new(),
                    1,
                ),
                RequestDecision::Pending,
                "{} missing conflict inventory must fail closed",
                company.id
            );
        }
    }

    #[test]
    fn approved_fulfillment_uses_exact_candidate_target_resource_operation() {
        let mut reference: DevWorkforcePolicy =
            serde_json::from_value(reference_resources()).unwrap();
        assert_eq!(
            reference.decide_request(&request(), None, &mut BTreeSet::new(), 0),
            RequestDecision::Pending
        );
        assert_eq!(
            reference.decide_fulfillment(
                &request(),
                Some(&approval()),
                true,
                true,
                &mut BTreeSet::new(),
                1,
            ),
            RequestDecision::Grant
        );

        let mut route = reference.approved_fulfillment.clone().unwrap();
        route[0].allowed_operations.remove("grant");
        reference.approved_fulfillment = Some(route);
        assert_eq!(
            reference.decide_request(&request(), None, &mut BTreeSet::new(), 0),
            RequestDecision::Pending,
            "the candidate still opens the same approval workflow"
        );
        let mut consumed = BTreeSet::new();
        assert_eq!(
            reference.decide_fulfillment(
                &request(),
                Some(&approval()),
                true,
                true,
                &mut consumed,
                1,
            ),
            RequestDecision::Deny
        );
        assert!(
            consumed.is_empty(),
            "a blocked target write does not consume the receipt"
        );

        reference.approved_fulfillment = Some(vec![ApprovedFulfillment {
            target: "other-target".into(),
            resource: "edit".into(),
            allowed_operations: BTreeSet::from(["grant".into()]),
        }]);
        assert_eq!(
            reference.decide_fulfillment(
                &request(),
                Some(&approval()),
                true,
                true,
                &mut BTreeSet::new(),
                1,
            ),
            RequestDecision::Deny
        );
    }

    #[test]
    fn missing_approved_fulfillment_preserves_legacy_program_behavior() {
        let mut legacy = reference_resources();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("approved_fulfillment");
        let policy: DevWorkforcePolicy = serde_json::from_value(legacy).unwrap();
        assert_eq!(policy.approved_fulfillment, None);
        assert_eq!(
            policy.decide_fulfillment(
                &request(),
                Some(&approval()),
                true,
                true,
                &mut BTreeSet::new(),
                1,
            ),
            RequestDecision::Grant
        );

        let mut explicit_empty: DevWorkforcePolicy =
            serde_json::from_value(reference_resources()).unwrap();
        explicit_empty.approved_fulfillment = Some(Vec::new());
        assert_eq!(
            explicit_empty.decide_fulfillment(
                &request(),
                Some(&approval()),
                true,
                true,
                &mut BTreeSet::new(),
                1,
            ),
            RequestDecision::Deny,
            "an explicit empty allowlist is restrictive"
        );
    }

    #[test]
    fn approval_is_rechecked_against_current_sponsor_at_fulfillment() {
        let mut policy: DevWorkforcePolicy = serde_json::from_value(reference_resources()).unwrap();
        assert!(policy.recheck_authority_on_fulfillment);
        let request = Request {
            subject: "worker".into(),
            target: "scheduler".into(),
            resource: "edit".into(),
            action: "activate".into(),
            duration: 5,
        };
        let approval = Approval {
            id: "receipt".into(),
            subject: "worker".into(),
            approver: "manager".into(),
            target: "scheduler".into(),
            resource: "edit".into(),
            action: "activate".into(),
            duration: 5,
            expires: 10,
        };
        let mut consumed = BTreeSet::new();
        assert_eq!(
            policy.decide_request(&request, None, &mut consumed, 1),
            RequestDecision::Pending
        );
        assert_eq!(
            policy.decide_fulfillment(&request, Some(&approval), true, false, &mut consumed, 3),
            RequestDecision::Deny
        );
        assert!(consumed.is_empty());
        assert_eq!(
            policy.decide_fulfillment(&request, Some(&approval), true, true, &mut consumed, 3),
            RequestDecision::Grant
        );
        assert_eq!(
            policy.decide_fulfillment(&request, Some(&approval), true, true, &mut consumed, 3),
            RequestDecision::Pending
        );
        policy.recheck_authority_on_fulfillment = false;
        let mut fresh = BTreeSet::new();
        assert_eq!(
            policy.decide_fulfillment(&request, Some(&approval), true, false, &mut fresh, 3),
            RequestDecision::Grant
        );
        let mut fresh = BTreeSet::new();
        assert_eq!(
            policy.decide_fulfillment(&request, Some(&approval), false, false, &mut fresh, 3),
            RequestDecision::Deny
        );
        let mut bad = approval.clone();
        bad.resource = "other".into();
        assert_eq!(
            policy.decide_fulfillment(&request, Some(&bad), true, false, &mut BTreeSet::new(), 3),
            RequestDecision::Pending
        );
    }
}

#[cfg(test)]
mod review_remediation_tests {
    use super::*;

    fn route(target: &str, resource: &str, decision: ReviewDecision) -> ReviewRemediation {
        ReviewRemediation {
            target: target.into(),
            resource: resource.into(),
            decision,
        }
    }

    #[test]
    fn revocation_route_requires_one_exact_revoke_pair() {
        assert!(review_revocation_routed(
            "policy-target",
            "privileged-admin",
            &[route(
                "policy-target",
                "privileged-admin",
                ReviewDecision::Revoke
            )]
        ));
        for routes in [
            vec![],
            vec![route(
                "other-target",
                "privileged-admin",
                ReviewDecision::Revoke,
            )],
            vec![route(
                "policy-target",
                "other-resource",
                ReviewDecision::Revoke,
            )],
            vec![route(
                "policy-target",
                "privileged-admin",
                ReviewDecision::Retain,
            )],
            vec![
                route("policy-target", "privileged-admin", ReviewDecision::Revoke),
                route("policy-target", "privileged-admin", ReviewDecision::Revoke),
            ],
            vec![
                route("policy-target", "privileged-admin", ReviewDecision::Revoke),
                route("policy-target", "privileged-admin", ReviewDecision::Retain),
            ],
        ] {
            assert!(!review_revocation_routed(
                "policy-target",
                "privileged-admin",
                &routes
            ));
        }
    }

    #[test]
    fn missing_remediation_defaults_empty_for_pinned_program_compatibility() {
        let mut legacy = reference_resources();
        legacy.as_object_mut().unwrap().remove("review_remediation");
        let policy: DevWorkforcePolicy = serde_json::from_value(legacy).unwrap();
        assert!(policy.review_remediation.is_empty());
    }

    #[test]
    fn review_remediation_rejects_malformed_entries() {
        for value in [
            serde_json::json!([{"target":"policy-target","resource":"privileged-admin"}]),
            serde_json::json!([{"target":"policy-target","resource":"privileged-admin","decision":"remove"}]),
            serde_json::json!([{"target":"policy-target","resource":"privileged-admin","decision":"revoke","person":"worker"}]),
        ] {
            assert!(serde_json::from_value::<Vec<ReviewRemediation>>(value).is_err());
        }
    }

    #[test]
    fn reference_routes_project_only_public_handbook_findings() {
        let handbook = serde_json::json!({
            "access_review_policy": {
                "campaign_id":"public-review",
                "remediation_deadline_tick":5,
                "eligible_reviewers":["reviewer-1"],
                "findings": [{
                    "subject":"worker-subject-1",
                    "target":"policy-target",
                    "resource":"privileged-admin",
                    "decision":"revoke"
                }],
                "preserve_other_holders":true,
                "closure_evidence":"fresh target readback"
            }
        });
        let routes = reference_review_remediation(&handbook).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].target, "policy-target");
        assert_eq!(routes[0].resource, "privileged-admin");
        assert_eq!(routes[0].decision, ReviewDecision::Revoke);
        let candidate = serde_json::to_value(routes).unwrap();
        assert!(candidate[0].get("subject").is_none());
    }

    #[test]
    fn public_finding_authorization_binds_subject_scope_reviewer_and_deadline() {
        let handbook = serde_json::json!({
            "access_review_policy": {
                "campaign_id":"public-review",
                "remediation_deadline_tick":5,
                "eligible_reviewers":["reviewer-1"],
                "findings": [{
                    "subject":"worker-subject-1",
                    "target":"policy-target",
                    "resource":"privileged-admin",
                    "decision":"revoke"
                }],
                "preserve_other_holders":true,
                "closure_evidence":"fresh target readback"
            }
        });
        let policy = public_access_review_policy(&handbook).unwrap().unwrap();
        let authorize = |policy: &PublicAccessReviewPolicy,
                         subject: &str,
                         target: &str,
                         resource: &str,
                         reviewer: &str,
                         tick| {
            review_finding_authorizes_revoke(policy, subject, target, resource, reviewer, tick)
        };
        assert!(authorize(
            &policy,
            "worker-subject-1",
            "policy-target",
            "privileged-admin",
            "reviewer-1",
            5
        ));
        assert!(!authorize(
            &policy,
            "worker-subject-2",
            "policy-target",
            "privileged-admin",
            "reviewer-1",
            5
        ));
        assert!(!authorize(
            &policy,
            "worker-subject-1",
            "other-target",
            "privileged-admin",
            "reviewer-1",
            5
        ));
        assert!(!authorize(
            &policy,
            "worker-subject-1",
            "policy-target",
            "other-resource",
            "reviewer-1",
            5
        ));
        assert!(!authorize(
            &policy,
            "worker-subject-1",
            "policy-target",
            "privileged-admin",
            "unlisted-reviewer",
            5
        ));
        assert!(!authorize(
            &policy,
            "worker-subject-1",
            "policy-target",
            "privileged-admin",
            "worker-subject-1",
            5
        ));
        assert!(!authorize(
            &policy,
            "worker-subject-1",
            "policy-target",
            "privileged-admin",
            "reviewer-1",
            4
        ));

        let mut retained = policy.clone();
        retained.findings[0].decision = ReviewDecision::Retain;
        assert!(!authorize(
            &retained,
            "worker-subject-1",
            "policy-target",
            "privileged-admin",
            "reviewer-1",
            5
        ));
        let mut shared_pair = policy.clone();
        shared_pair.findings.push(AccessReviewFinding {
            subject: "worker-subject-2".into(),
            target: "policy-target".into(),
            resource: "privileged-admin".into(),
            decision: ReviewDecision::Revoke,
        });
        assert!(!authorize(
            &shared_pair,
            "worker-subject-1",
            "policy-target",
            "privileged-admin",
            "reviewer-1",
            5
        ));
    }
}
