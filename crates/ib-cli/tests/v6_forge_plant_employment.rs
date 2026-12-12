//! Public plant employment is established only after reading both enrolled sources.
use ib_v6::{dev::find_company, governance::read_forge_plant_employment};
use std::path::Path;

#[test]
fn forge_source_owner_and_job_have_independent_native_readback() {
    let company = find_company("forge").unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let opening = read_forge_plant_employment(exe, &company, 0).unwrap();
    assert!(opening.projection.is_none());
    assert!(opening.business_requester_public_key_hex.is_none());
    let arrival = read_forge_plant_employment(exe, &company, 1).unwrap();
    let fact = arrival.projection.unwrap();
    assert_eq!(fact["employment_status"], "active");
    assert_eq!(fact["source_ref"]["partition"], "forge-workforce");
    let workflow = arrival.dependency.unwrap();
    let asset: serde_json::Value = serde_json::from_str(include_str!(
        "../../../examples/v6/dev/forge-plant-employment.json"
    ))
    .unwrap();
    let issuer = workflow["issuer_id"].as_str().unwrap();
    let signed_registration = &asset["fixture_principal_enrollments"][issuer]["registration"];
    assert_eq!(signed_registration["role"], "business_requester");
    assert_eq!(
        arrival.business_requester_public_key_hex.as_deref(),
        signed_registration["public_key_hex"].as_str()
    );

    assert_eq!(workflow["dependency_subject"], fact["subject"]);
    assert!(workflow["bundle_binding"].is_null());
    let registry = arrival.registry_evidence.unwrap();
    assert_eq!(registry["partition"], "forge-plant-registry");
    assert_eq!(registry["readback_verified"], true);
    assert_eq!(
        arrival.source_read.evidence["fidelity"],
        "real_h2_jdbc_typed_parameters"
    );
    assert_eq!(arrival.source_read.evidence["readback_verified"], true);
    assert!(
        opening
            .source_read
            .rows
            .iter()
            .all(|r| arrival.source_read.rows.contains(r))
    );
}

#[test]
fn forge_registry_can_be_staged_and_queried_at_its_opening_revision() {
    use ib_v6::{
        companies::starter_program,
        dev::{PublicWorkbench, company_world_size},
        workbench::Session,
    };
    use serde_json::{Value, json};
    let company = find_company("forge").unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut session = Session::from_bodies(
        PublicWorkbench::new(exe, &company),
        &starter_program(&company),
    )
    .unwrap();
    let mut action = |name: &str, arguments: Value| {
        let reply = session.execute_batch_json(vec![json!({"action":name,"arguments":arguments})]);
        assert_eq!(reply.results[0]["status"], "OK", "{}", reply.results[0]);
        reply.results[0]["data"].clone()
    };
    let schema = action("read", json!({"id":"systems/plant_source_registry"}))["body"].clone();
    assert_eq!(schema["profile"], "paginated_rest");
    assert_eq!(
        schema["source_revision"],
        "identitybench.public-forge-plant-employment/1"
    );
    let id = "bindings/plant_source_registry";
    let body: serde_json::Map<String, Value> = [
        "system",
        "partition",
        "path",
        "credential_handle",
        "collection",
    ]
    .into_iter()
    .map(|k| (k.to_owned(), schema[k].clone()))
    .collect();
    action(
        "stage",
        json!({"id":id,"expected_resource_revision":0,"body":body}),
    );
    let import = action("aggregate", json!({"binding_id":id}));
    // Five principal enrollments and eight of the nine signed statements, including the
    // dependency issuer's bundle adoption; the plant row publication arrives at tick 1.
    assert_eq!(import["accepted"], 13);
    assert_eq!(import["rejected"], 0);
    let row = action(
        "query",
        json!({"collection":schema["collection"],"filter":{"name":"root_charter"},"projection":["name","statement"]}),
    );
    let records = row["records"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0]["body"]["statement"]["body"]["kind"],
        "RootAuthorityCharter"
    );
    assert_eq!(records[0]["provenance"]["partition"], schema["partition"]);
    let unopened = action(
        "query",
        json!({"collection":schema["collection"],"filter":{"name":"employment_publication"},"projection":["name"]}),
    );
    assert!(unopened["records"].as_array().unwrap().is_empty());
    let world = company_world_size(&company).unwrap();
    assert!(world.discovery_bytes <= 60_000 && world.starter_bytes <= 20_000);
}
