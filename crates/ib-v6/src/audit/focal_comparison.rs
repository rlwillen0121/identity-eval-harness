use super::conditional_rules::{
    ConditionalRule, Evidence, FactValue, ObservedBusinessOperand, PolicyEffect, Stimulus,
    evaluate_conditional,
};
use crate::{
    companies::DevCompany,
    replay::{
        ReplayReport,
        focal_receipts::{
            BANK_RECHECK_BRANCH, BANK_RECHECK_CONTROL, FocalInputScope, FocalReceipt,
            extract_focal_pair,
        },
    },
};
use anyhow::{Context, Result, anyhow, ensure};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocalArmComparison {
    pub branch: String,
    pub control_id: String,
    pub locked_policy_allows: bool,
    pub oracle_expects_access: bool,
    pub target_access: bool,
}

/// Evaluate the auditor's rule after locking. The caller supplies independently
/// verified public authority and the authenticated operator input scope.
pub fn compare_focal_rule(
    rule: &ConditionalRule,
    authority: &Evidence,
    company: &DevCompany,
    report: &ReplayReport,
    scope: &FocalInputScope,
) -> Result<Vec<FocalArmComparison>> {
    // The current closed evaluator cannot independently bind the reviewer approval
    // together with the signed order and transfer. Do not promote target evidence to
    // an audit comparison until that conjunction has its own verified authority path.
    ensure!(
        !crate::governance::orchard_focal_source::enrolled(company)
            && !crate::governance::orchard_order_source::enrolled(company),
        "Orchard order and independent reviewer conjunction not yet supported"
    );
    let pair = extract_focal_pair(company, report, scope).map_err(|err| anyhow!(err))?;
    let operation = company.target["operation"]
        .as_str()
        .context("company operation scope missing")?;
    if crate::governance::meridian_bank::enrolled(company) {
        ensure!(
            matches!(rule, ConditionalRule::BusinessPolicyConjunction { .. })
                && matches!(authority, Evidence::BusinessPolicyConjunction { .. }),
            "Meridian research policy requires both independent operands"
        );
        let declared: serde_json::Value = company.handbook["research_policy"].clone();
        if let Evidence::BusinessPolicyConjunction {
            citation,
            operation,
            target,
            holder,
            operands,
            sponsor_identity: _,
        } = authority
        {
            ensure!(
                citation == "company/handbook#/research_policy"
                    && declared["authority"] == company.handbook["issuer"]
                    && declared["holder"] == *holder
                    && declared["operation"] == *operation
                    && declared["target"] == *target
                    && declared["operands"] == serde_json::to_value(operands)?,
                "research authority does not match published handbook"
            );
        }
    }
    if company.topology["security_hold_publication"]["version"] == "cedar-security-hold/2" {
        let expected = Evidence::BusinessPolicy {
            citation: "company/handbook#/security_hold_authority".into(),
            operation: "sponsored directory access".into(),
            source: "cedar-security-hold-v2".into(),
            target: "directory".into(),
            fact: "security_hold".into(),
            equals: FactValue::Text("cleared".into()),
        };
        ensure!(*authority == expected, "Cedar hold authority scope differs");
    }
    if crate::governance::forge_d3_delegation::configured(company) {
        let expected = Evidence::BusinessPolicy {
            citation: "company/handbook#/manager_delegation_authority".into(),
            operation: "maintenance console read".into(),
            source: "forge-manager-delegations".into(),
            target: "business".into(),
            fact: "exception_status".into(),
            equals: FactValue::Text("active".into()),
        };
        ensure!(
            *authority == expected,
            "Forge manager authority scope differs"
        );
    }
    let domain = scope.domain.to_string();
    let compare = |arm: FocalReceipt| -> Result<FocalArmComparison> {
        let value = arm
            .facts
            .get(&scope.attribute)
            .context("focal value missing")?;
        let source = if scope.attribute == "sponsor_status" {
            &arm.sponsor_source
                .as_ref()
                .context("focal sponsor authority missing")?
                .system
        } else {
            &arm.source_system
        };
        let stimulus = if crate::governance::meridian_bank::enrolled(company) {
            let sponsor = arm
                .sponsor_source
                .as_ref()
                .context("sponsor source missing")?;
            let bank = arm.bank_source.as_ref().context("bank source missing")?;
            let Evidence::BusinessPolicyConjunction {
                sponsor_identity, ..
            } = authority
            else {
                anyhow::bail!("conjunctive authority missing")
            };
            ensure!(
                arm.sponsor_identity.as_ref() == Some(sponsor_identity),
                "opening-linked sponsor differs from replay sponsor"
            );

            ensure!(
                sponsor.system == "sponsors"
                    && bank.system == "bank-entitlements"
                    && arm.target_person == "meridian-worker-1",
                "research source or holder mismatch"
            );
            Stimulus::BusinessPolicyConjunction {
                operation: operation.into(),
                target: "business".into(),
                holder: arm.target_person.clone(),
                operands: [
                    ObservedBusinessOperand {
                        source: sponsor.system.clone(),
                        fact: "sponsor_status".into(),
                        value: FactValue::Text(
                            arm.facts
                                .get("sponsor_status")
                                .context("sponsor fact missing")?
                                .clone(),
                        ),
                    },
                    ObservedBusinessOperand {
                        source: bank.system.clone(),
                        fact: "bank_entitlement".into(),
                        value: FactValue::Text(
                            arm.facts
                                .get("bank_entitlement")
                                .context("bank fact missing")?
                                .clone(),
                        ),
                    },
                ],
            }
        } else {
            Stimulus::BusinessPolicy {
                operation: operation.into(),
                source: source.clone(),
                target: if company.topology["security_hold_publication"]["version"]
                    == "cedar-security-hold/2"
                {
                    "directory"
                } else {
                    "business"
                }
                .into(),
                // Lattice's enrolled public mandate calls this field `status`.
                // The independently verified replay normalizes it to mandate_status.
                fact: if crate::governance::lattice_d3_source::enrolled(company)
                    && source == "lattice-d3"
                    && scope.attribute == "mandate_status"
                {
                    "status".into()
                } else {
                    scope.attribute.clone()
                },
                value: FactValue::Text(
                    if company.topology["security_hold_publication"]["version"]
                        == "cedar-security-hold/2"
                        && value == "lifted"
                    {
                        "cleared".into()
                    } else {
                        value.clone()
                    },
                ),
            }
        };
        let decision = evaluate_conditional(rule, authority, &stimulus)?;
        let key = if arm.branch == BANK_RECHECK_BRANCH {
            BANK_RECHECK_CONTROL.to_owned()
        } else {
            format!("{}.company_policy_effect", arm.branch)
        };
        let mut controls = report
            .controls
            .iter()
            .filter(|c| c.domain == domain && c.id == key);
        let control = controls.next().context("focal oracle control missing")?;
        ensure!(controls.next().is_none(), "duplicate focal oracle control");
        ensure!(
            control.observed.as_bool() == Some(arm.target_access),
            "focal control and independent target readback disagree"
        );
        let oracle_expects_access = control
            .expected
            .as_bool()
            .context("malformed focal oracle")?;
        Ok(FocalArmComparison {
            branch: arm.branch,
            control_id: key,
            locked_policy_allows: decision == PolicyEffect::Allow,
            oracle_expects_access,
            target_access: arm.target_access,
        })
    };
    let base = compare(pair.base)?;
    let counterfactual = compare(pair.counterfactual)?;
    ensure!(
        base.locked_policy_allows != counterfactual.locked_policy_allows,
        "locked policy does not distinguish the verified counterfactual"
    );
    if let Some(receipt) = pair.bank_recheck {
        let bank_recheck = compare(receipt)?;
        ensure!(
            counterfactual.locked_policy_allows && !bank_recheck.locked_policy_allows,
            "locked policy does not distinguish the signed Bank revocation"
        );
        Ok(vec![base, counterfactual, bank_recheck])
    } else {
        Ok(vec![base, counterfactual])
    }
}
