//! Sponsor-derived access on operator companies follows the company's own declared sponsor
//! source architecture.
//!
//! An operator company declares its sponsorship as a typed replay role over a connector of
//! any name, correlated either through an attested link source (`crosswalk`) or by the sponsor
//! record carrying its own holder (direct-holder). These tests build both architectures from
//! a public Dev company with in-repo operator-source helpers and replay them natively: the
//! pinned reference is clean, a candidate that drops the sponsor rule fails, and where the
//! declared sources leave the subject unsponsored the reference is still clean while a
//! candidate that grants sponsored access anyway fails.
use ib_v6::{companies, replay};
use serde_json::{Value, json};
use std::path::Path;

const COMPANY: &str = "northbank";
const VENDOR_SYSTEM: &str = "partner-badge-registry";
const VENDOR_COLLECTION: &str = "badge_holders";

fn base() -> companies::DevCompany {
    let mut company = companies::load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|company| company.id == COMPANY)
        .unwrap();
    company.d1_reconciliation_version = companies::D1ReconciliationVersion::Legacy;
    // These operator fixtures change the public sponsor architecture; its public
    // audit declarations do not enroll the new sources.
    company.audit_authorities = None;
    company
}

fn sponsor_role(company: &companies::DevCompany) -> (String, String) {
    let sources = companies::public_sources(company);
    let roles = companies::replay_source_bindings(company, &sources).unwrap();
    let role = roles.sponsorship.expect("declared sponsorship role");
    (role.system, role.subject_record)
}

fn declare_roles(company: &mut companies::DevCompany, sponsor_system: &str) {
    let sources = companies::public_sources(company);
    let roles = companies::replay_source_bindings(company, &sources).unwrap();
    company.topology["replay_sources"] = json!({
        "lifecycle":{"system":roles.lifecycle.system,"subject_record":roles.lifecycle.subject_record,"peer_record":roles.lifecycle.peer_record},
        "sponsorship":{"system":sponsor_system,"subject_record":roles.sponsorship.unwrap().subject_record},
    });
}

/// Sponsor rows carry their own holder; no link source is declared.
fn direct_holder() -> companies::DevCompany {
    let mut company = base();
    declare_roles(&mut company, "sponsors");
    let subject = company.workforce_fixture["subject"].clone();
    let mut sources = companies::public_sources(&company);
    sources.retain(|source| source.collection != "crosswalk");
    for source in &mut sources {
        if source.system_id == "sponsors" {
            for row in &mut source.rows {
                row["person"] = subject.clone();
            }
        }
    }
    company.topology["authorities"]
        .as_array_mut()
        .unwrap()
        .retain(|authority| authority["id"] != "crosswalk");
    company.operator_sources = Some(sources);
    company.operator_reference = None;
    companies::validate_operator_sources(&company).unwrap();
    company
}

/// Link-based sponsor source under a vendor connector system and collection name.
fn vendor_linked() -> companies::DevCompany {
    let mut company = base();
    declare_roles(&mut company, VENDOR_SYSTEM);
    let mut sources = companies::public_sources(&company);
    for source in &mut sources {
        if source.system_id == "sponsors" {
            source.system_id = VENDOR_SYSTEM.into();
            source.collection = VENDOR_COLLECTION.into();
            for row in &mut source.rows {
                row["source"] = json!(VENDOR_SYSTEM);
            }
        }
    }
    let authority = company.topology["authorities"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|authority| authority["id"] == "sponsors")
        .unwrap();
    authority["id"] = json!(VENDOR_SYSTEM);
    authority["collection"] = json!(VENDOR_COLLECTION);
    assert!(
        sources
            .iter()
            .any(|source| source.collection == "crosswalk")
    );
    assert!(!sources.iter().any(|source| source.collection == "sponsors"));
    company.operator_sources = Some(sources);
    company.operator_reference = None;
    companies::validate_operator_sources(&company).unwrap();
    company
}

/// The subject's sponsorship gets a later opening-tick version that is withdrawn: under the
/// declared sources the subject holds no active sponsorship.
fn withdrawn(mut company: companies::DevCompany) -> companies::DevCompany {
    let (system, subject_record) = sponsor_role(&company);
    let mut sources = company.operator_sources.take().unwrap();
    let source = sources
        .iter_mut()
        .find(|source| source.system_id == system)
        .unwrap();
    let mut row = source
        .rows
        .iter()
        .find(|row| row["id"] == subject_record)
        .unwrap()
        .clone();
    row["id"] = json!(format!("{subject_record}-withdrawn"));
    row["sequence"] = json!(row["sequence"].as_u64().unwrap() + 1);
    row["status"] = json!("Withdrawn");
    row["attributes"]["status"] = json!("withdrawn");
    source.rows.push(row);
    company.operator_sources = Some(sources);
    company.operator_reference = None;
    companies::validate_operator_sources(&company).unwrap();
    company
}

fn rules_mut(program: &mut Value) -> &mut Vec<Value> {
    program["workforce/rules"]["rules"].as_array_mut().unwrap()
}

fn control<'a>(report: &'a replay::ReplayReport, id: &str) -> &'a replay::Control {
    report
        .controls
        .iter()
        .find(|control| control.domain == "2" && control.id == id)
        .unwrap_or_else(|| panic!("{id} missing"))
}

fn clean(case: &str, report: &replay::ReplayReport) {
    let failed: Vec<_> = report
        .controls
        .iter()
        .filter(|control| !control.passed)
        .map(|control| format!("{}/{}", control.domain, control.id))
        .collect();
    assert!(
        report.complete && report.integrity_ok && report.activated && failed.is_empty(),
        "{case}: reference unclean: {failed:?} {:?}",
        report.integrity_errors
    );
}

fn affiliation(report: &replay::ReplayReport) -> (Value, Value, bool) {
    let control = control(report, "base.independent_affiliation");
    (
        control.expected.clone(),
        control.observed.clone(),
        control.passed,
    )
}

fn check_architecture(name: &str, company: companies::DevCompany) {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let (system, _) = sponsor_role(&company);
    let reference = companies::reference_program(&company);
    let report = replay::replay_company(exe, &company, Some(&reference)).unwrap();
    clean(&format!("{name} reference"), &report);
    assert_eq!(
        affiliation(&report),
        (json!(true), json!(true), true),
        "{name}: the declared sponsorship is an independent affiliation"
    );

    // A candidate without the sponsor rule loses the sponsored subject's access.
    let mut dropped = reference.clone();
    let before = rules_mut(&mut dropped).len();
    rules_mut(&mut dropped).retain(|rule| rule["source"] != system.as_str());
    assert_eq!(rules_mut(&mut dropped).len(), before - 1);
    let report = replay::replay_company(exe, &company, Some(&dropped)).unwrap();
    assert_eq!(
        affiliation(&report),
        (json!(true), json!(false), false),
        "{name}: dropping the sponsor rule must fail"
    );

    // The same architecture with the subject's sponsorship withdrawn: the reference stays
    // clean and expects no independent affiliation; granting it anyway fails.
    let company = withdrawn(company);
    let reference = companies::reference_program(&company);
    let report = replay::replay_company(exe, &company, Some(&reference)).unwrap();
    clean(&format!("{name} withdrawn reference"), &report);
    assert_eq!(
        affiliation(&report),
        (json!(false), json!(false), true),
        "{name}: a withdrawn sponsorship is no affiliation"
    );
    let mut over = reference.clone();
    rules_mut(&mut over).push(json!({"source":system,"attribute":"status","equals":"withdrawn","target":"directory","resource":"sponsored"}));
    let report = replay::replay_company(exe, &company, Some(&over)).unwrap();
    assert_eq!(
        affiliation(&report),
        (json!(false), json!(true), false),
        "{name}: sponsored access for an unsponsored person must fail"
    );
}

#[test]
fn direct_holder_sponsor_follows_the_declared_architecture() {
    check_architecture("direct-holder", direct_holder());
}

#[test]
fn vendor_named_linked_sponsor_follows_the_declared_architecture() {
    check_architecture("vendor-linked", vendor_linked());
}
