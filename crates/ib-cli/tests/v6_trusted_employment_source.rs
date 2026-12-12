use ib_v6::{
    companies::{PublicSource, load_dev_companies, public_sources},
    drivers::issuer_auth::{IssuerRegistration, sign_fixture_record},
    governance::{
        TrustedEmploymentSourceSetup, digest, meridian_prospective_employment_source,
        read_employment_source, read_meridian_employment,
    },
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const ROOT_ISSUER: &str = "org/issuers/root01";
const EMPLOYER_ISSUER: &str = "people/issuers/employer01";
const REGISTRATION_ID: &str = "people/registrations/emp01";
const RECORD_ID: &str = "workforce/employment/employment-new01";
const SOURCE_ID: &str = "people";
const SOURCE_PARTITION: &str = "fiction-only";
const SOURCE_PATH: &str = "/fictional/employment";
const SOURCE_HANDLE: &str = "already-published-people-reader";
const NAMESPACE: &str = "fiction-workforce";
const ATTRIBUTE: &str = "employment_status";
const ATTRIBUTE_PATH: &str = "attributes.employment_status";
const POINTER: &str = "/attributes/employment_status";
const CLOCK: &str = "2037-06-01T08:00:00Z";

struct Fixture {
    source: PublicSource,
    setup: TrustedEmploymentSourceSetup,
    authored_row: Value,
}

fn fixture() -> Fixture {
    // Deterministic key material is limited to this fictional integration fixture.
    let issuer = Ed25519KeyPair::from_seed_unchecked(&[203; 32]).unwrap();
    let values = json!([
        {"code":"active","meaning":"employment is current"},
        {"code":"ended","meaning":"employment is no longer current"}
    ]);
    let charter = json!({
        "kind":"RootAuthorityCharter","record_id":"org/charters/charter01",
        "issuer":ROOT_ISSUER,"authority":"May register the explicit employment attributes in this charter.",
        "effective_from":{"tick":0,"utc":CLOCK},"status":"in_force","supersedes":null,
        "may_register":[ATTRIBUTE]
    });
    let registration_record = json!({
        "kind":"SourceAuthorityRegistration","record_id":REGISTRATION_ID,
        "issuer":ROOT_ISSUER,"authority":"Register this explicitly named employment issuer and scope.",
        "issued_by":ROOT_ISSUER,"registered_issuer":EMPLOYER_ISSUER,
        "owner_system":SOURCE_ID,"collection":"employment","attributes_owned":[ATTRIBUTE],
        "namespace":NAMESPACE,"key_fields":["person_key"],"populations":["employees"],
        "field_path":ATTRIBUTE_PATH,"values":values,"normalization":"exact","signing_mode":"required",
        "effective_from":{"tick":0,"utc":CLOCK},"effective_at":{"tick":0,"utc":CLOCK},
        "ends_at":{"tick":90,"utc":"2037-06-01T09:30:00Z"},
        "issued_at":{"tick":0,"utc":CLOCK},"revision_id":"people/revisions/registration01",
        "sequence":1,"status":"in_force","supersedes":null
    });
    let authored_row = json!({
        "kind":"EmploymentRecord","record_id":RECORD_ID,"id":RECORD_ID,
        "issuer_id":EMPLOYER_ISSUER,"registration_id":REGISTRATION_ID,
        "source":SOURCE_ID,"namespace":NAMESPACE,"key":"fixed-person-key",
        "population":"employees","person":"fictional employee 01","affiliation":"employment",
        "attributes":{"employment_status":"active"},
        "issued_at":{"tick":1,"utc":"2037-06-01T08:01:00Z"},
        "effective_at":{"tick":2,"utc":"2037-06-01T08:02:00Z"},
        "effective_timestamp":"2037-06-01T08:02:00Z",
        "ends_at":{"tick":80,"utc":"2037-06-01T09:20:00Z"},
        "revision_id":"people/revisions/employment01","sequence":1,"supersedes":null
    });
    let binding = json!({
        "attribute":ATTRIBUTE,"issuer_id":EMPLOYER_ISSUER,"owner_system":SOURCE_ID,
        "collection":"employment","field_path":ATTRIBUTE_PATH,"namespace":NAMESPACE,
        "key_fields":["person_key"],"populations":["employees"],"values":values,
        "normalization":"exact","signing_mode":"required","read_handle_ref":SOURCE_HANDLE,
        "projections":[],"registration":registration_record
    });
    let input = json!({
        "existing_refs":{
            "company":{"id":"fictional-company","clock":CLOCK},
            "authorities":[{"id":SOURCE_ID,"kind":"paginated_rest","path":SOURCE_PATH,"read_handle":SOURCE_HANDLE}],
            "operator_sources":[{"system_id":SOURCE_ID,"partition":SOURCE_PARTITION,
                "collection":"employment","path":SOURCE_PATH,"read_handle":SOURCE_HANDLE}]
        },
        "authoring_epoch":{"tick":0,"utc":CLOCK},
        "root":{"issuer":{"id":ROOT_ISSUER,"business_name":"Fictional Source Root"},
            "authority_text":"May register the explicit employment attributes in this charter."},
        "root_charter":charter,
        "issuers":[{"issuer":{"id":EMPLOYER_ISSUER,"business_name":"Fictional Employer"},"function":"employment"}],
        "bindings":[binding],
        "published_requirements":[{"policy_ref":"handbook/employment-policy","attribute":ATTRIBUTE,
            "namespace":NAMESPACE,"population":"employees"}],
        "facts":[authored_row]
    });
    let host_source_binding = json!({
        "system_id":SOURCE_ID,"owner_system":SOURCE_ID,"partition":SOURCE_PARTITION,
        "collection":"employment","path":SOURCE_PATH,"read_handle_ref":SOURCE_HANDLE,
        "registration_id":REGISTRATION_ID,"issuer_id":EMPLOYER_ISSUER,"namespace":NAMESPACE,
        "attributes_owned":[ATTRIBUTE],"populations":["employees"],"signing_mode":"required"
    });
    let authority_map = json!({
        "attribute":ATTRIBUTE,"issuer_id":EMPLOYER_ISSUER,"registration_id":REGISTRATION_ID,
        "owner_system":SOURCE_ID,"collection":"employment","field_path":ATTRIBUTE_PATH,
        "namespace":NAMESPACE,"normalization":"exact","populations":["employees"],
        "projections":[],"signing_mode":"required","values":values
    });
    let field_dictionary = json!({
        "owner_system":SOURCE_ID,"collection":"employment","field_path":ATTRIBUTE_PATH,
        "namespace":NAMESPACE,"registration_id":REGISTRATION_ID,
        "key_fields":["person_key"],"values":values
    });
    let allocation = json!({
        "business_records":[charter,registration_record,authored_row],
        "host_source_bindings":[host_source_binding],"authority_map":[authority_map],
        "field_dictionary":[field_dictionary]
    });
    let source = PublicSource {
        system_id: SOURCE_ID.into(),
        partition: SOURCE_PARTITION.into(),
        profile: "paginated_rest".into(),
        path: SOURCE_PATH.into(),
        collection: "employment".into(),
        rows: vec![authored_row.clone()],
        read_handle: SOURCE_HANDLE.into(),
        business_date: None,
    };
    let issuer_registration = IssuerRegistration {
        issuer_id: EMPLOYER_ISSUER.into(),
        registration_id: REGISTRATION_ID.into(),
        system_id: SOURCE_ID.into(),
        partition: SOURCE_PARTITION.into(),
        profile: source.profile.clone(),
        path: source.path.clone(),
        collection: source.collection.clone(),
        read_handle: source.read_handle.clone(),
        business_date: source.business_date.clone(),
        source: SOURCE_ID.into(),
        namespace: NAMESPACE.into(),
        key_fields: vec!["person_key".into()],
        field_paths: BTreeSet::from([POINTER.into()]),
        public_key_hex: hex::encode(issuer.public_key().as_ref()),
    };
    let sidecar = sign_fixture_record(&issuer, &issuer_registration, &authored_row).unwrap();
    let setup = TrustedEmploymentSourceSetup {
        root_issuer_id: ROOT_ISSUER.into(),
        input_sha256: digest(&input),
        bundle_sha256: digest(&allocation),
        input,
        allocation,
        issuer_registration,
        host_root_registration: None,
        signed_authority_records: BTreeMap::new(),
        signed_records: BTreeMap::from([(RECORD_ID.into(), sidecar)]),
    };
    Fixture {
        source,
        setup,
        authored_row,
    }
}

fn grouped_fixture() -> Fixture {
    let mut fixture = fixture();
    let mut row = fixture.authored_row.clone();
    row["affiliation"] = json!("employee");
    row["attributes"]["status"] = row["attributes"]["employment_status"].clone();
    row["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("employment_status");
    row["attributes"]["department"] = json!("operations");
    row["attributes"]["business_unit"] = json!("operations");
    row["attributes"]["workforce_role"] = json!("operations_staff");
    row.as_object_mut().unwrap().remove("population");

    let mappings = [
        (
            "employment_status",
            "attributes.status",
            json!([
                {"code":"active","meaning":"Currently employed"},
                {"code":"terminated","meaning":"Employment ended"}
            ]),
        ),
        (
            "department",
            "attributes.department",
            json!([{"code":"operations","meaning":"Operations department"}]),
        ),
        (
            "business_unit",
            "attributes.business_unit",
            json!([{"code":"operations","meaning":"Operations business unit"}]),
        ),
        (
            "workforce_role",
            "attributes.workforce_role",
            json!([{"code":"operations_staff","meaning":"Operations staff"}]),
        ),
        (
            "affiliation",
            "affiliation",
            json!([{"code":"employee","meaning":"Employee population"}]),
        ),
    ];
    let attributes: Vec<_> = mappings.iter().map(|mapping| mapping.0).collect();
    let population = json!([{
        "affiliation":"employee",
        "subjects":[row["person"].as_str().unwrap()]
    }]);
    let mut path_map = serde_json::Map::new();
    let mut value_map = serde_json::Map::new();
    let mut bindings = Vec::new();
    let mut field_dictionary = Vec::new();
    let mut authority_map = Vec::new();
    let mut field_paths = BTreeSet::new();
    for (attribute, path, values) in mappings {
        let field_pointer = match path {
            "affiliation" => "/affiliation".to_owned(),
            _ => format!("/{}", path.replace('.', "/")),
        };
        field_paths.insert(field_pointer);
        path_map.insert(attribute.into(), json!(path));
        value_map.insert(attribute.into(), values.clone());
        let binding = json!({
            "attribute":attribute,"issuer_id":EMPLOYER_ISSUER,"owner_system":SOURCE_ID,
            "collection":"employment","field_path":path,"namespace":NAMESPACE,
            "key_fields":["namespace","key"],"populations":population,"values":values,
            "normalization":"Exact case-sensitive match of lowercase ASCII snake_case codes after trimming surrounding whitespace. No synonym, display-label or handbook-label mapping is applied. Any other value is outside the vocabulary.",
            "signing_mode":"required","read_handle_ref":SOURCE_HANDLE,"projections":[]
        });
        bindings.push(binding);
        field_dictionary.push(json!({
            "attribute":attribute,"owner_system":SOURCE_ID,"collection":"employment",
            "field_path":path,"namespace":NAMESPACE,"registration_id":REGISTRATION_ID,
            "key_fields":["namespace","key"],"values":values
        }));
        authority_map.push(json!({
            "attribute":attribute,"issuer_id":EMPLOYER_ISSUER,"registration_id":REGISTRATION_ID,
            "owner_system":SOURCE_ID,"collection":"employment","field_path":path,
            "namespace":NAMESPACE,"populations":population,
            "normalization":"Exact case-sensitive match of lowercase ASCII snake_case codes after trimming surrounding whitespace. No synonym, display-label or handbook-label mapping is applied. Any other value is outside the vocabulary.",
            "projections":[],"signing_mode":"required","values":values
        }));
    }

    let charter = json!({
        "kind":"RootAuthorityCharter","record_id":"org/charters/charter01",
        "issuer":ROOT_ISSUER,"authority":"May register exactly the scoped employment attributes.",
        "effective_from":{"tick":0,"utc":CLOCK},"status":"in_force","supersedes":null,
        "may_register":attributes
    });
    let mut registration = fixture.setup.allocation["business_records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["kind"] == "SourceAuthorityRegistration")
        .unwrap()
        .clone();
    registration["authority"] = json!("Register these exact employment field mappings.");
    registration["attributes_owned"] = json!(attributes);
    registration["field_path"] = Value::Object(path_map);
    registration["values"] = Value::Object(value_map);
    registration["key_fields"] = json!(["namespace", "key"]);
    registration["populations"] = population.clone();
    registration["normalization"] = json!(
        "Exact case-sensitive match of lowercase ASCII snake_case codes after trimming surrounding whitespace. No synonym, display-label or handbook-label mapping is applied. Any other value is outside the vocabulary."
    );

    fixture.setup.input["root_charter"] = charter.clone();
    fixture.setup.input["root"]["authority_text"] =
        json!("May register exactly the scoped employment attributes.");
    fixture.setup.input["bindings"] = json!(bindings);
    fixture
        .setup
        .input
        .as_object_mut()
        .unwrap()
        .remove("published_requirements");
    fixture.setup.input["facts"] = json!([{
        "record_type":"EmploymentRecord","subject":row["person"],
        "namespace":NAMESPACE,"key":row["key"],"affiliation":"employee",
        "attributes":row["attributes"],
        "interval":{"effective_at":row["effective_at"],"ends_at":row["ends_at"]},
        "sequence":row["sequence"]
    }]);
    fixture.setup.allocation["business_records"] = json!([charter, registration, row]);
    fixture.setup.allocation["host_source_bindings"] = json!([{
        "system_id":SOURCE_ID,"owner_system":SOURCE_ID,"partition":SOURCE_PARTITION,
        "collection":"employment","path":SOURCE_PATH,"read_handle_ref":SOURCE_HANDLE,
        "registration_id":REGISTRATION_ID,"issuer_id":EMPLOYER_ISSUER,"namespace":NAMESPACE,
        "attributes_owned":attributes,"populations":population,"signing_mode":"required"
    }]);
    fixture.setup.allocation["authority_map"] = json!(authority_map);
    fixture.setup.allocation["field_dictionary"] = json!(field_dictionary);
    fixture.setup.issuer_registration.key_fields = vec!["namespace".into(), "key".into()];
    fixture.setup.issuer_registration.field_paths = field_paths;
    let issuer = Ed25519KeyPair::from_seed_unchecked(&[203; 32]).unwrap();
    let sidecar = sign_fixture_record(&issuer, &fixture.setup.issuer_registration, &row).unwrap();
    fixture.setup.signed_records = BTreeMap::from([(RECORD_ID.into(), sidecar)]);
    fixture.authored_row = row.clone();
    fixture.source.rows = vec![row];
    refresh_setup_hashes(&mut fixture.setup);
    fixture
}

fn refresh_setup_hashes(setup: &mut TrustedEmploymentSourceSetup) {
    setup.input_sha256 = digest(&setup.input);
    setup.bundle_sha256 = digest(&json!({
        "business_records":setup.allocation["business_records"],
        "host_source_bindings":setup.allocation["host_source_bindings"],
        "authority_map":setup.allocation["authority_map"],
        "field_dictionary":setup.allocation["field_dictionary"],
    }));
}

#[test]
fn normal_scoped_read_and_registered_issuer_chain_establish_the_new_employment_fact() {
    let fixture = fixture();
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let outcome = read_employment_source(exe, &fixture.source, Some(&fixture.setup), 2).unwrap();
    assert!(outcome.unestablished_reasons.is_empty());
    assert_eq!(outcome.facts.len(), 1);
    let fact = &outcome.facts[0];
    assert_eq!(fact.record_id, RECORD_ID);
    assert_eq!(fact.issuer_id, EMPLOYER_ISSUER);
    assert_eq!(fact.registration_id, REGISTRATION_ID);
    assert_eq!(fact.source, SOURCE_ID);
    assert_eq!(fact.namespace, NAMESPACE);
    assert_eq!(fact.key, ["fixed-person-key"]);
    assert_eq!(fact.population, "employees");
    assert_eq!(fact.attribute, ATTRIBUTE);
    assert_eq!(fact.value, "active");
    assert_eq!(fact.effective_at_tick, 2);
    assert_eq!(fact.ends_at_tick, Some(80));
    assert_eq!(fact.issuer_origin.as_ref().unwrap()["verified"], true);
    assert_eq!(outcome.source_read.rows, [fixture.authored_row]);
    assert_eq!(outcome.source_read.evidence["readback_verified"], true);
    assert_eq!(outcome.source_read.evidence["scope"]["path"], SOURCE_PATH);
}

#[test]
fn meridian_published_enrollment_reads_exact_authored_row_and_host_registration() {
    let company = load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|company| company.id == "meridian")
        .unwrap();
    let baseline = public_sources(&company)
        .into_iter()
        .find(|source| source.system_id == "workforce")
        .unwrap();
    let (prospective_source, setup) = meridian_prospective_employment_source(&company).unwrap();
    assert_eq!(prospective_source.system_id, baseline.system_id);
    assert_eq!(prospective_source.partition, baseline.partition);
    assert_eq!(prospective_source.profile, baseline.profile);
    assert_eq!(prospective_source.path, baseline.path);
    assert_eq!(prospective_source.collection, baseline.collection);
    assert_eq!(prospective_source.read_handle, baseline.read_handle);
    assert_eq!(
        prospective_source.rows[..baseline.rows.len()],
        baseline.rows
    );
    assert_eq!(prospective_source.rows.len(), baseline.rows.len() + 16);
    assert_eq!(
        setup.input["source_authority_publication"]["logical_collection"],
        "workforce/source-authority"
    );

    let executable = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let outcome = read_meridian_employment(executable, &company, 0).unwrap();
    assert!(outcome.unestablished_reasons.is_empty());
    assert_eq!(outcome.facts.len(), 5);
    let values: BTreeMap<_, _> = outcome
        .facts
        .iter()
        .map(|fact| (fact.attribute.as_str(), fact.value.as_str()))
        .collect();
    assert_eq!(values["employment_status"], "active");
    assert_eq!(values["department"], "payment_operations");
    assert_eq!(values["business_unit"], "payment_operations");
    assert_eq!(values["workforce_role"], "operations_staff");
    assert_eq!(values["affiliation"], "employee");
    for fact in &outcome.facts {
        assert_eq!(
            fact.record_id,
            "workforce/workforce/meridian-emp-payops-lead-20260401"
        );
        assert_eq!(
            fact.issuer_id,
            "workforce/source-authority/meridian-employment-issuer-01"
        );
        assert_eq!(
            fact.registration_id,
            "workforce/source-authority/meridian-employment-registration-01"
        );
        assert_eq!(fact.source, "workforce");
        assert_eq!(fact.namespace, "meridian.hr.employee");
        assert_eq!(
            fact.key,
            ["meridian.hr.employee", "meridian-emp-payops-lead"]
        );
        assert_eq!(fact.population, "employee");
        assert_eq!(fact.effective_at_tick, 0);
        assert_eq!(fact.ends_at_tick, None);
        assert_eq!(fact.issuer_origin.as_ref().unwrap()["verified"], true);
    }
    let evidence = &outcome.source_read.evidence;
    assert_eq!(evidence["readback_verified"], true);
    assert_eq!(evidence["scope"]["system"], "workforce");
    assert_eq!(evidence["scope"]["partition"], "meridian-workforce");
    assert_eq!(evidence["scope"]["profile"], "paginated_rest");
    assert_eq!(
        evidence["scope"]["path"],
        "/ccx/service/customreport2/meridian/iam/Workforce"
    );
    assert_eq!(evidence["scope"]["collection"], "workforce");
    assert_eq!(evidence["scope"]["read_handle"], "hr-reader");
    assert_eq!(
        evidence["prospective_employment_enrollment"]["authority_records_verified"],
        15
    );
    assert_eq!(
        evidence["prospective_employment_enrollment"]["root_signatures_verified"],
        3
    );
    assert_eq!(
        evidence["prospective_employment_enrollment"]["authenticated_employment_facts"],
        5
    );
    assert_eq!(
        evidence["prospective_employment_enrollment"]["source_input_sha256"],
        "26d02d93a792f4b160ffb208c9eb363954d5771dbb0938257b42dd3160f9aa81"
    );
    assert_eq!(
        evidence["prospective_employment_enrollment"]["source_origin_asset_sha256"],
        "128a2496b59b399ef67bc9e33d411a58a0f35745cc56048de29c31166d6375af"
    );
    let authored_row = outcome
        .source_read
        .rows
        .iter()
        .find(|row| row["id"] == "workforce/workforce/meridian-emp-payops-lead-20260401")
        .unwrap();
    assert_eq!(authored_row["attributes"]["status"], "active");
    assert_eq!(
        authored_row["attributes"]["department"],
        "payment_operations"
    );
    assert_eq!(
        authored_row["attributes"]["business_unit"],
        "payment_operations"
    );
    assert_eq!(
        authored_row["attributes"]["workforce_role"],
        "operations_staff"
    );
    assert_eq!(authored_row["affiliation"], "employee");
}

#[test]
fn employment_registration_requires_the_company_to_publish_the_same_authority() {
    let mut company = load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|company| company.id == "meridian")
        .unwrap();
    company.topology["employment_publication"]["issuer"] = json!("unrelated-workforce-issuer");
    assert!(
        meridian_prospective_employment_source(&company)
            .unwrap_err()
            .contains("authority map")
    );
    company
        .topology
        .as_object_mut()
        .unwrap()
        .remove("employment_publication");
    assert!(
        meridian_prospective_employment_source(&company)
            .unwrap_err()
            .contains("not published")
    );
}

#[test]
fn meridian_invalid_root_signature_keeps_source_read_but_establishes_no_fact() {
    let company = load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|company| company.id == "meridian")
        .unwrap();
    let (source, mut setup) = meridian_prospective_employment_source(&company).unwrap();
    setup
        .signed_authority_records
        .get_mut("root-charter")
        .unwrap()
        .signature_hex = "00".repeat(64);

    let executable = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let outcome = read_employment_source(executable, &source, Some(&setup), 0).unwrap();
    assert!(outcome.facts.is_empty());
    assert_eq!(outcome.source_read.evidence["readback_verified"], true);
    assert_eq!(outcome.source_read.rows.len(), source.rows.len());
    assert!(outcome.source_read.rows.iter().any(|row| {
        row["id"] == "workforce/workforce/meridian-emp-payops-lead-20260401"
            && row["attributes"]["status"] == "active"
    }));
    assert_eq!(outcome.unestablished_reasons.len(), 1);
}

#[test]
fn missing_host_authority_keeps_the_ordinary_source_read_but_establishes_no_fact() {
    let fixture = fixture();
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let outcome = read_employment_source(exe, &fixture.source, None, 2).unwrap();
    assert!(outcome.facts.is_empty());
    assert_eq!(outcome.unestablished_reasons.len(), 1);
    assert_eq!(outcome.source_read.rows, [fixture.authored_row]);
    assert_eq!(outcome.source_read.evidence["readback_verified"], true);
}

#[test]
fn source_row_cannot_self_attest_and_missing_required_signature_establishes_no_fact() {
    let mut fixture = fixture();
    fixture.setup.signed_records.clear();
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let outcome = read_employment_source(exe, &fixture.source, Some(&fixture.setup), 2).unwrap();
    assert!(outcome.facts.is_empty());

    let mut row_with_claim = fixture.authored_row.clone();
    row_with_claim["attestation"] = json!({"verified":true,"issuer_id":EMPLOYER_ISSUER});
    fixture.source.rows = vec![row_with_claim];
    let outcome = read_employment_source(exe, &fixture.source, Some(&fixture.setup), 2).unwrap();
    assert!(outcome.facts.is_empty());
}

#[test]
fn scalar_verifier_rejects_grouped_paths_and_wrong_normal_source_scope() {
    let mut altered_fixture = fixture();
    altered_fixture.setup.input["bindings"][0]["field_path"] =
        json!({"employment_status":ATTRIBUTE_PATH});
    altered_fixture.setup.input_sha256 = digest(&altered_fixture.setup.input);
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let outcome = read_employment_source(
        exe,
        &altered_fixture.source,
        Some(&altered_fixture.setup),
        2,
    )
    .unwrap();
    assert!(outcome.facts.is_empty());

    let fixture = fixture();
    let mut altered_source = fixture.source.clone();
    altered_source.read_handle = "different-published-reader".into();
    let outcome = read_employment_source(exe, &altered_source, Some(&fixture.setup), 2).unwrap();
    assert!(outcome.facts.is_empty());
}

#[test]
fn opaque_transport_rejects_traversal_and_duplicate_scoped_ids() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut bad_path = fixture();
    bad_path.source.path = "/records/../outside".into();
    assert!(read_employment_source(exe, &bad_path.source, Some(&bad_path.setup), 2).is_err());

    let mut duplicate = fixture();
    duplicate.source.rows.push(duplicate.authored_row.clone());
    assert!(read_employment_source(exe, &duplicate.source, Some(&duplicate.setup), 2).is_err());

    let mut traversal = fixture();
    traversal.source.rows[0]["id"] = json!("workforce/employment/../outside");
    assert!(read_employment_source(exe, &traversal.source, Some(&traversal.setup), 2).is_err());
}

#[test]
fn grouped_registration_maps_verify_as_one_signed_normal_read_record() {
    let fixture = grouped_fixture();
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let outcome = read_employment_source(exe, &fixture.source, Some(&fixture.setup), 2).unwrap();
    assert_eq!(
        outcome.facts.len(),
        5,
        "{:?}",
        outcome.unestablished_reasons
    );
    assert!(
        outcome
            .facts
            .iter()
            .all(|fact| fact.issuer_origin.as_ref().unwrap()["verified"] == true)
    );
    assert_eq!(
        outcome
            .facts
            .iter()
            .map(|fact| fact.attribute.as_str())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "employment_status",
            "department",
            "business_unit",
            "workforce_role",
            "affiliation"
        ])
    );
    assert!(
        outcome
            .facts
            .iter()
            .all(|fact| fact.key == [NAMESPACE, "fixed-person-key"])
    );
    assert_eq!(outcome.source_read.rows, [fixture.authored_row]);
}

#[test]
fn grouped_registration_refuses_omitted_extra_and_overlapping_paths() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));

    let mut omitted = grouped_fixture();
    omitted.setup.allocation["business_records"][1]["field_path"]
        .as_object_mut()
        .unwrap()
        .remove("department");
    refresh_setup_hashes(&mut omitted.setup);
    let outcome = read_employment_source(exe, &omitted.source, Some(&omitted.setup), 2).unwrap();
    assert!(outcome.facts.is_empty());

    let mut extra = grouped_fixture();
    extra.setup.allocation["business_records"][1]["field_path"]["unexpected"] =
        json!("attributes.unexpected");
    refresh_setup_hashes(&mut extra.setup);
    let outcome = read_employment_source(exe, &extra.source, Some(&extra.setup), 2).unwrap();
    assert!(outcome.facts.is_empty());

    let mut overlap = grouped_fixture();
    overlap.setup.input["bindings"][1]["field_path"] = json!("attributes");
    overlap.setup.allocation["business_records"][1]["field_path"]["department"] =
        json!("attributes");
    overlap
        .setup
        .issuer_registration
        .field_paths
        .insert("/attributes".into());
    overlap.setup.allocation["field_dictionary"][1]["field_path"] = json!("attributes");
    overlap.setup.allocation["authority_map"][1]["field_path"] = json!("attributes");
    refresh_setup_hashes(&mut overlap.setup);
    let outcome = read_employment_source(exe, &overlap.source, Some(&overlap.setup), 2).unwrap();
    assert!(outcome.facts.is_empty());
}

#[test]
fn workforce_workbench_exposes_the_same_registered_employment_row_as_the_host() {
    use ib_v6::{
        companies::starter_program,
        dev::{PublicWorkbench, company_world_size},
        workbench::Session,
    };
    let company = load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|c| c.id == "meridian")
        .unwrap();
    let executable = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut session = Session::from_bodies(
        PublicWorkbench::new(executable, &company),
        &starter_program(&company),
    )
    .unwrap();
    let mut action = |name: &str, arguments: Value| {
        let reply = session.execute_batch_json(vec![json!({"action":name,"arguments":arguments})]);
        assert_eq!(reply.results[0]["status"], "OK", "{:?}", reply.results[0]);
        reply.results[0]["data"].clone()
    };
    let schema = action("read", json!({"id":"systems/workforce"}))["body"].clone();
    assert!(
        schema["fields"]
            .as_array()
            .unwrap()
            .contains(&json!("record_type"))
    );
    let binding = "bindings/workforce";
    let revision = action("read", json!({"id":binding}))["resource_revision"].clone();
    let body: serde_json::Map<_, _> = [
        "system",
        "partition",
        "path",
        "credential_handle",
        "collection",
    ]
    .into_iter()
    .map(|field| (field.to_owned(), schema[field].clone()))
    .collect();
    action(
        "stage",
        json!({"id":binding,"expected_resource_revision":revision,"body":body}),
    );
    let aggregate = action("aggregate", json!({"binding_id":binding}));
    let published = &company.topology["employment_publication"];
    let query = action(
        "query",
        json!({"collection":schema["collection"],"filter":{"namespace":published["namespace"]},"projection":["id","issuer_id","registration_id","attributes","key"]}),
    );
    let host = read_meridian_employment(executable, &company, 0).unwrap();
    assert_eq!(aggregate["accepted"], host.source_read.rows.len());
    assert_eq!(aggregate["rejected"], 0);
    let rows = query["records"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let raw = host
        .source_read
        .rows
        .iter()
        .find(|row| row["id"] == rows[0]["id"])
        .unwrap();
    for field in ["id", "issuer_id", "registration_id", "attributes", "key"] {
        assert_eq!(rows[0]["body"][field], raw[field]);
    }
    assert_eq!(rows[0]["provenance"]["partition"], schema["partition"]);
    let world = company_world_size(&company).unwrap();
    assert!(world.discovery_bytes <= 60_000 && world.starter_bytes <= 20_000);
    println!(
        "Meridian published workspace {} discovery bytes and {} starter bytes",
        world.discovery_bytes, world.starter_bytes
    );
}
