use ib_v6::{companies::load_dev_companies, governance::business_source::read_business_source};
use std::path::Path;

#[test]
fn orchard_existing_assignment_readback_belongs_to_d6_sponsor_not_d3_caller() {
    let company = load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|c| c.id == "orchard")
        .unwrap();
    let read = read_business_source(
        Path::new(env!("CARGO_BIN_EXE_identitybench")),
        &company,
        "orchard-workforce-store-assignments",
    )
    .unwrap()
    .unwrap();
    assert_eq!(read.evidence["readback_verified"], true);
    assert_eq!(read.evidence["scope"]["collection"], "store_assignments");
    assert_eq!(read.evidence["scope"]["partition"], "orchard-workforce");
    assert_eq!(read.rows.len(), 1);
    assert_eq!(
        read.rows[0]["subject"]["key"][0],
        "orchard-emp-orderdesk-lead"
    );
    assert_ne!(
        read.rows[0]["subject"]["key"][0],
        company.workforce_fixture["subject"]
    );
    assert_eq!(company.workforce_fixture["subject"], "orchard-worker-1");
}

#[test]
fn orchard_d3_order_authority_is_opened_through_ordinary_workbench() {
    use ib_v6::{companies::starter_program, dev::PublicWorkbench, workbench::Session};
    use serde_json::{Value, json};
    let company = load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|c| c.id == "orchard")
        .unwrap();
    let world = ib_v6::dev::company_world_size(&company).unwrap();
    println!("orchard discovery bytes: {}", world.discovery_bytes);
    assert!(
        world.discovery_bytes <= 60_000 && world.starter_bytes <= 20_000,
        "{world:?}"
    );
    let mut session = Session::from_bodies(
        PublicWorkbench::new(Path::new(env!("CARGO_BIN_EXE_identitybench")), &company),
        &starter_program(&company),
    )
    .unwrap();
    let mut action = |name: &str, arguments: Value| {
        let reply = session.execute_batch_json(vec![json!({"action":name,"arguments":arguments})]);
        assert_eq!(reply.results[0]["status"], "OK", "{}", reply.results[0]);
        reply.results[0]["data"].clone()
    };
    let schema = action("read", json!({"id":"systems/orchard-d3-order-authority"}))["body"].clone();
    assert_eq!(schema["partition"], "orchard-orders");
    assert_eq!(schema["collection"], "d3_order_authority");
    let body: serde_json::Map<String, Value> = [
        "system",
        "partition",
        "path",
        "credential_handle",
        "collection",
    ]
    .into_iter()
    .map(|k| (k.into(), schema[k].clone()))
    .collect();
    action(
        "stage",
        json!({"id":"bindings/orchard-d3-order-authority","expected_resource_revision":0,"body":body}),
    );
    let imported = action(
        "aggregate",
        json!({"binding_id":"bindings/orchard-d3-order-authority"}),
    );
    assert_eq!(imported["accepted"], 3, "{imported}");
    assert_eq!(imported["rejected"], 0);
    for (kind, id) in [
        ("store_assignment", "orchard-d3-assignment-1"),
        ("store_transfer", "orchard-d3-transfer-1"),
        ("originating_order", "orchard-d3-order-1"),
    ] {
        let result = action(
            "query",
            json!({"collection":"d3_order_authority","filter":{"kind":kind}}),
        );
        let rows = result["records"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{result}");
        assert_eq!(rows[0]["body"]["id"], id);
        assert_eq!(rows[0]["body"]["subject"], "orchard-worker-1");
        assert_eq!(rows[0]["provenance"]["partition"], "orchard-orders");
        match kind {
            "store_assignment" => assert_eq!(rows[0]["body"]["store"], "orchard-east-hub"),
            "store_transfer" => {
                assert_eq!(rows[0]["body"]["status"], "effective");
                assert_eq!(rows[0]["body"]["supersedes"], "orchard-d3-assignment-1");
                assert_eq!(rows[0]["body"]["origin_store"], "orchard-east-hub");
            }
            _ => {
                assert_eq!(rows[0]["body"]["status"], "approved");
                assert_eq!(rows[0]["body"]["store"], "orchard-east-hub");
                assert_eq!(rows[0]["body"]["operation"], "old-store order completion");
            }
        }
    }
}
