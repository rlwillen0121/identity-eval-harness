use ib_v6::{
    audit::{
        conditional_rules::{ConditionalRule, Evidence, FactValue},
        focal_comparison::compare_focal_rule,
    },
    companies,
    replay::{
        self,
        focal_receipts::{FocalInputScope, extract_focal_pair},
    },
};
use std::path::Path;

// The executable only hosts local target services; no provider calls are made.
#[test]
#[ignore = "requires a locally built identitybench service executable"]
fn real_dev_reference_and_adversarial_receipts() {
    let exe = std::env::var("IB_FOCAL_TEST_EXECUTABLE")
        .expect("set IB_FOCAL_TEST_EXECUTABLE to the local identitybench binary");
    let company = companies::load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|c| c.id == "northbank")
        .unwrap();
    let reference = companies::reference_program(&company);
    let report = replay::replay_company(Path::new(&exe), &company, Some(&reference)).unwrap();
    let scope = FocalInputScope {
        company_id: company.id.clone(),
        domain: company.witness.domain,
        clock: company.clock.clone(),
        attribute: company.witness.attribute.clone(),
        base: company.witness.base.clone(),
        counterfactual: company.witness.changed.clone(),
    };
    let pair = extract_focal_pair(&company, &report, &scope).expect("reference extraction");
    assert_eq!(pair.base.facts[&scope.attribute], scope.base);
    assert_eq!(
        pair.counterfactual.facts[&scope.attribute],
        scope.counterfactual
    );
    let mut bad = scope.clone();
    bad.counterfactual = bad.base.clone();
    assert!(extract_focal_pair(&company, &report, &bad).is_err());
    let mut bad = scope.clone();
    bad.attribute = "unrelated".into();
    assert!(extract_focal_pair(&company, &report, &bad).is_err());
    let mut bad = report.clone();
    bad.evidence["workforce"]["forks"][0]["facts"]["extra"] = "injected".into();
    assert!(extract_focal_pair(&company, &bad, &scope).is_err());
    let mut bad = report.clone();
    bad.evidence["workforce"]["forks"][0]["source_imports"] = serde_json::json!([]);
    assert!(extract_focal_pair(&company, &bad, &scope).is_err());
    let mut bad = report.clone();
    let fork = bad.evidence["workforce"]["forks"][0].clone();
    bad.evidence["workforce"]["forks"]
        .as_array_mut()
        .unwrap()
        .push(fork);
    assert!(extract_focal_pair(&company, &bad, &scope).is_err());
    assert!(pair.base.sponsor_source.is_some());
    let sources = companies::public_sources(&company);
    let bindings = companies::replay_source_bindings(&company, &sources).unwrap();
    let sponsor = bindings.sponsorship.unwrap().system;
    let operation = company.target["operation"].as_str().unwrap();
    let rule = ConditionalRule::BusinessPolicy {
        citation: "company/handbook#/rule".into(),
        operation: operation.into(),
        source: sponsor.clone(),
        target: "business".into(),
        fact: "sponsor_status".into(),
        equals: FactValue::Text("active".into()),
    };
    let authority = Evidence::BusinessPolicy {
        citation: "company/handbook#/rule".into(),
        operation: operation.into(),
        source: sponsor,
        target: "business".into(),
        fact: "sponsor_status".into(),
        equals: FactValue::Text("active".into()),
    };
    let arms = compare_focal_rule(&rule, &authority, &company, &report, &scope).unwrap();
    assert!(arms[0].locked_policy_allows && arms[0].target_access);
    assert!(!arms[1].locked_policy_allows && !arms[1].target_access);
    assert_eq!(arms[0].locked_policy_allows, arms[0].oracle_expects_access);
    assert_eq!(arms[1].locked_policy_allows, arms[1].oracle_expects_access);

    let mut altered = report.clone();
    let oracle = altered
        .controls
        .iter_mut()
        .find(|c| c.id == "base.company_policy_effect")
        .unwrap();
    oracle.expected = false.into();
    let separate = compare_focal_rule(&rule, &authority, &company, &altered, &scope).unwrap();
    assert!(!separate[0].oracle_expects_access && separate[0].target_access);
    let oracle = altered
        .controls
        .iter_mut()
        .find(|c| c.id == "base.company_policy_effect")
        .unwrap();
    oracle.observed = false.into();
    assert!(compare_focal_rule(&rule, &authority, &company, &altered, &scope).is_err());

    let mut bad = report.clone();
    let imports = bad.evidence["workforce"]["forks"][0]["source_imports"]
        .as_array_mut()
        .unwrap();
    let sponsor = imports
        .iter_mut()
        .find(|v| {
            v["tick"] == 16
                && v["evidence"]["source_snapshot"]["system"]
                    == pair.base.sponsor_source.as_ref().unwrap().system
        })
        .unwrap();
    sponsor["evidence"]["source_snapshot"]["partition"] = "unbound".into();
    assert!(extract_focal_pair(&company, &bad, &scope).is_err());
}
