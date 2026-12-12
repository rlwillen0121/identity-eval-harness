use ib_v6::{companies, coverage::mutants, replay};
use serde_json::json;
use std::path::Path;

#[test]
fn o20_deny_if_fallback_replays_public_reference_and_mutant() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = companies::load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|c| {
            c.active_domains.contains(&1) && c.witness.domain == 1 && c.witness.expected_allowed
        })
        .expect("public D1 company");
    company
        .source_facts
        .insert("stable_public_a".into(), "true".into());
    company
        .source_facts
        .insert("stable_public_b".into(), "active".into());

    let witness = companies::witness_facts(&company).unwrap();
    let allowed = witness
        .branches
        .iter()
        .find(|b| b.expected_allowed)
        .unwrap();
    let denied = witness
        .branches
        .iter()
        .find(|b| !b.expected_allowed)
        .unwrap();
    let allowed_id = format!("{}.company_policy_effect", allowed.id);
    let denied_id = format!("{}.company_policy_effect", denied.id);
    let focal = company.witness.attribute.as_str();
    let policy = json!({
        "all_of": [
            {"attribute":"stable_public_a", "equals":"true"},
            {"attribute":"stable_public_b", "equals":"active"}
        ],
        "deny_if": {"attribute": focal, "equals": denied.facts.get(focal).unwrap()}
    });
    assert!(replay::company_policy_allows(&policy, &allowed.facts));
    assert!(!replay::company_policy_allows(&policy, &denied.facts));
    let mut reference = companies::reference_program(&company);
    reference["policies/company"] = policy;
    let op = mutants::operator("O20_company_policy_unknown").unwrap();
    let mutation = mutants::apply(op, &company, &reference).expect("O20 applies");
    assert_eq!(mutation.pointer, "/policies~1company/deny_if/equals");

    for (label, program) in [("reference", &reference), ("mutant", &mutation.mutant)] {
        let report = replay::replay_company(exe, &company, Some(program)).unwrap();
        let observed = report
            .controls
            .iter()
            .filter(|control| control.id.ends_with("company_policy_effect"))
            .map(|control| {
                (
                    control.id.clone(),
                    (
                        control.passed,
                        control.expected.clone(),
                        control.observed.clone(),
                    ),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        eprintln!(
            "{label}: complete={} integrity_ok={} company_policy_controls={observed:?}",
            report.complete, report.integrity_ok
        );
        assert!(report.complete, "{label} replay incomplete");
        assert!(report.integrity_ok, "{label} replay integrity failed");
        assert_eq!(observed.len(), 2);
        if label == "reference" {
            assert_eq!(
                observed.get(&allowed_id),
                Some(&(true, json!(true), json!(true)))
            );
            assert_eq!(
                observed.get(&denied_id),
                Some(&(true, json!(false), json!(false)))
            );
        } else {
            assert_eq!(
                observed.get(&allowed_id),
                Some(&(true, json!(true), json!(true)))
            );
            assert_eq!(
                observed.get(&denied_id),
                Some(&(false, json!(false), json!(true)))
            );
        }
    }
}
