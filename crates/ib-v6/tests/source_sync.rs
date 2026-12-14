//! Native source-cursor contract, independent of company grants or score observations.
use ib_v6::drivers::source_sync::{SyncConsumer, SyncMapping};
use ib_v6::drivers::{
    DriverClient, DriverProfile, LocalService, ScopedCredential, ServiceConfig, SourceUpdate,
};
use ib_v6::workbench::Backend;
use serde_json::{Value, json};
use std::path::Path;

fn source() -> (LocalService, DriverClient) {
    let credential = format!("source-fixture-{}", std::process::id());
    let service = LocalService::start(ServiceConfig {
        system: "workforce".into(), partition: "fixture".into(),
        profile: DriverProfile::PaginatedRest, path: "/records".into(),
        rows: vec![json!({"id":"worker","changed_at":"2030-01-01T00:00:00Z","effective_at":0,"status":"active"})],
        credentials: vec![ScopedCredential { bearer:credential.clone(), partition:"fixture".into(), read:true,write:false,identity:"fixture-reader".into()}],
        page_size:1, source_only:true, protected_read:None,
    }).unwrap();
    let client = DriverClient::new(service.origin(), &credential, "fixture").unwrap();
    (service, client)
}

fn contains_subvalue(container: &Value, needle: &Value) -> bool {
    if container == needle {
        return true;
    }
    match container {
        Value::Array(values) => values.iter().any(|value| contains_subvalue(value, needle)),
        Value::Object(values) => values
            .values()
            .any(|value| contains_subvalue(value, needle)),
        _ => false,
    }
}

fn response_pointer(field: &str) -> String {
    format!("/{}", field.replace('~', "~0").replace('/', "~1"))
}

#[test]
fn committed_source_cursor_consumes_equal_timestamps_and_late_effective_updates() {
    let (service, client) = source();
    let mapping = SyncMapping::for_path("/records");
    let mut consumer = SyncConsumer::default();
    let initial = consumer
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap();
    assert_eq!(initial.rows.len(), 1);
    let verify = |receipt: &Value| {
        ib_v6::drivers::source_sync::verify_opening_receipt(
            receipt,
            &mapping,
            "workforce",
            "fixture",
        )
    };
    verify(&initial.evidence).unwrap();
    for pointer in [
        "/source_scope/partition",
        "/responses/0/path",
        "/responses/0/body/checkpoint",
        "/accepted_rows",
        "/status",
    ] {
        let mut changed = initial.evidence.clone();
        *changed.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(verify(&changed).is_err(), "accepted a changed {pointer}");
    }
    let mut extra = initial.evidence.clone();
    let repeat = extra["responses"][0].clone();
    extra["responses"].as_array_mut().unwrap().push(repeat);
    assert!(verify(&extra).is_err());

    service.advance(5,"first".into(),vec![SourceUpdate{id:"worker".into(),record:Some(json!({"id":"worker","changed_at":"2030-01-01T00:00:00Z","effective_at":5,"status":"terminated"}))}]).unwrap();
    service.advance(10,"delayed".into(),vec![SourceUpdate{id:"late".into(),record:Some(json!({"id":"late","changed_at":"2030-01-01T00:00:00Z","effective_at":4,"status":"active"}))}]).unwrap();
    let changed = consumer
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap();
    assert_eq!(changed.rows.len(), 2);
    assert_eq!(changed.evidence["status"], "committed");
    assert_eq!(changed.evidence["accepted_checkpoint"]["position"], 2);
    let mut resumed: SyncConsumer =
        serde_json::from_value(serde_json::to_value(&consumer).unwrap()).unwrap();
    let repeated = resumed
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap();
    assert_eq!(changed.rows, repeated.rows);
    assert_eq!(repeated.evidence["accepted_checkpoint"]["position"], 2);
}

#[test]
fn wrong_checkpoint_response_mapping_preserves_bootstrap_but_rejects_later_batch() {
    let (service, client) = source();
    let mut mapping = SyncMapping::for_path("/records");
    let mut consumer = SyncConsumer::default();
    let initial = consumer
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap();
    mapping.checkpoint_path = "/next_page".into();
    service
        .advance(
            5,
            "changed".into(),
            vec![SourceUpdate {
                id: "worker".into(),
                record: Some(json!({"id":"worker","effective_at":5,"status":"terminated"})),
            }],
        )
        .unwrap();
    let rejected = consumer
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap();
    assert_eq!(rejected.rows, initial.rows);
    assert_eq!(rejected.evidence["status"], "rejected");
    assert_eq!(rejected.evidence["stale"], true);
    assert_eq!(rejected.evidence["accepted_checkpoint"]["position"], 0);
    assert!(
        !rejected.evidence["responses"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn every_candidate_mapping_field_applies_to_bootstrap_and_scope_is_bound() {
    for field in ["records", "continuation", "checkpoint"] {
        let (_service, client) = source();
        let mut mapping = SyncMapping::for_path("/records");
        match field {
            "records" => mapping.records_path = "/missing".into(),
            "continuation" => mapping.continuation_path = "/checkpoint".into(),
            "checkpoint" => mapping.checkpoint_path = "/records".into(),
            _ => unreachable!(),
        }
        let mut consumer = SyncConsumer::default();
        let rejected = consumer
            .read_bound(&client, &mapping, "workforce", "fixture")
            .unwrap();
        assert_eq!(rejected.evidence["status"], "rejected", "{field}");
        assert_eq!(rejected.evidence["stale"], true, "{field}");
        assert_eq!(
            rejected.evidence["accepted_checkpoint"],
            Value::Null,
            "{field}"
        );
        assert!(rejected.rows.is_empty(), "{field}");
    }

    let (_service, client) = source();
    let mapping = SyncMapping::for_path("/records");
    let mut consumer = SyncConsumer::default();
    let rejected = consumer
        .read_bound(&client, &mapping, "another-source", "fixture")
        .unwrap();
    assert_eq!(rejected.evidence["status"], "rejected");
    assert_eq!(rejected.evidence["accepted_checkpoint"], Value::Null);
}

#[test]
fn new_source_mapping_is_not_inherited_from_the_reference_into_starters() {
    let mut eligible = 0;
    for company in ib_v6::companies::load_dev_companies().unwrap() {
        let reference = ib_v6::companies::reference_program(&company);
        let starter = ib_v6::companies::starter_program(&company);
        for source in ib_v6::companies::public_sources(&company) {
            if ib_v6::companies::source_sync_contract(&company, &source).is_some() {
                eligible += 1;
                let key = format!("bindings/{}", source.system_id);
                assert!(reference[&key]["synchronization"].is_object());
                assert!(
                    starter[&key].get("synchronization").is_none(),
                    "new source mapping leaked into {} starter",
                    company.id
                );
            }
        }
    }
    assert_eq!(
        eligible, 8,
        "seven public REST lifecycle sources and Quarry JDBC are opted in"
    );
}

#[test]
fn public_catalog_exposes_wire_contract_not_gold_binding_and_reconstructs_it() {
    let mut eligible = 0;
    let mut jdbc_eligible = 0;
    for company in ib_v6::companies::load_dev_companies().unwrap() {
        for source in ib_v6::companies::public_sources(&company) {
            if ib_v6::companies::source_sync_contract(&company, &source).is_none() {
                continue;
            }
            eligible += 1;
            let binding_id = format!("bindings/{}", source.system_id);
            let reference = ib_v6::companies::reference_program(&company);
            let gold_binding = reference[&binding_id].clone();
            let gold_mapping = gold_binding["synchronization"].clone();

            let backend = ib_v6::dev::PublicWorkbench::new(Path::new("unused"), &company);
            let resources = backend.discovery();
            let catalog = serde_json::to_value(&resources).unwrap();
            assert!(
                !contains_subvalue(&catalog, &gold_binding),
                "{}",
                company.id
            );
            assert!(
                !contains_subvalue(&catalog, &gold_mapping),
                "{}",
                company.id
            );
            assert!(resources.iter().all(|resource| resource.id != binding_id));

            let schema = resources
                .iter()
                .find(|resource| resource.id == format!("systems/{}", source.system_id))
                .expect("public source schema")
                .body
                .clone();
            let sync = &schema["synchronization"];
            assert!(sync.get("required_consumer_mapping").is_none());
            assert_eq!(
                sync["required_consumer_members"],
                json!([
                    "snapshot_path",
                    "changes_path",
                    "records_path",
                    "continuation_path",
                    "checkpoint_path"
                ])
            );
            let fields = sync["response_fields"].as_object().unwrap();
            let pointer = |name: &str| {
                let field = fields
                    .keys()
                    .find(|field| field.as_str() == name)
                    .expect("response field name");
                response_pointer(field)
            };
            let reconstructed = json!({
                "snapshot_path":if source.profile == "jdbc" {sync["snapshot"]["query"].clone()} else {sync["snapshot"]["path"].clone()},
                "changes_path":if source.profile == "jdbc" {sync["changes"]["query"].clone()} else {sync["changes"]["path"].clone()},
                "records_path":pointer("records"),
                "continuation_path":pointer("next_page"),
                "checkpoint_path":pointer("checkpoint")
            });
            assert_eq!(reconstructed, gold_mapping, "{}", company.id);

            if source.profile == "jdbc" {
                jdbc_eligible += 1;
                assert_eq!(sync["snapshot"]["query"], "jobs_snapshot");
                assert_eq!(sync["changes"]["query"], "jobs_changes");
                assert_eq!(sync["snapshot"]["parameters"][0]["type"], "DATE");
                assert!(
                    sync["snapshot"]["sql"]
                        .as_str()
                        .unwrap()
                        .contains("effective_date <= ?")
                );
                assert_eq!(sync["changes"]["parameters"][0]["type"], "BIGINT");
                assert!(
                    sync["changes"]["sql"]
                        .as_str()
                        .unwrap()
                        .contains("source_position > ?")
                );
                assert!(sync["preview_status"].as_str().is_some());
                if sync["preview_status"] == "captured_from_native_producer" {
                    let mapping: SyncMapping = serde_json::from_value(reconstructed).unwrap();
                    let initial = ib_v6::drivers::read_public_source_sync_observed(
                        Path::new("unused"),
                        &source,
                        &mapping,
                    )
                    .unwrap();
                    assert_eq!(initial.evidence["status"], "committed");
                    let body = &initial.evidence["responses"][0]["body"];
                    assert_eq!(sync["representative_snapshot_response"], *body);
                    for field in fields.keys() {
                        assert!(
                            body.get(field).is_some(),
                            "{} JDBC field {field}",
                            company.id
                        );
                    }
                } else {
                    assert_eq!(sync["preview_status"], "not_captured");
                    assert!(sync.get("representative_snapshot_response").is_none());
                }
                continue;
            }
            assert_eq!(sync["snapshot"]["method"], "GET");
            assert_eq!(sync["changes"]["method"], "GET");

            let bearer = format!("wire-contract-{}-{}", std::process::id(), eligible);
            let service = LocalService::start(ServiceConfig {
                system: source.system_id.clone(),
                partition: source.partition.clone(),
                profile: DriverProfile::PaginatedRest,
                path: source.path.clone(),
                rows: source.rows.clone(),
                credentials: vec![ScopedCredential {
                    bearer: bearer.clone(),
                    partition: source.partition.clone(),
                    read: true,
                    write: false,
                    identity: source.read_handle.clone(),
                }],
                page_size: 2,
                source_only: true,
                protected_read: None,
            })
            .unwrap();
            let client = DriverClient::new(service.origin(), &bearer, &source.partition).unwrap();
            let mapping: SyncMapping = serde_json::from_value(reconstructed).unwrap();
            let mut consumer = SyncConsumer::default();
            let initial = consumer
                .read_bound(&client, &mapping, &source.system_id, &source.partition)
                .unwrap();
            assert_eq!(initial.evidence["status"], "committed");
            let body = &initial.evidence["responses"][0]["body"];
            for field in fields.keys() {
                assert!(
                    body.get(field).is_some(),
                    "{} response field {field}",
                    company.id
                );
            }
            assert!(body["records"].is_array());
            assert!(body["next_page"].is_null() || body["next_page"].is_string());
            assert!(body["total_records"].is_u64());
            assert_eq!(sync["representative_snapshot_response"], *body);
            assert!(body["checkpoint"]["source"].is_string());
            assert!(body["checkpoint"]["partition"].is_string());
            assert!(body["checkpoint"]["epoch"].is_string());
            assert!(body["checkpoint"]["position"].is_u64());
            assert!(body["checkpoint"]["history"].is_string());

            let mut changed = source.rows[0].clone();
            changed["contract_probe"] = json!(true);
            service
                .advance(
                    5,
                    "wire-contract-change".into(),
                    vec![SourceUpdate {
                        id: changed["id"].as_str().unwrap().into(),
                        record: Some(changed),
                    }],
                )
                .unwrap();
            let update = consumer
                .read_bound(&client, &mapping, &source.system_id, &source.partition)
                .unwrap();
            assert_eq!(update.evidence["status"], "committed");
            let change_body = &update.evidence["responses"][0]["body"];
            for field in fields.keys() {
                assert!(
                    change_body.get(field).is_some(),
                    "{} change field {field}",
                    company.id
                );
            }
            assert!(change_body["records"].is_array());
            assert!(change_body["next_page"].is_null() || change_body["next_page"].is_string());
            assert!(change_body["total_records"].is_u64());
            assert_ne!(change_body["checkpoint"], change_body["next_page"]);
        }
    }
    assert_eq!(eligible - jdbc_eligible, 7);
    assert!(jdbc_eligible <= 1);
}

#[test]
fn jdbc_registration_is_independent_of_native_preview_and_runtime_fails_closed() {
    let company = ib_v6::companies::load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|company| company.id == "quarry")
        .expect("public JDBC D1 company");
    let source = ib_v6::companies::public_sources(&company)
        .into_iter()
        .find(|source| source.profile == "jdbc")
        .expect("public JDBC lifecycle source");
    assert!(ib_v6::companies::source_sync_contract(&company, &source).is_some());

    let catalog = ib_v6::dev::PublicWorkbench::new(Path::new("unused"), &company).discovery();
    let schema = catalog
        .iter()
        .find(|resource| resource.id == format!("systems/{}", source.system_id))
        .expect("public JDBC source schema");
    let sync = &schema.body["synchronization"];
    assert_eq!(sync["version"], "source_changes/1");
    if std::env::var_os("IDENTITYBENCH_H2_JAR").is_none() {
        assert_eq!(sync["preview_status"], "not_captured");
        assert!(sync.get("representative_snapshot_response").is_none());
        let error = ib_v6::drivers::read_public_source_sync_observed(
            Path::new("unused"),
            &source,
            &SyncMapping::for_jdbc(),
        )
        .expect_err("native JDBC reads fail closed when pinned H2 is unavailable");
        assert!(error.to_string().contains("H2"));
    } else {
        assert_eq!(sync["preview_status"], "captured_from_native_producer");
        assert!(sync["representative_snapshot_response"].is_object());
    }
}

#[test]
fn incomplete_change_page_does_not_partially_commit() {
    let (service, client) = source();
    let mut mapping = SyncMapping::for_path("/records");
    let mut consumer = SyncConsumer::default();
    let initial = consumer
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap();
    service
        .advance(
            5,
            "two-rows".into(),
            vec![
                SourceUpdate {
                    id: "worker".into(),
                    record: Some(json!({"id":"worker","effective_at":5,"status":"terminated"})),
                },
                SourceUpdate {
                    id: "other".into(),
                    record: Some(json!({"id":"other","effective_at":5,"status":"active"})),
                },
            ],
        )
        .unwrap();
    mapping.continuation_path = "/checkpoint".into();
    let rejected = consumer
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap();
    assert_eq!(rejected.evidence["status"], "rejected");
    assert_eq!(rejected.evidence["stale"], true);
    assert_eq!(rejected.rows, initial.rows);
    mapping.continuation_path = "/next_page".into();
    let retried = consumer
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap();
    assert_eq!(retried.evidence["status"], "committed");
    assert_eq!(retried.evidence["accepted_checkpoint"]["position"], 2);
}

#[test]
fn independent_source_proof_requires_the_actual_accepted_cache_to_diverge() {
    let (service, client) = source();
    let mapping = SyncMapping::for_path("/records");
    let mut good = SyncConsumer::default();
    let mut bad = SyncConsumer::default();
    let mut a0 = good
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap()
        .evidence;
    let mut b0 = bad
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap()
        .evidence;
    let baseline = serde_json::to_value(service.inspect().unwrap()).unwrap();
    a0["source_snapshot"] = baseline.clone();
    b0["source_snapshot"] = baseline;
    service
        .advance(
            5,
            "ordinary-source-write".into(),
            vec![SourceUpdate {
                id: "worker".into(),
                record: Some(json!({"id":"worker","effective_at":5,"status":"terminated"})),
            }],
        )
        .unwrap();
    let mut a5 = good
        .read_bound(&client, &mapping, "workforce", "fixture")
        .unwrap()
        .evidence;
    let mut wrong = mapping.clone();
    wrong.checkpoint_path = wrong.continuation_path.clone();
    let mut b5 = bad
        .read_bound(&client, &wrong, "workforce", "fixture")
        .unwrap()
        .evidence;
    let current = serde_json::to_value(service.inspect().unwrap()).unwrap();
    a5["source_snapshot"] = current.clone();
    b5["source_snapshot"] = current;
    let evidence = |before, after| json!({"workforce":{"forks":[{"branch":"base","source_imports":[{"tick":0,"evidence":before},{"tick":5,"evidence":after}]}]}});
    let reference = evidence(a0, a5.clone());
    let mutant = evidence(b0.clone(), b5.clone());
    assert!(
        ib_v6::replay::source_consumption::verify_pair(&reference, &mutant, "workforce").is_ok()
    );
    assert_eq!(b5["stale"], true);
    b5["accepted_rows"] = a5["accepted_rows"].clone();
    assert!(
        ib_v6::replay::source_consumption::verify_pair(&reference, &evidence(b0, b5), "workforce")
            .is_err()
    );
}
