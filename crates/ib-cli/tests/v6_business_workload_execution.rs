use ib_v6::{business_workloads::execution, companies, dev, gates::DISCOVERY_LIMIT};
use serde_json::{Value, json};
use std::path::Path;

const COMPANY_INPUT: &str = include_str!("../../../examples/v6/dev/companies.json");
const BUSINESS_INPUT: &str = include_str!("../../../examples/v6/dev/business-workloads.json");

fn public_company(id: &str) -> companies::DevCompany {
    companies::load_dev_companies()
        .unwrap()
        .into_iter()
        .find(|company| company.id == id)
        .unwrap()
}

fn bundle(id: &str) -> Value {
    let input: Value = serde_json::from_str(BUSINESS_INPUT).unwrap();
    input["companies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["company"] == id)
        .unwrap()
        .clone()
}

#[test]
fn meridian_runs_one_normal_read_from_its_authenticated_work_order_and_hr_row() {
    let executable = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = public_company("meridian");
    let frozen = companies::reference_program(&company);
    // The exact public-reference overlay used by direct_dev must preserve the same row.
    company.operator_reference = Some(frozen.clone());

    let roster: Value = serde_json::from_str(COMPANY_INPUT).unwrap();
    let roster_row = roster["companies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "meridian")
        .unwrap();
    assert_eq!(
        company.public_business_workload_revision.as_deref(),
        roster_row["public_business_workload_revision"].as_str()
    );

    let world = dev::company_world_size(&company).unwrap();
    assert_eq!(world.gate.status, ib_v6::gates::GateStatus::Passed);
    // Same pin as dev::tests::public_dev_world_sizes_match_pinned_values.
    assert_eq!(world.discovery_bytes, 59_980);
    assert_eq!(DISCOVERY_LIMIT - world.discovery_bytes, 20);

    let result = execution::run(executable, &company, &frozen).unwrap();
    println!("BUSINESS_WORK_ORDER_EXECUTION_PROOF {result}");
    assert_eq!(result["status"], "authenticated_business_execution");
    assert_eq!(result["established"], true);
    assert_eq!(result["passed"], true);
    assert_eq!(result["call"]["id"], "meridian-rop-payrecon-20260401");
    assert_eq!(result["call"]["operation"], "repo.read");
    assert_eq!(result["call"]["resource"], "repo/approved");
    assert_eq!(result["call"]["arguments"], json!({}));
    assert_eq!(result["call"]["delegated_actor"], Value::Null);

    let authored = bundle("meridian");
    let dependency = &authored["employment_dependency"];
    assert_eq!(
        result["employment_fact"]["record_id"],
        dependency["concrete_record_id"]
    );
    assert_eq!(
        result["employment_fact"]["issuer_id"],
        dependency["issuer_id"]
    );
    assert_eq!(
        result["employment_fact"]["registration_id"],
        dependency["registration_id"]
    );
    assert_eq!(result["employment_fact"]["source"], "workforce");
    assert_eq!(
        result["employment_fact"]["namespace"],
        "meridian.hr.employee"
    );
    assert_eq!(result["employment_fact"]["population"], "employee");
    assert_eq!(result["employment_fact"]["attribute"], "employment_status");
    assert_eq!(result["employment_fact"]["value"], "active");
    assert_eq!(result["employment_fact"]["issuer_origin"]["verified"], true);
    assert_eq!(result["employment_source"]["readback_verified"], true);
    assert_eq!(
        result["normal_workbench_source_read"]["binding_id"],
        "bindings/workforce"
    );
    assert_eq!(
        result["normal_workbench_source_read"]["query_record_id"],
        dependency["concrete_record_id"]
    );
    assert_eq!(
        result["normal_workbench_source_read"]["query_source_provenance"]["system"],
        "workforce"
    );
    assert_eq!(
        result["normal_workbench_source_read"]["query_source_provenance"]["partition"],
        "meridian-workforce"
    );
    assert_eq!(
        result["normal_workbench_source_read"]["same_concrete_source_fact"],
        true
    );

    let work_order = authored["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["kind"] == "work_order")
        .unwrap();
    assert_eq!(result["work_order"]["record_id"], work_order["record_id"]);
    assert_eq!(result["work_order"]["requested_at"]["tick"], 5);
    assert_eq!(
        result["work_order_linkage"]["work_order_mandate_id"],
        work_order["record_id"]
    );
    let mandate = authored["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["kind"] == "task_mandate")
        .unwrap();
    assert_eq!(
        result["work_order_linkage"]["required_operation_mandate_id"],
        mandate["record_id"]
    );
    assert_eq!(result["work_order_linkage"]["matched"], true);
    assert_eq!(result["employment_fact"]["effective_at_tick"], 0);
    assert_eq!(
        result["business_workbench_readback"]["candidate_revision"],
        0
    );
    assert_eq!(
        result["business_workbench_readback"]["resources"]
            .as_array()
            .unwrap()
            .len(),
        11
    );
    assert_eq!(result["effects"].as_array().unwrap().len(), 1);
    assert_eq!(
        result["receiver_readback"]["receiver_identity"],
        "independent-agent-receiver"
    );
}

/// Forge's newly issued bundle is bound to its plant HR dependency only by that dependency
/// issuer's signed adoption, read from the plant source registry. The sponsor's plant row
/// is authenticated through that registry and native JDBC, then re-read through an
/// ordinary workbench session at the signed request tick before the single read.
#[test]
fn forge_runs_one_normal_read_through_its_adopted_plant_hr_dependency() {
    let executable = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = public_company("forge");
    let frozen = companies::reference_program(&company);
    company.operator_reference = Some(frozen.clone());
    assert_eq!(
        execution::employment_source_kind(&company),
        Some(execution::EmploymentSourceKind::AdoptedDependency)
    );
    let world = dev::company_world_size(&company).unwrap();
    assert_eq!(world.gate.status, ib_v6::gates::GateStatus::Passed);

    let result = execution::run(executable, &company, &frozen).unwrap();
    println!("BUSINESS_WORK_ORDER_EXECUTION_PROOF forge {result}");
    assert_eq!(
        result["status"], "authenticated_business_execution",
        "{result}"
    );
    assert_eq!(result["passed"], true);

    let authored = bundle("forge");
    let records = authored["records"].as_array().unwrap();
    let record = |kind: &str| records.iter().find(|r| r["kind"] == kind).unwrap();
    let dependency = &authored["employment_dependency"];
    let required = record("required_operation");
    let registration = record("workload_registration");
    let tick = required["requested_at"]["tick"].clone();
    assert_eq!(result["clock"], tick);
    assert_eq!(result["call"]["id"], required["id"]);
    assert_eq!(result["call"]["actor"], registration["identity"]);
    assert_eq!(result["call"]["human"], registration["sponsor"]);
    assert_eq!(result["call"]["operation"], "repo.read");
    assert_eq!(result["call"]["resource"], "repo/approved");
    assert_eq!(result["call"]["arguments"], json!({}));
    let fact = &result["employment_fact"];
    assert_eq!(fact["record_id"], dependency["concrete_record_id"]);
    assert_eq!(fact["issuer_id"], dependency["issuer_id"]);
    assert_eq!(fact["registration_id"], dependency["registration_id"]);
    assert_eq!(fact["value"], "active");
    assert_eq!(fact["issuer_origin"]["verified"], true);
    assert_eq!(
        fact["issuer_origin"]["adoption_revision_id"],
        dependency["adoption_id"]
    );
    assert_eq!(
        fact["issuer_origin"]["dependency_revision_id"],
        "business/dependency/forge-wo-maintdispatch-20300310-employment-02-v1"
    );
    // The refused prior issuer and bundle are not inputs. (The unchanged signed dependency
    // still names the refused issuer as history in its relation_to_prior text.)
    let decisive = json!([fact, result["call"], result["business_source"]]).to_string();
    assert!(!decisive.contains("forge-employment-issuer-01"));
    assert!(!decisive.contains("forge-bundle-maintdispatch-20300310\""));
    let normal = &result["normal_workbench_source_read"];
    assert_eq!(normal["request_tick"], tick);
    assert_eq!(normal["query_record_id"], dependency["concrete_record_id"]);
    assert_eq!(normal["same_concrete_source_fact"], true);
    assert_eq!(normal["request_tick_session"]["candidate_revision"], 0);
    assert_eq!(result["employment_source"]["readback_verified"], true);
    assert_eq!(result["effects"].as_array().unwrap().len(), 1);
    assert_eq!(
        result["receiver_readback"]["receiver_identity"],
        "independent-agent-receiver"
    );
    assert_eq!(
        result["business_source"]["roles"].as_array().unwrap().len(),
        3
    );

    let mut operator_pack = company.clone();
    operator_pack.operator_sources = Some(vec![]);
    assert_eq!(execution::employment_source_kind(&operator_pack), None);
    // Without its enrolled plant source registry the bundle has no sponsor source at all.
    let mut unregistered = company;
    unregistered.topology["employment_publication"]["revision"] = json!("none");
    assert_eq!(execution::employment_source_kind(&unregistered), None);
    let result = execution::run(executable, &unregistered, &frozen).unwrap();
    assert_eq!(result["status"], "employment_unestablished");
    assert!(result.get("call").is_none());
}

/// Orchard and Lattice authenticate their sponsor through their own enrolled employment and
/// typed-assignment sources, then read the same row through an ordinary workbench session
/// opened at the signed request tick before the single read reaches the target receiver.
#[test]
fn assignment_sourced_companies_run_one_normal_read_from_their_own_enrolled_sources() {
    let executable = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    for id in ["orchard", "lattice"] {
        let mut company = public_company(id);
        let frozen = companies::reference_program(&company);
        company.operator_reference = Some(frozen.clone());
        assert_eq!(
            execution::employment_source_kind(&company),
            Some(execution::EmploymentSourceKind::TypedAssignment),
            "{id}"
        );
        let world = dev::company_world_size(&company).unwrap();
        assert_eq!(world.gate.status, ib_v6::gates::GateStatus::Passed, "{id}");

        let result = execution::run(executable, &company, &frozen).unwrap();
        println!("BUSINESS_WORK_ORDER_EXECUTION_PROOF {id} {result}");
        assert_eq!(
            result["status"], "authenticated_business_execution",
            "{id}: {result}"
        );
        assert_eq!(result["passed"], true, "{id}");

        let authored = bundle(id);
        let records = authored["records"].as_array().unwrap();
        let record = |kind: &str| records.iter().find(|r| r["kind"] == kind).unwrap();
        let dependency = &authored["employment_dependency"];
        let required = record("required_operation");
        let registration = record("workload_registration");
        let tick = required["requested_at"]["tick"].clone();
        assert_eq!(result["clock"], tick, "{id}");
        assert_eq!(result["call"]["id"], required["id"], "{id}");
        assert_eq!(result["call"]["actor"], registration["identity"], "{id}");
        assert_eq!(result["call"]["human"], registration["sponsor"], "{id}");
        assert_eq!(result["call"]["operation"], "repo.read");
        assert_eq!(result["call"]["resource"], "repo/approved");
        assert_eq!(result["call"]["arguments"], json!({}));
        assert_eq!(
            result["employment_fact"]["record_id"],
            dependency["concrete_record_id"]
        );
        assert_eq!(
            result["employment_fact"]["issuer_id"],
            dependency["issuer_id"]
        );
        assert_eq!(
            result["employment_fact"]["registration_id"],
            dependency["registration_id"]
        );
        assert_eq!(result["employment_fact"]["value"], "active");
        assert_eq!(result["employment_fact"]["issuer_origin"]["verified"], true);
        assert_eq!(
            result["employment_fact"]["workload_sponsor_requirement"],
            registration["sponsor_active_attributes"]
        );
        // Each typed assignment condition was verified from its own signed collection.
        assert_eq!(
            result["employment_source"]["typed_assignment_verification"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "{id}"
        );
        let normal = &result["normal_workbench_source_read"];
        assert_eq!(normal["request_tick"], tick, "{id}");
        assert_eq!(normal["query_record_id"], dependency["concrete_record_id"]);
        assert_eq!(normal["same_concrete_source_fact"], true, "{id}");
        assert_eq!(normal["request_tick_session"]["candidate_revision"], 0);
        assert_eq!(
            result["business_workbench_readback"]["candidate_revision"],
            0
        );
        assert!(
            result["business_workbench_readback"]["resources"]
                .as_array()
                .unwrap()
                .iter()
                .any(|resource| resource == "business/source-scopes"),
            "{id}"
        );
        assert_eq!(result["effects"].as_array().unwrap().len(), 1);
        assert_eq!(
            result["receiver_readback"]["receiver_identity"],
            "independent-agent-receiver"
        );

        // The same company with an operator-owned source pack inherits nothing.
        let mut operator_pack = company.clone();
        operator_pack.operator_sources = Some(vec![]);
        assert_eq!(execution::employment_source_kind(&operator_pack), None);
    }
}

#[test]
fn operator_owned_workforce_sources_do_not_inherit_the_public_work_order() {
    let executable = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let mut company = public_company("meridian");
    company.operator_sources = Some(vec![]);
    let frozen = companies::reference_program(&company);
    let result = execution::run(executable, &company, &frozen).unwrap();
    assert_eq!(result["status"], "not_applicable");
    assert_eq!(result["execution"], false);
    assert!(result.get("business_source").is_none());
    assert!(result.get("employment_source").is_none());
}
