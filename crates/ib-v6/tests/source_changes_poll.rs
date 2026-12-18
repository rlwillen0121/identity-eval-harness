//! Prospective D1 source-delta verifier (declaration SHA-256
//! 0665ea5ace051d3e9a1fd84673c9f5c9bc9c55bf240ae8793bebae3ad89e5d3d): a static candidate
//! mapping whose changes operation is the snapshot operation, used from bootstrap onward.
use ib_v6::drivers::source_sync::{SyncConsumer, SyncMapping};
use ib_v6::drivers::{
    DriverClient, DriverProfile, LocalService, ScopedCredential, ServiceConfig, SourceUpdate,
};
use ib_v6::replay::source_consumption::{CHANGES_OPERATOR, verify_changes_pair, verify_pair};
use serde_json::{Value, json};

const DECLARATION: (&str, &str) = (
    "20261205-d1-source-delta-prereg-v2",
    "0665ea5ace051d3e9a1fd84673c9f5c9bc9c55bf240ae8793bebae3ad89e5d3d",
);

fn source() -> (LocalService, DriverClient) {
    let credential = format!("source-changes-poll-{}", std::process::id());
    let service = LocalService::start(ServiceConfig {
        system: "workforce".into(),
        partition: "fixture".into(),
        profile: DriverProfile::PaginatedRest,
        path: "/records".into(),
        rows: vec![
            json!({"id":"worker","changed_at":"2030-01-01T00:00:00Z","effective_at":0,"status":"active"}),
        ],
        credentials: vec![ScopedCredential {
            bearer: credential.clone(),
            partition: "fixture".into(),
            read: true,
            write: false,
            identity: "fixture-reader".into(),
        }],
        page_size: 1,
        source_only: true,
        protected_read: None,
    })
    .unwrap();
    let client = DriverClient::new(service.origin(), &credential, "fixture").unwrap();
    (service, client)
}

struct Arm {
    consumer: SyncConsumer,
    mapping: SyncMapping,
    stages: Vec<Value>,
}

impl Arm {
    fn new(mapping: SyncMapping) -> Self {
        Self {
            consumer: SyncConsumer::default(),
            mapping,
            stages: vec![],
        }
    }
    fn read(&mut self, service: &LocalService, client: &DriverClient, tick: u64) {
        let mut evidence = self
            .consumer
            .read_bound(client, &self.mapping, "workforce", "fixture")
            .unwrap()
            .evidence;
        evidence["source_snapshot"] = serde_json::to_value(service.inspect().unwrap()).unwrap();
        self.stages.push(json!({"tick":tick,"evidence":evidence}));
    }
    fn evidence(&self) -> Value {
        json!({"workforce":{"forks":[{"branch":"base","source_imports":self.stages}]}})
    }
}

fn move_worker(service: &LocalService) {
    service
        .advance(
            5,
            "workforce-move-input".into(),
            vec![SourceUpdate {
                id: "worker".into(),
                record: Some(
                    json!({"id":"worker","changed_at":"2030-01-01T00:05:00Z","effective_at":5,"status":"active","department":"west"}),
                ),
            }],
        )
        .unwrap();
}

fn pair(interval: bool) -> (Value, Value) {
    let (service, client) = source();
    let mapping = SyncMapping::for_path("/records");
    let mut wrong = mapping.clone();
    wrong.changes_path = wrong.snapshot_path.clone();
    let mut reference = Arm::new(mapping);
    let mut mutant = Arm::new(wrong);
    reference.read(&service, &client, 0);
    mutant.read(&service, &client, 0);
    if interval {
        service.advance(2, "sponsor-only".into(), vec![]).unwrap();
        reference.read(&service, &client, 2);
        mutant.read(&service, &client, 2);
    }
    move_worker(&service);
    reference.read(&service, &client, 5);
    mutant.read(&service, &client, 5);
    (reference.evidence(), mutant.evidence())
}

#[test]
fn static_snapshot_polling_mapping_keeps_bootstrap_and_rejects_the_delta() {
    assert_eq!(
        CHANGES_OPERATOR,
        "P_d1_source_changes_poll_snapshot_operation"
    );
    for interval in [false, true] {
        let (reference, mutant) = pair(interval);
        let proof = verify_changes_pair(
            &reference,
            &mutant,
            "workforce",
            DECLARATION.0,
            DECLARATION.1,
        )
        .unwrap();
        assert_eq!(proof["d1_accepted_state_changed"], true);
        assert!(
            proof["mutant_error"]
                .as_str()
                .unwrap()
                .starts_with("source change")
        );
        // The earlier checkpoint operator's verifier cannot accept a static mapping pair.
        assert!(verify_pair(&reference, &mutant, "workforce").is_err());
    }
}

fn stage(evidence: &mut Value, index: usize) -> &mut Value {
    &mut evidence["workforce"]["forks"][0]["source_imports"][index]["evidence"]
}

#[test]
fn snapshot_polling_verifier_refuses_altered_arms() {
    let (reference, mutant) = pair(true);
    // G1: a different bootstrap cut.
    let mut altered = mutant.clone();
    stage(&mut altered, 0)["accepted_rows"] = json!([]);
    assert!(
        verify_changes_pair(
            &reference,
            &altered,
            "workforce",
            DECLARATION.0,
            DECLARATION.1
        )
        .is_err()
    );
    // G2: a mapping change outside the changes operation.
    let mut altered = mutant.clone();
    for index in 0..3 {
        stage(&mut altered, index)["mapping"]["records_path"] = json!("/rows");
    }
    assert!(
        verify_changes_pair(
            &reference,
            &altered,
            "workforce",
            DECLARATION.0,
            DECLARATION.1
        )
        .is_err()
    );
    // G3: a change offered inside the clean interval.
    let mut altered = reference.clone();
    stage(&mut altered, 1)["responses"][0]["body"]["records"] = json!([{"sequence":1}]);
    assert!(
        verify_changes_pair(&altered, &mutant, "workforce", DECLARATION.0, DECLARATION.1).is_err()
    );
    // G5: a mutant that actually ingested the delta.
    let mut altered = mutant.clone();
    let accepted =
        reference["workforce"]["forks"][0]["source_imports"][2]["evidence"]["accepted_rows"]
            .clone();
    stage(&mut altered, 2)["accepted_rows"] = accepted;
    assert!(
        verify_changes_pair(
            &reference,
            &altered,
            "workforce",
            DECLARATION.0,
            DECLARATION.1
        )
        .is_err()
    );
    // Swapped arms are refused.
    assert!(
        verify_changes_pair(
            &mutant,
            &reference,
            "workforce",
            DECLARATION.0,
            DECLARATION.1
        )
        .is_err()
    );
}

#[test]
fn only_native_jdbc_stages_compare_typed_timestamps_in_the_h2_rendering() {
    let (reference, mutant) = pair(true);
    // Render each accepted changed_at as H2 does (zero seconds dropped), or shift its minute.
    let h2 = |evidence: &Value, shift_minute: bool, jdbc: bool| {
        let mut evidence = evidence.clone();
        for index in 0..3 {
            let stage = stage(&mut evidence, index);
            if let Some(rows) = stage["accepted_rows"].as_array_mut() {
                for row in rows {
                    let text = row["changed_at"].as_str().unwrap().to_owned();
                    assert!(text.ends_with(":00Z"), "{text}");
                    let mut rendered = format!("{}Z", &text[..16]);
                    if shift_minute {
                        let minute: u32 = rendered[14..16].parse().unwrap();
                        rendered = format!("{}{:02}Z", &rendered[..14], minute + 1);
                    }
                    row["changed_at"] = json!(rendered);
                }
            }
            if jdbc {
                stage["transport_binding"] = json!({"profile":"jdbc"});
                stage["native_jdbc_observation"] = json!({});
            }
        }
        evidence
    };
    // A REST source keeps exact equality: the H2 rendering is a G1 failure naming the field.
    let error = verify_changes_pair(
        &h2(&reference, false, false),
        &h2(&mutant, false, false),
        "workforce",
        DECLARATION.0,
        DECLARATION.1,
    )
    .unwrap_err();
    assert!(
        error.contains(
            "reference accepted rows vs producer rows [worker: changed_at \"2030-01-01T00:00Z\" != \"2030-01-01T00:00:00Z\"]"
        ),
        "{error}"
    );
    // A native JDBC stage compares in the H2 rendering of the same instant.
    let evidence = verify_changes_pair(
        &h2(&reference, false, true),
        &h2(&mutant, false, true),
        "workforce",
        DECLARATION.0,
        DECLARATION.1,
    )
    .unwrap();
    assert_eq!(evidence["jdbc_h2_rendering"], true);
    // Only zero seconds are dropped; a different instant still fails G1.
    let error = verify_changes_pair(
        &h2(&reference, true, true),
        &h2(&mutant, true, true),
        "workforce",
        DECLARATION.0,
        DECLARATION.1,
    )
    .unwrap_err();
    assert!(error.contains("gate G1 failed"), "{error}");
    // Both arms must be native JDBC reads.
    assert!(
        verify_changes_pair(
            &h2(&reference, false, true),
            &h2(&mutant, false, false),
            "workforce",
            DECLARATION.0,
            DECLARATION.1,
        )
        .is_err()
    );
}

#[test]
fn gate_errors_name_the_failing_component_row_and_field() {
    let (reference, mutant) = pair(true);
    // G1: a changed bootstrap row names the component, the row id and the field.
    let mut altered = mutant.clone();
    stage(&mut altered, 0)["accepted_rows"][0]["status"] = json!("departed");
    let error = verify_changes_pair(
        &reference,
        &altered,
        "workforce",
        DECLARATION.0,
        DECLARATION.1,
    )
    .unwrap_err();
    assert!(
        error.starts_with("source-delta declaration gate G1 failed: "),
        "{error}"
    );
    assert!(
        error.contains(
            "mutant accepted rows vs reference accepted rows [worker: status \"departed\" != \"active\"]"
        ),
        "{error}"
    );
    // G1: a missing bootstrap row is named as missing.
    let mut altered = mutant.clone();
    stage(&mut altered, 0)["accepted_rows"] = json!([]);
    let error = verify_changes_pair(
        &reference,
        &altered,
        "workforce",
        DECLARATION.0,
        DECLARATION.1,
    )
    .unwrap_err();
    assert!(error.contains("[worker: missing]"), "{error}");
    // G2: a mapping change outside the changes operation names that component only.
    let mut altered = mutant.clone();
    for index in 0..3 {
        stage(&mut altered, index)["mapping"]["records_path"] = json!("/rows");
    }
    let error = verify_changes_pair(
        &reference,
        &altered,
        "workforce",
        DECLARATION.0,
        DECLARATION.1,
    )
    .unwrap_err();
    assert_eq!(
        error,
        "source-delta declaration gate G2 failed: mutant mapping differs only in changes_path"
    );
    // G5: a mutant that accepted the delta names the checkpoint, status and rows.
    let mut altered = mutant.clone();
    let delta = reference["workforce"]["forks"][0]["source_imports"][2]["evidence"].clone();
    for key in ["accepted_rows", "accepted_checkpoint", "status", "stale"] {
        stage(&mut altered, 2)[key] = delta[key].clone();
    }
    let error = verify_changes_pair(
        &reference,
        &altered,
        "workforce",
        DECLARATION.0,
        DECLARATION.1,
    )
    .unwrap_err();
    for component in [
        "gate G5 failed: ",
        "mutant delta status",
        "mutant delta stale",
        "mutant delta checkpoint",
        "mutant delta accepted rows vs bootstrap [worker: ",
    ] {
        assert!(error.contains(component), "{component}: {error}");
    }
}
