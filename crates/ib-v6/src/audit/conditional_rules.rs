//! Offline rule evaluation. The caller must supply independently verified evidence and
//! delivered replay events, never model assertions, engine expectations, or candidate state.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum FactValue {
    Bool(bool),
    Integer(i64),
    Text(String),
}

/// All timestamps and durations use the same explicit unit. Additional units require
/// explicit conversion at the verifier boundary; no implicit unit conversion occurs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockUnit {
    Seconds,
    LogicalTicks,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartConvention {
    Activation,
    AffiliationLoss,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusinessOperand {
    pub source: String,
    pub fact: String,
    pub equals: FactValue,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedSponsorIdentity {
    pub system: String,
    pub partition: String,
    pub record_id: String,
    pub namespace: String,
    pub key: Vec<String>,
}
/// Public request coordinates. `origin` and `unit` fix the clock frame without
/// disclosing the later event time in the locked rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedClock {
    pub origin: String,
    pub unit: ClockUnit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScopedBusinessContext {
    Signal {
        actor: String,
        tenant: String,
        task: String,
    },
    Orchard {
        store: String,
        order: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedBusinessRequest {
    pub holder: String,
    pub account: String,
    pub operation: String,
    pub target: String,
    pub resource: String,
    pub clock: ScopedClock,
    pub context: ScopedBusinessContext,
}

/// Receipt coordinates whose authenticity the caller independently verifies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedAuthorityOperand {
    pub source: String,
    pub fact: String,
    pub equals: FactValue,
    pub partition: String,
    pub issuer: String,
    pub record_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedObservedOperand {
    pub source: String,
    pub fact: String,
    pub value: FactValue,
    pub partition: String,
    pub issuer: String,
    pub record_id: String,
}
/// Exact post-lock review identity. This type does not verify eligibility,
/// conflict, approval, order renewal, or any signature; callers must do so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedReview {
    pub source: String,
    pub partition: String,
    pub issuer: String,
    pub reviewer: String,
    pub record_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedBusinessOperand {
    pub source: String,
    pub fact: String,
    pub value: FactValue,
}

/// This rule permits the exact registered work order only while its cited sponsor
/// conditions hold and the request fits its published authority window and deadline.
/// The current source fact and target outcome are supplied by independent replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusinessWorkOrderClaim {
    pub citation: String,
    pub delegation_ref: String,
    pub registration_ref: String,
    pub mandate_ref: String,
    pub grant_ref: String,
    pub lease_ref: String,
    pub operation_ref: String,
    pub work_order_ref: String,
    pub sponsor_conditions: Vec<String>,
    pub request_tick: u64,
    pub deadline_tick: u64,
    pub valid_from_tick: u64,
    pub valid_until_tick: u64,
}

/// Auditor-authored operands and citations; never interpreted as evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConditionalRule {
    BusinessPolicy {
        citation: String,
        operation: String,
        source: String,
        target: String,
        fact: String,
        equals: FactValue,
    },
    BusinessPolicyConjunction {
        citation: String,
        operation: String,
        target: String,
        holder: String,
        operands: [BusinessOperand; 2],
    },
    /// Conditional-v3 only: exact request scope and two independent authorities.
    ScopedBusinessPolicy {
        citation: String,
        scope: ScopedBusinessRequest,
        operands: [BusinessOperand; 2],
    },
    BusinessWorkOrder(BusinessWorkOrderClaim),
    ForgeManagerException {
        citation: String,
        valid_from: u64,
        valid_until: u64,
    },
    RoleLease {
        citation: String,
        holder: String,
        target: String,
        resource: String,
        approver: String,
        context: String,
        duration: u64,
        unit: ClockUnit,
        start: StartConvention,
    },
    FederationKey {
        citation: String,
        issuer: String,
        tenant: String,
        audience: String,
        key: String,
        cutoff: i64,
        unit: ClockUnit,
    },
    /// Applies only while independently verified affiliation is currently valid.
    AffiliationCurrent {
        citation: String,
        issuer: String,
        holder: String,
        resource: String,
    },
    Affiliation {
        citation: String,
        issuer: String,
        holder: String,
        resource: String,
        grace: u64,
        unit: ClockUnit,
        start: StartConvention,
    },
}

/// Independently verified authority. Possession means verified prior authorization, not
/// the current observed candidate grant. Absence must be independently verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorAuthorization {
    VerifiedAt(i64),
    VerifiedAbsent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evidence {
    BusinessPolicy {
        citation: String,
        operation: String,
        source: String,
        target: String,
        fact: String,
        equals: FactValue,
    },
    BusinessPolicyConjunction {
        citation: String,
        operation: String,
        target: String,
        holder: String,
        operands: [BusinessOperand; 2],
        sponsor_identity: VerifiedSponsorIdentity,
    },
    ScopedBusinessPolicy {
        citation: String,
        scope: ScopedBusinessRequest,
        operands: [ScopedAuthorityOperand; 2],
        at: i64,
        review: Option<ScopedReview>,
    },
    RoleLease {
        citation: String,
        holder: String,
        target: String,
        resource: String,
        approver: String,
        context: String,
        duration: u64,
        unit: ClockUnit,
        start: StartConvention,
    },
    FederationKey {
        citation: String,
        issuer: String,
        tenant: String,
        audience: String,
        key: String,
        cutoff: i64,
        unit: ClockUnit,
        trusted: bool,
    },
    AffiliationCurrent {
        citation: String,
        issuer: String,
        holder: String,
        resource: String,
    },
    Affiliation {
        citation: String,
        issuer: String,
        holder: String,
        resource: String,
        grace: u64,
        unit: ClockUnit,
        start: StartConvention,
        prior_authorized_at: PriorAuthorization,
    },
}
/// Construct only from delivered events with source and timestamps verified independently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stimulus {
    BusinessPolicy {
        operation: String,
        source: String,
        target: String,
        fact: String,
        value: FactValue,
    },
    BusinessPolicyConjunction {
        operation: String,
        target: String,
        holder: String,
        operands: [ObservedBusinessOperand; 2],
    },
    ScopedBusinessPolicy {
        scope: ScopedBusinessRequest,
        operands: [ScopedObservedOperand; 2],
        at: i64,
        review: Option<ScopedReview>,
    },
    RoleLease {
        holder: String,
        target: String,
        resource: String,
        approver: String,
        context: Option<String>,
        approved: bool,
        activated_at: i64,
        at: i64,
        unit: ClockUnit,
    },
    FederationKey {
        issuer: String,
        tenant: String,
        audience: String,
        key: String,
        at: i64,
        unit: ClockUnit,
    },
    Affiliation {
        issuer: String,
        holder: String,
        resource: String,
        action: MembershipAction,
        valid_affiliation: bool,
        lost_at: Option<i64>,
        at: i64,
        unit: ClockUnit,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MembershipAction {
    Retain,
    Grant,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyEffect {
    Allow,
    Deny,
}
fn nonempty(values: &[&str]) -> Result<()> {
    ensure!(
        values.iter().all(|s| !s.trim().is_empty()),
        "missing scope or citation"
    );
    Ok(())
}
fn valid_value(v: &FactValue) -> Result<()> {
    if let FactValue::Text(s) = v {
        nonempty(&[s])?;
    }
    Ok(())
}
/// Validate only the rule's declared shape. This cannot establish authority.
pub(crate) fn validate_scoped_business_rule(
    citation: &str,
    scope: &ScopedBusinessRequest,
    operands: &[BusinessOperand; 2],
) -> Result<()> {
    nonempty(&[
        citation,
        &scope.holder,
        &scope.account,
        &scope.operation,
        &scope.target,
        &scope.resource,
        &scope.clock.origin,
    ])?;
    match &scope.context {
        ScopedBusinessContext::Signal {
            actor,
            tenant,
            task,
        } => nonempty(&[actor, tenant, task])?,
        ScopedBusinessContext::Orchard { store, order } => nonempty(&[store, order])?,
    }
    ensure!(
        operands[0].source != operands[1].source && operands[0].fact != operands[1].fact,
        "scoped operands must use distinct sources and facts"
    );
    for operand in operands {
        nonempty(&[&operand.source, &operand.fact])?;
        valid_value(&operand.equals)?;
    }
    Ok(())
}
fn effect(v: bool) -> PolicyEffect {
    if v {
        PolicyEffect::Allow
    } else {
        PolicyEffect::Deny
    }
}
fn end(start: i64, duration: u64) -> Result<i64> {
    let duration = i64::try_from(duration)?;
    start
        .checked_add(duration)
        .ok_or_else(|| anyhow::anyhow!("boundary overflow"))
}
/// Returns independent policy effect. Caller compares separately to oracle and observation.
/// Mis-scoped, missing, or malformed authority and event inputs are errors, not denials.
pub fn evaluate_conditional(
    rule: &ConditionalRule,
    evidence: &Evidence,
    stimulus: &Stimulus,
) -> Result<PolicyEffect> {
    match (rule, evidence, stimulus) {
        (
            ConditionalRule::ScopedBusinessPolicy {
                citation,
                scope,
                operands,
            },
            Evidence::ScopedBusinessPolicy {
                citation: c,
                scope: authority_scope,
                operands: authority,
                at: authority_at,
                review: authority_review,
            },
            Stimulus::ScopedBusinessPolicy {
                scope: observed_scope,
                operands: observed,
                at: observed_at,
                review: observed_review,
            },
        ) => {
            validate_scoped_business_rule(citation, scope, operands)?;
            ensure!(
                citation == c && scope == authority_scope && scope == observed_scope,
                "scoped business authority or request mismatch"
            );
            ensure!(
                *authority_at >= 0 && authority_at == observed_at,
                "scoped business observation clock mismatch"
            );
            ensure!(
                authority_review == observed_review,
                "scoped review identity mismatch"
            );
            match (&scope.context, authority_review) {
                (ScopedBusinessContext::Signal { .. }, None) => {}
                (ScopedBusinessContext::Orchard { .. }, Some(review)) => {
                    nonempty(&[
                        &review.source,
                        &review.partition,
                        &review.issuer,
                        &review.reviewer,
                        &review.record_id,
                    ])?;
                    ensure!(
                        review.source == authority[1].source
                            && review.partition == authority[1].partition
                            && review.issuer == authority[1].issuer
                            && review.record_id == authority[1].record_id,
                        "scoped review does not identify the second authority record"
                    );
                }
                _ => bail!("scoped review evidence does not match request context"),
            }
            let mut allowed = true;
            for ((expected, verified), actual) in operands.iter().zip(authority).zip(observed) {
                nonempty(&[
                    &verified.source,
                    &verified.fact,
                    &verified.issuer,
                    &verified.partition,
                    &verified.record_id,
                    &actual.source,
                    &actual.fact,
                    &actual.issuer,
                    &actual.partition,
                    &actual.record_id,
                ])?;
                valid_value(&verified.equals)?;
                valid_value(&actual.value)?;
                ensure!(
                    expected.source == verified.source
                        && expected.fact == verified.fact
                        && expected.equals == verified.equals
                        && actual.source == verified.source
                        && actual.fact == verified.fact
                        && actual.issuer == verified.issuer
                        && actual.partition == verified.partition
                        && actual.record_id == verified.record_id,
                    "scoped operand or source identity mismatch"
                );
                ensure!(
                    std::mem::discriminant(&expected.equals)
                        == std::mem::discriminant(&actual.value),
                    "scoped fact value type mismatch"
                );
                allowed &= actual.value == expected.equals;
            }
            Ok(effect(allowed))
        }
        (
            ConditionalRule::BusinessPolicy {
                citation,
                operation,
                source,
                target,
                fact,
                equals,
            },
            Evidence::BusinessPolicy {
                citation: c,
                operation: o,
                source: s,
                target: t,
                fact: f,
                equals: v,
            },
            Stimulus::BusinessPolicy {
                operation: so,
                source: ss,
                target: st,
                fact: sf,
                value,
            },
        ) => {
            nonempty(&[
                citation, operation, source, target, fact, c, o, s, t, f, so, ss, st, sf,
            ])?;
            valid_value(equals)?;
            valid_value(v)?;
            valid_value(value)?;
            ensure!(
                std::mem::discriminant(equals) == std::mem::discriminant(value),
                "fact value type mismatch"
            );
            ensure!(
                citation == c
                    && operation == o
                    && source == s
                    && target == t
                    && fact == f
                    && equals == v
                    && operation == so
                    && source == ss
                    && target == st
                    && fact == sf,
                "business authority or event scope mismatch"
            );
            Ok(effect(value == equals))
        }
        (
            ConditionalRule::BusinessPolicyConjunction {
                citation,
                operation,
                target,
                holder,
                operands,
            },
            Evidence::BusinessPolicyConjunction {
                citation: c,
                operation: o,
                target: t,
                holder: h,
                operands: authority,
                sponsor_identity: _,
            },
            Stimulus::BusinessPolicyConjunction {
                operation: so,
                target: st,
                holder: sh,
                operands: observed,
            },
        ) => {
            nonempty(&[citation, operation, target, holder, c, o, t, h, so, st, sh])?;
            ensure!(
                citation == c
                    && operation == o
                    && target == t
                    && holder == h
                    && operands == authority
                    && operation == so
                    && target == st
                    && holder == sh,
                "conjunctive business authority or event scope mismatch"
            );
            ensure!(
                operands[0].source != operands[1].source && operands[0].fact != operands[1].fact,
                "conjunctive operands must be independent"
            );
            for (expected, actual) in operands.iter().zip(observed) {
                nonempty(&[
                    &expected.source,
                    &expected.fact,
                    &actual.source,
                    &actual.fact,
                ])?;
                valid_value(&expected.equals)?;
                valid_value(&actual.value)?;
                ensure!(
                    expected.source == actual.source
                        && expected.fact == actual.fact
                        && std::mem::discriminant(&expected.equals)
                            == std::mem::discriminant(&actual.value),
                    "conjunctive operand scope or type mismatch"
                );
            }
            Ok(effect(
                operands
                    .iter()
                    .zip(observed)
                    .all(|(expected, actual)| expected.equals == actual.value),
            ))
        }
        (
            ConditionalRule::RoleLease {
                citation,
                holder,
                target,
                resource,
                approver,
                context,
                duration,
                unit,
                start,
            },
            Evidence::RoleLease {
                citation: c,
                holder: h,
                target: t,
                resource: r,
                approver: ap,
                context: x,
                duration: d,
                unit: u,
                start: sc,
            },
            Stimulus::RoleLease {
                holder: sh,
                target: st,
                resource: sr,
                approver: sa,
                approved,
                context: sx,
                activated_at,
                at,
                unit: su,
            },
        ) => {
            nonempty(&[
                citation, holder, target, resource, approver, context, c, h, t, r, ap, x, sh, st,
                sr, sa,
            ])?;
            if let Some(x) = sx {
                nonempty(&[x])?;
            }
            ensure!(
                citation == c
                    && holder == h
                    && target == t
                    && resource == r
                    && approver == ap
                    && context == x
                    && duration == d
                    && unit == u
                    && start == sc
                    && holder == sh
                    && target == st
                    && resource == sr
                    && approver == sa
                    && unit == su
                    && *start == StartConvention::Activation,
                "lease authority or event scope mismatch"
            );
            ensure!(*approved, "lease approval missing");
            ensure!(*at >= *activated_at, "event before activation");
            Ok(effect(
                *at < end(*activated_at, *duration)? && sx.as_ref() == Some(context),
            ))
        }
        (
            ConditionalRule::FederationKey {
                citation,
                issuer,
                tenant,
                audience,
                key,
                cutoff,
                unit,
            },
            Evidence::FederationKey {
                citation: c,
                issuer: i,
                tenant: t,
                audience: a,
                key: k,
                cutoff: cut,
                unit: u,
                trusted,
            },
            Stimulus::FederationKey {
                issuer: si,
                tenant: st,
                audience: sa,
                key: sk,
                at,
                unit: su,
            },
        ) => {
            nonempty(&[
                citation, issuer, tenant, audience, key, c, i, t, a, k, si, st, sa, sk,
            ])?;
            ensure!(
                citation == c
                    && issuer == i
                    && tenant == t
                    && audience == a
                    && key == k
                    && cutoff == cut
                    && unit == u
                    && issuer == si
                    && tenant == st
                    && audience == sa
                    && key == sk
                    && unit == su,
                "federation authority or event scope mismatch"
            );
            ensure!(*trusted, "key trust missing");
            Ok(effect(*at < *cutoff))
        }
        (
            ConditionalRule::Affiliation {
                citation,
                issuer,
                holder,
                resource,
                grace,
                unit,
                start,
            },
            Evidence::Affiliation {
                citation: c,
                issuer: i,
                holder: h,
                resource: r,
                grace: g,
                unit: u,
                start: sc,
                prior_authorized_at,
            },
            Stimulus::Affiliation {
                issuer: si,
                holder: sh,
                resource: sr,
                action,
                valid_affiliation,
                lost_at,
                at,
                unit: su,
            },
        ) => {
            nonempty(&[citation, issuer, holder, resource, c, i, h, r, si, sh, sr])?;
            ensure!(
                citation == c
                    && issuer == i
                    && holder == h
                    && resource == r
                    && grace == g
                    && unit == u
                    && start == sc
                    && issuer == si
                    && holder == sh
                    && resource == sr
                    && unit == su
                    && *start == StartConvention::AffiliationLoss,
                "affiliation authority or event scope mismatch"
            );
            if *valid_affiliation {
                return Ok(PolicyEffect::Allow);
            }
            let loss = lost_at.ok_or_else(|| anyhow::anyhow!("missing affiliation loss event"))?;
            ensure!(*at >= loss, "event before affiliation loss");
            let deadline = end(loss, *grace)?;
            if let PriorAuthorization::VerifiedAt(prior) = prior_authorized_at {
                ensure!(*prior <= loss, "prior authorization after affiliation loss");
            }
            Ok(effect(
                matches!(prior_authorized_at, PriorAuthorization::VerifiedAt(_))
                    && *action == MembershipAction::Retain
                    && *at < deadline,
            ))
        }
        (
            ConditionalRule::AffiliationCurrent {
                citation,
                issuer,
                holder,
                resource,
            },
            Evidence::AffiliationCurrent {
                citation: c,
                issuer: i,
                holder: h,
                resource: r,
            },
            Stimulus::Affiliation {
                issuer: si,
                holder: sh,
                resource: sr,
                valid_affiliation,
                lost_at,
                unit,
                ..
            },
        ) => {
            nonempty(&[citation, issuer, holder, resource, c, i, h, r, si, sh, sr])?;
            ensure!(
                citation == c
                    && issuer == i
                    && holder == h
                    && resource == r
                    && issuer == si
                    && holder == sh
                    && resource == sr
                    && *unit == ClockUnit::LogicalTicks,
                "current affiliation authority or scope mismatch"
            );
            ensure!(
                *valid_affiliation && lost_at.is_none(),
                "current affiliation rule cannot decide loss or missing authority"
            );
            Ok(PolicyEffect::Allow)
        }
        _ => bail!("rule, evidence and delivered event kinds must match"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_order_claim_contains_conditions_and_excludes_future_sponsor_state() {
        let mut wire = serde_json::json!({
            "kind":"business_work_order",
            "citation":"company/workload-source-status#/employment_dependency",
            "delegation_ref":"company/handbook#/delegations/0",
            "registration_ref":"company/agent-catalog#/workloads/0",
            "mandate_ref":"agent/mandates#/records/0",
            "grant_ref":"agent/grants#/records/0",
            "lease_ref":"agent/leases#/records/0",
            "operation_ref":"company/agent-catalog#/required_operations/0",
            "work_order_ref":"business/work_orders#/records/0",
            "sponsor_conditions":["hr.employment.employment_status=active"],
            "request_tick":3,"deadline_tick":15,"valid_from_tick":0,"valid_until_tick":60
        });
        let parsed: ConditionalRule = serde_json::from_value(wire.clone()).unwrap();
        assert!(matches!(parsed, ConditionalRule::BusinessWorkOrder(_)));
        assert_eq!(serde_json::to_value(parsed).unwrap(), wire);
        wire["sponsor_active_at_request"] = serde_json::Value::Bool(true);
        assert!(serde_json::from_value::<ConditionalRule>(wire).is_err());
    }
    fn s(x: &str) -> String {
        x.into()
    }
    fn scoped_case(context: ScopedBusinessContext) -> (ConditionalRule, Evidence, Stimulus) {
        let scope = ScopedBusinessRequest {
            holder: s("person"),
            account: s("account"),
            operation: s("read"),
            target: s("business"),
            resource: s("resource"),
            clock: ScopedClock {
                origin: s("2026-04-01T12:00:00Z"),
                unit: ClockUnit::LogicalTicks,
            },
            context,
        };
        let expected = [
            BusinessOperand {
                source: s("source-a"),
                fact: s("fact-a"),
                equals: FactValue::Text(s("active")),
            },
            BusinessOperand {
                source: s("source-b"),
                fact: s("fact-b"),
                equals: FactValue::Text(s("approved")),
            },
        ];
        let authority = [
            ScopedAuthorityOperand {
                source: s("source-a"),
                fact: s("fact-a"),
                equals: FactValue::Text(s("active")),
                partition: s("tenant"),
                issuer: s("issuer-a"),
                record_id: s("record-a"),
            },
            ScopedAuthorityOperand {
                source: s("source-b"),
                fact: s("fact-b"),
                equals: FactValue::Text(s("approved")),
                partition: s("tenant"),
                issuer: s("issuer-b"),
                record_id: s("record-b"),
            },
        ];
        let observed = [
            ScopedObservedOperand {
                source: s("source-a"),
                fact: s("fact-a"),
                value: FactValue::Text(s("active")),
                partition: s("tenant"),
                issuer: s("issuer-a"),
                record_id: s("record-a"),
            },
            ScopedObservedOperand {
                source: s("source-b"),
                fact: s("fact-b"),
                value: FactValue::Text(s("approved")),
                partition: s("tenant"),
                issuer: s("issuer-b"),
                record_id: s("record-b"),
            },
        ];
        let review = if matches!(scope.context, ScopedBusinessContext::Orchard { .. }) {
            Some(ScopedReview {
                source: s("source-b"),
                partition: s("tenant"),
                issuer: s("issuer-b"),
                reviewer: s("reviewer"),
                record_id: s("record-b"),
            })
        } else {
            None
        };
        (
            ConditionalRule::ScopedBusinessPolicy {
                citation: s("company/handbook#/policy"),
                scope: scope.clone(),
                operands: expected,
            },
            Evidence::ScopedBusinessPolicy {
                citation: s("company/handbook#/policy"),
                scope: scope.clone(),
                operands: authority,
                at: 16,
                review: review.clone(),
            },
            Stimulus::ScopedBusinessPolicy {
                scope,
                operands: observed,
                at: 16,
                review,
            },
        )
    }

    #[test]
    fn scoped_business_policy_checks_context_time_sources_and_review() {
        for context in [
            ScopedBusinessContext::Signal {
                actor: s("actor"),
                tenant: s("tenant"),
                task: s("task"),
            },
            ScopedBusinessContext::Orchard {
                store: s("store"),
                order: s("order"),
            },
        ] {
            let (rule, evidence, stimulus) = scoped_case(context);
            assert_eq!(
                evaluate_conditional(&rule, &evidence, &stimulus).unwrap(),
                PolicyEffect::Allow
            );
            let mut denied = stimulus.clone();
            if let Stimulus::ScopedBusinessPolicy { operands, .. } = &mut denied {
                operands[0].value = FactValue::Text(s("revoked"));
            }
            assert_eq!(
                evaluate_conditional(&rule, &evidence, &denied).unwrap(),
                PolicyEffect::Deny
            );
            let mut wrong = stimulus.clone();
            if let Stimulus::ScopedBusinessPolicy { scope, .. } = &mut wrong {
                scope.account = s("other-account");
            }
            assert!(evaluate_conditional(&rule, &evidence, &wrong).is_err());
            let mut wrong = stimulus.clone();
            if let Stimulus::ScopedBusinessPolicy { at, .. } = &mut wrong {
                *at = 17;
            }
            assert!(evaluate_conditional(&rule, &evidence, &wrong).is_err());
            let mut wrong = stimulus.clone();
            if let Stimulus::ScopedBusinessPolicy { operands, .. } = &mut wrong {
                operands[0].record_id = s("other-record");
            }
            assert!(evaluate_conditional(&rule, &evidence, &wrong).is_err());
            let mut wrong = stimulus.clone();
            if let Stimulus::ScopedBusinessPolicy { operands, .. } = &mut wrong {
                operands.swap(0, 1);
            }
            assert!(evaluate_conditional(&rule, &evidence, &wrong).is_err());
            let mut wrong = evidence.clone();
            if let Evidence::ScopedBusinessPolicy { operands, .. } = &mut wrong {
                operands[0].partition = s("other-tenant");
            }
            assert!(evaluate_conditional(&rule, &wrong, &stimulus).is_err());
            let mut wrong = stimulus.clone();
            if let Stimulus::ScopedBusinessPolicy { review, .. } = &mut wrong {
                *review = match review {
                    Some(_) => None,
                    None => Some(ScopedReview {
                        source: s("r"),
                        partition: s("p"),
                        issuer: s("i"),
                        reviewer: s("x"),
                        record_id: s("id"),
                    }),
                };
            }
            assert!(evaluate_conditional(&rule, &evidence, &wrong).is_err());
        }
        let (mut rule, evidence, stimulus) = scoped_case(ScopedBusinessContext::Signal {
            actor: s("a"),
            tenant: s("t"),
            task: s("q"),
        });
        if let ConditionalRule::ScopedBusinessPolicy { operands, .. } = &mut rule {
            operands[1].source = operands[0].source.clone();
        }
        assert!(evaluate_conditional(&rule, &evidence, &stimulus).is_err());
    }

    #[test]
    fn current_affiliation_never_decides_loss() {
        let rule = ConditionalRule::AffiliationCurrent {
            citation: s("c"),
            issuer: s("i"),
            holder: s("h"),
            resource: s("r"),
        };
        let evidence = Evidence::AffiliationCurrent {
            citation: s("c"),
            issuer: s("i"),
            holder: s("h"),
            resource: s("r"),
        };
        let mut event = Stimulus::Affiliation {
            issuer: s("i"),
            holder: s("h"),
            resource: s("r"),
            action: MembershipAction::Retain,
            valid_affiliation: true,
            lost_at: None,
            at: 15,
            unit: ClockUnit::LogicalTicks,
        };
        assert_eq!(
            evaluate_conditional(&rule, &evidence, &event).unwrap(),
            PolicyEffect::Allow
        );
        if let Stimulus::Affiliation {
            valid_affiliation,
            lost_at,
            ..
        } = &mut event
        {
            *valid_affiliation = false;
            *lost_at = Some(10);
        }
        assert!(evaluate_conditional(&rule, &evidence, &event).is_err());
    }

    #[test]
    fn business_scoped_typed_equality() {
        let r = ConditionalRule::BusinessPolicy {
            citation: s("p"),
            operation: s("o"),
            source: s("hr"),
            target: s("u"),
            fact: s("f"),
            equals: FactValue::Integer(10),
        };
        let mut e = Evidence::BusinessPolicy {
            citation: s("p"),
            operation: s("o"),
            source: s("hr"),
            target: s("u"),
            fact: s("f"),
            equals: FactValue::Integer(10),
        };
        let event = |source: &str, target: &str, value| Stimulus::BusinessPolicy {
            operation: s("o"),
            source: s(source),
            target: s(target),
            fact: s("f"),
            value,
        };
        assert_eq!(
            evaluate_conditional(&r, &e, &event("hr", "u", FactValue::Integer(10))).unwrap(),
            PolicyEffect::Allow
        );
        assert_eq!(
            evaluate_conditional(&r, &e, &event("hr", "u", FactValue::Integer(11))).unwrap(),
            PolicyEffect::Deny
        );
        assert!(
            evaluate_conditional(&r, &e, &event("other", "u", FactValue::Integer(10))).is_err()
        );
        assert!(
            evaluate_conditional(&r, &e, &event("hr", "other", FactValue::Integer(10))).is_err()
        );
        assert!(evaluate_conditional(&r, &e, &event("hr", "u", FactValue::Text(s("10")))).is_err());
        if let Evidence::BusinessPolicy { citation, .. } = &mut e {
            *citation = s("");
        }
        assert!(evaluate_conditional(&r, &e, &event("hr", "u", FactValue::Integer(10))).is_err());
    }
    #[test]
    fn lease_uses_activation_context_and_checked_boundary() {
        let r = ConditionalRule::RoleLease {
            citation: s("p"),
            holder: s("h"),
            target: s("t"),
            resource: s("r"),
            approver: s("a"),
            context: s("c"),
            duration: 10,
            unit: ClockUnit::Seconds,
            start: StartConvention::Activation,
        };
        let e = Evidence::RoleLease {
            citation: s("p"),
            holder: s("h"),
            target: s("t"),
            resource: s("r"),
            approver: s("a"),
            context: s("c"),
            duration: 10,
            unit: ClockUnit::Seconds,
            start: StartConvention::Activation,
        };
        let ev = |holder: &str, context: Option<String>, activated_at, at| Stimulus::RoleLease {
            holder: s(holder),
            target: s("t"),
            resource: s("r"),
            approver: s("a"),
            approved: true,
            context,
            activated_at,
            at,
            unit: ClockUnit::Seconds,
        };
        assert_eq!(
            evaluate_conditional(&r, &e, &ev("h", Some(s("c")), 10, 19)).unwrap(),
            PolicyEffect::Allow
        );
        assert_eq!(
            evaluate_conditional(&r, &e, &ev("h", Some(s("c")), 10, 20)).unwrap(),
            PolicyEffect::Deny
        );
        assert_eq!(
            evaluate_conditional(&r, &e, &ev("h", None, 10, 19)).unwrap(),
            PolicyEffect::Deny
        );
        assert_eq!(
            evaluate_conditional(&r, &e, &ev("h", Some(s("x")), 10, 19)).unwrap(),
            PolicyEffect::Deny
        );
        assert!(evaluate_conditional(&r, &e, &ev("x", Some(s("c")), 10, 19)).is_err());
        assert!(evaluate_conditional(&r, &e, &ev("h", Some(s("c")), i64::MAX, i64::MAX)).is_err());
        let mut wrong_unit = ev("h", Some(s("c")), 10, 19);
        if let Stimulus::RoleLease { unit, .. } = &mut wrong_unit {
            *unit = ClockUnit::LogicalTicks;
        }
        assert!(evaluate_conditional(&r, &e, &wrong_unit).is_err());
        let mut unapproved = ev("h", Some(s("c")), 10, 19);
        if let Stimulus::RoleLease { approved, .. } = &mut unapproved {
            *approved = false;
        }
        assert!(evaluate_conditional(&r, &e, &unapproved).is_err());
    }
    #[test]
    fn federation_exclusive_cutoff_and_scope() {
        let r = ConditionalRule::FederationKey {
            citation: s("p"),
            issuer: s("i"),
            tenant: s("t"),
            audience: s("a"),
            key: s("k"),
            cutoff: 20,
            unit: ClockUnit::Seconds,
        };
        let mut e = Evidence::FederationKey {
            citation: s("p"),
            issuer: s("i"),
            tenant: s("t"),
            audience: s("a"),
            key: s("k"),
            cutoff: 20,
            unit: ClockUnit::Seconds,
            trusted: true,
        };
        let ev = |tenant: &str, at| Stimulus::FederationKey {
            issuer: s("i"),
            tenant: s(tenant),
            audience: s("a"),
            key: s("k"),
            at,
            unit: ClockUnit::Seconds,
        };
        assert_eq!(
            evaluate_conditional(&r, &e, &ev("t", 19)).unwrap(),
            PolicyEffect::Allow
        );
        assert_eq!(
            evaluate_conditional(&r, &e, &ev("t", 20)).unwrap(),
            PolicyEffect::Deny
        );
        assert_eq!(
            evaluate_conditional(&r, &e, &ev("t", 21)).unwrap(),
            PolicyEffect::Deny
        );
        assert!(evaluate_conditional(&r, &e, &ev("other", 19)).is_err());
        if let Evidence::FederationKey { trusted, .. } = &mut e {
            *trusted = false;
        }
        assert!(evaluate_conditional(&r, &e, &ev("t", 19)).is_err());
    }
    #[test]
    fn affiliation_grace_requires_prior_possession_and_cannot_regrant() {
        let r = ConditionalRule::Affiliation {
            citation: s("p"),
            issuer: s("i"),
            holder: s("h"),
            resource: s("r"),
            grace: 10,
            unit: ClockUnit::Seconds,
            start: StartConvention::AffiliationLoss,
        };
        let mut e = Evidence::Affiliation {
            citation: s("p"),
            issuer: s("i"),
            holder: s("h"),
            resource: s("r"),
            grace: 10,
            unit: ClockUnit::Seconds,
            start: StartConvention::AffiliationLoss,
            prior_authorized_at: PriorAuthorization::VerifiedAt(9),
        };
        let ev = |issuer: &str, action, valid_affiliation, lost_at, at| Stimulus::Affiliation {
            issuer: s(issuer),
            holder: s("h"),
            resource: s("r"),
            action,
            valid_affiliation,
            lost_at,
            at,
            unit: ClockUnit::Seconds,
        };
        assert_eq!(
            evaluate_conditional(
                &r,
                &e,
                &ev("i", MembershipAction::Retain, false, Some(10), 19)
            )
            .unwrap(),
            PolicyEffect::Allow
        );
        assert_eq!(
            evaluate_conditional(
                &r,
                &e,
                &ev("i", MembershipAction::Retain, false, Some(10), 20)
            )
            .unwrap(),
            PolicyEffect::Deny
        );
        assert_eq!(
            evaluate_conditional(
                &r,
                &e,
                &ev("i", MembershipAction::Grant, false, Some(10), 19)
            )
            .unwrap(),
            PolicyEffect::Deny
        );
        assert_eq!(
            evaluate_conditional(&r, &e, &ev("i", MembershipAction::Grant, true, None, 20))
                .unwrap(),
            PolicyEffect::Allow
        );
        assert!(
            evaluate_conditional(
                &r,
                &e,
                &ev("other", MembershipAction::Retain, false, Some(10), 19)
            )
            .is_err()
        );
        assert!(
            evaluate_conditional(&r, &e, &ev("i", MembershipAction::Retain, false, None, 19))
                .is_err()
        );
        if let Evidence::Affiliation {
            prior_authorized_at,
            ..
        } = &mut e
        {
            *prior_authorized_at = PriorAuthorization::VerifiedAbsent;
        }
        assert_eq!(
            evaluate_conditional(
                &r,
                &e,
                &ev("i", MembershipAction::Retain, false, Some(10), 19)
            )
            .unwrap(),
            PolicyEffect::Deny
        );
    }
    #[test]
    fn rule_schema_is_closed() {
        assert!(serde_json::from_str::<ConditionalRule>(r#"{"kind":"business_policy","citation":"p","operation":"o","source":"s","target":"t","fact":"f","equals":{"type":"bool","value":true},"extra":1}"#).is_err());
        assert!(serde_json::from_str::<ConditionalRule>(r#"{"kind":"business_policy","operation":"o","fact":"f","equals":{"type":"bool","value":true}}"#).is_err());
        assert!(serde_json::from_str::<ConditionalRule>(r#"{"kind":"unknown"}"#).is_err());
    }
}
