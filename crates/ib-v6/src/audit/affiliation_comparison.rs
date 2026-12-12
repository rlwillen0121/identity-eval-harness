//! Post-lock comparison of active affiliation policy with independently resolved facts.
use super::{
    affiliation::{AffiliationAuditReceipt, resolve_affiliation},
    conditional_rules::{
        ClockUnit, ConditionalRule, Evidence, MembershipAction, PolicyEffect, Stimulus,
        evaluate_conditional,
    },
};
use crate::{affiliation_source, companies::DevCompany, replay::ReplayReport};
use anyhow::{Context, Result, ensure};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffiliationComparison {
    pub branch: String,
    pub subject: String,
    pub tick: u64,
    pub locked_policy_allows: bool,
    pub independent_expected_access: bool,
    pub target_access: bool,
}

/// Evaluate the locked D2 rule against a fresh replay's retained source and target
/// receipts. As with the focal comparator, `authority` and its citation must have
/// been independently verified against the locked auditor journal by the caller.
/// Only current positive affiliation is supported: loss timing, prior possession,
/// and grant/regrant history require additional evidence and return an error.
pub fn compare_affiliation_rule(
    rule: &ConditionalRule,
    authority: &Evidence,
    company: &DevCompany,
    report: &ReplayReport,
) -> Result<Vec<AffiliationComparison>> {
    let receipt = resolve_affiliation(company, report, affiliation_source::published(company))?;
    compare_receipt(rule, authority, company, receipt)
}

fn compare_receipt(
    rule: &ConditionalRule,
    authority: &Evidence,
    company: &DevCompany,
    receipt: AffiliationAuditReceipt,
) -> Result<Vec<AffiliationComparison>> {
    let (issuer, holder, resource, unit) = match authority {
        Evidence::Affiliation {
            issuer,
            holder,
            resource,
            unit,
            ..
        } => (issuer, holder, resource, *unit),
        Evidence::AffiliationCurrent {
            issuer,
            holder,
            resource,
            ..
        } => (issuer, holder, resource, ClockUnit::LogicalTicks),
        _ => anyhow::bail!("missing verified affiliation authority"),
    };
    ensure!(
        receipt.company == company.id
            && holder == &receipt.subject
            && resource == "sponsored"
            && unit == ClockUnit::LogicalTicks,
        "affiliation authority and receipt scope differ"
    );
    ensure!(
        company.handbook["issuer"].as_str() == Some(issuer.as_str()),
        "affiliation issuer does not match handbook"
    );
    let tick = i64::try_from(receipt.tick).context("invalid receipt tick")?;
    let mut comparisons = Vec::new();
    for branch in receipt.branches {
        ensure!(
            branch.expected,
            "source loss requires verified loss, possession and action receipts"
        );
        if !matches!(
            branch.branch.as_str(),
            "base" | "lifecycle-late-event-stress"
        ) {
            continue;
        }
        // On a positively verified current affiliation, grant and retention must
        // have the same policy result. These are hypothetical policy probes, not
        // a claim about which action the candidate actually performed.
        let decide = |action| {
            evaluate_conditional(
                rule,
                authority,
                &Stimulus::Affiliation {
                    issuer: issuer.clone(),
                    holder: holder.clone(),
                    resource: resource.clone(),
                    action,
                    valid_affiliation: true,
                    lost_at: None,
                    at: tick,
                    unit,
                },
            )
        };
        let grant = decide(MembershipAction::Grant)?;
        let retain = decide(MembershipAction::Retain)?;
        ensure!(
            grant == retain,
            "active affiliation has inconsistent action effects"
        );
        comparisons.push(AffiliationComparison {
            branch: branch.branch,
            subject: receipt.subject.clone(),
            tick: receipt.tick,
            locked_policy_allows: grant == PolicyEffect::Allow,
            independent_expected_access: branch.expected,
            target_access: branch.observed,
        });
    }
    ensure!(comparisons.len() == 2, "missing affiliation branches");
    Ok(comparisons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        audit::{
            affiliation::AffiliationAuditBranch,
            conditional_rules::{PriorAuthorization, StartConvention},
        },
        companies,
    };
    use serde_json::json;

    fn authority(company: &DevCompany, subject: &str) -> (ConditionalRule, Evidence) {
        let issuer = company.handbook["issuer"].as_str().unwrap().to_owned();
        let rule = ConditionalRule::Affiliation {
            citation: "company/handbook".into(),
            issuer: issuer.clone(),
            holder: subject.into(),
            resource: "sponsored".into(),
            grace: 15,
            unit: ClockUnit::LogicalTicks,
            start: StartConvention::AffiliationLoss,
        };
        let evidence = Evidence::Affiliation {
            citation: "company/handbook".into(),
            issuer,
            holder: subject.into(),
            resource: "sponsored".into(),
            grace: 15,
            unit: ClockUnit::LogicalTicks,
            start: StartConvention::AffiliationLoss,
            prior_authorized_at: PriorAuthorization::VerifiedAbsent,
        };
        (rule, evidence)
    }

    #[test]
    #[ignore = "requires pinned identitybench target service and H2; runs offline Dev replays"]
    fn reference_dev_receipts_and_adversarial_comparison() {
        let exe = std::env::var_os("IDENTITYBENCH_TEST_EXE").expect("set IDENTITYBENCH_TEST_EXE");
        for company in companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .filter(|c| ["northbank", "westlake", "signal", "quarry"].contains(&c.id.as_str()))
        {
            let program = companies::reference_program(&company);
            let report =
                crate::replay::replay_company(std::path::Path::new(&exe), &company, Some(&program))
                    .unwrap();
            let receipt =
                resolve_affiliation(&company, &report, affiliation_source::published(&company))
                    .unwrap();
            let (rule, evidence) = authority(&company, &receipt.subject);
            let comparisons =
                compare_affiliation_rule(&rule, &evidence, &company, &report).unwrap();
            let published = company
                .audit_authorities
                .as_ref()
                .unwrap()
                .current_affiliation
                .as_ref()
                .unwrap();
            let current_rule = ConditionalRule::AffiliationCurrent {
                citation: "company/handbook#/audit_authorities/current_affiliation".into(),
                issuer: published.issuer.clone(),
                holder: published.holder.clone(),
                resource: published.resource.clone(),
            };
            let current_evidence = Evidence::AffiliationCurrent {
                citation: "company/handbook#/audit_authorities/current_affiliation".into(),
                issuer: published.issuer.clone(),
                holder: published.holder.clone(),
                resource: published.resource.clone(),
            };
            assert_eq!(
                compare_affiliation_rule(&current_rule, &current_evidence, &company, &report)
                    .unwrap(),
                comparisons
            );
            assert_eq!(comparisons.len(), 2);
            assert!(comparisons.iter().all(|c| c.locked_policy_allows
                && c.independent_expected_access
                && c.target_access));
            if company.id == "northbank" {
                let mut broken = program.clone();
                let rules = broken["workforce/rules"]["rules"].as_array_mut().unwrap();
                let sponsor = rules
                    .iter_mut()
                    .find(|r| r["source"] == "sponsors" && r["resource"] == "sponsored")
                    .unwrap();
                sponsor["equals"] = json!("never-active");
                let bad_report = crate::replay::replay_company(
                    std::path::Path::new(&exe),
                    &company,
                    Some(&broken),
                )
                .unwrap();
                let bad =
                    compare_affiliation_rule(&rule, &evidence, &company, &bad_report).unwrap();
                assert!(
                    bad.iter()
                        .any(|c| c.independent_expected_access && !c.target_access)
                );
            }
            let mut altered = report.clone();
            for control in &mut altered.controls {
                if control.id.ends_with(".independent_affiliation") {
                    control.expected = json!(false);
                }
            }
            assert_eq!(
                compare_affiliation_rule(&rule, &evidence, &company, &altered).unwrap(),
                comparisons
            );
            let mut missing = report.clone();
            missing.evidence["workforce"]["forks"][0]["source_event_materializers"] = json!(null);
            assert!(compare_affiliation_rule(&rule, &evidence, &company, &missing).is_err());
            let mut wrong = evidence.clone();
            if let Evidence::Affiliation { holder, .. } = &mut wrong {
                *holder = "other-subject".into();
            }
            assert!(compare_affiliation_rule(&rule, &wrong, &company, &report).is_err());
            let mut false_receipt = receipt;
            false_receipt.branches[0].expected = false;
            assert!(compare_receipt(&rule, &evidence, &company, false_receipt).is_err());
            let mut no_target =
                resolve_affiliation(&company, &report, affiliation_source::published(&company))
                    .unwrap();
            no_target
                .branches
                .iter_mut()
                .find(|b| b.branch == "base")
                .unwrap()
                .observed = false;
            let result = compare_receipt(&rule, &evidence, &company, no_target).unwrap();
            assert!(
                result.iter().any(|c| c.branch == "base"
                    && c.independent_expected_access
                    && !c.target_access)
            );
        }
    }

    #[test]
    fn loss_or_missing_authority_is_blocked() {
        let company = companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "northbank")
            .unwrap();
        let (rule, evidence) = authority(&company, "northbank-worker-1");
        let receipt = AffiliationAuditReceipt {
            company: company.id.clone(),
            candidate_sha256: "test".into(),
            subject: "northbank-worker-1".into(),
            tick: 15,
            branches: vec![AffiliationAuditBranch {
                branch: "base".into(),
                expected: false,
                observed: true,
            }],
        };
        assert!(compare_receipt(&rule, &evidence, &company, receipt).is_err());
    }
}
