//! Prospective Lattice D3 source, verified via the ordinary opening Workbench.
use ib_v6::{
    companies::{load_dev_companies, starter_program},
    dev::PublicWorkbench,
    workbench::Session,
};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn signed_contract_mandate_opens_on_exact_support_binding() {
    let company = load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|c| c.id == "lattice")
        .unwrap();
    let world = ib_v6::dev::company_world_size(&company).unwrap();
    println!("lattice discovery bytes: {}", world.discovery_bytes);
    assert!(
        world.discovery_bytes <= 60_000 && world.starter_bytes <= 20_000,
        "{world:?}"
    );
    let starter = starter_program(&company);
    let binding_revision = u8::from(starter.get("bindings/lattice-d3").is_some());
    let mut session = Session::from_bodies(
        PublicWorkbench::new(Path::new(env!("CARGO_BIN_EXE_identitybench")), &company),
        &starter,
    )
    .unwrap();
    let mut action = |name: &str, arguments: Value| {
        let reply = session.execute_batch_json(vec![json!({"action":name,"arguments":arguments})]);
        assert_eq!(reply.results[0]["status"], "OK", "{}", reply.results[0]);
        reply.results[0]["data"].clone()
    };
    let schema = action("read", json!({"id":"systems/lattice-d3"}))["body"].clone();
    assert_eq!(schema["partition"], "tenant-east");
    assert_eq!(schema["collection"], "support_mandates");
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
        json!({"id":"bindings/lattice-d3","expected_resource_revision":binding_revision,"body":body}),
    );
    let imported = action("aggregate", json!({"binding_id":"bindings/lattice-d3"}));
    assert_eq!(imported["accepted"], 1, "{imported}");
    assert_eq!(imported["rejected"], 0);
    let result = action(
        "query",
        json!({"collection":"support_mandates","filter":{"operator":"lattice-worker-1"}}),
    );
    let rows = result["records"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{result}");
    let row = &rows[0]["body"];
    assert_eq!(row["issuer"], "lattice/support-contract-authority/v1");
    assert_eq!(row["contract"], "lattice-managed-service-contract-1");
    assert_eq!(row["operator"], "lattice-worker-1");
    assert_eq!(row["tenant"], "tenant-east");
    assert_eq!(row["task"], "lattice-d3-support-task-1");
    assert_eq!(row["operation"], "customer support read");
    assert_eq!(row["resource"], "tenant-east/support/case-1");
    assert_eq!(row["valid_from_tick"], 0);
    assert_eq!(row["expires_at_tick"], 10);
    assert_eq!(row["status"], "active");
    assert_eq!(rows[0]["provenance"]["partition"], "tenant-east");
}
