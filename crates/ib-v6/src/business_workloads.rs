//! Public, read-only business records from the frozen prospective world addition.
//! Separately enrolled signatures authenticate the business records. Employment and
//! runtime authorization are separate; publication schedules no call or credential.
use crate::{companies::DevCompany, workbench::VisibleResource};
use serde_json::{Value, json};
use std::sync::OnceLock;
pub mod provenance;

const SOURCE: &str = include_str!("../../../examples/v6/dev/business-workloads.json");
pub const STATUS_RESOURCE: &str = "company/workload-source-status";
pub const SCHEMA_RESOURCE: &str = "reference/readonly-workload-sources";
pub const PUBLIC_INPUT_REVISION: &str = "identitybench.v6.public-readonly-business-workloads/1";
pub mod execution;

fn source() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| serde_json::from_str(SOURCE).expect("compiled public business-source JSON"))
}

fn source_documents(bundle: &Value) -> &Value {
    bundle
        .get("source_documents")
        .unwrap_or_else(|| &source()["source_documents"])
}

/// Selection uses only the disclosed public company identity and opening time.
/// No reference program, result, hidden fixture, issuer setup or caller input is read.
fn bundle(company: &DevCompany) -> Option<&'static Value> {
    company.active_domains.contains(&6).then_some(())?;
    // The signed workload records name the default agent profile's tenant, mandate and
    // resources; a company profiled onto another agent profile never inherits them.
    if company.operator_sources.is_some()
        || !company.agent_profile().is_default()
        || company.public_business_workload_revision.as_deref() != Some(PUBLIC_INPUT_REVISION)
    {
        return None;
    }
    if source()["schema"] != "identitybench.public-readonly-workload-sources.v1" {
        return None;
    }
    let bundle = source()["companies"].as_array()?.iter().find(|entry| {
        entry["company"] == company.id
            && entry["company_name"] == company.name
            && entry["opening_epoch"]["utc"] == company.clock
    })?;
    public_source_descriptor_matches(company, bundle).then_some(bundle)
}

/// The audit must check an explicit declaration even when its bundle cannot be resolved.
pub fn declares_business_work_order(company: &DevCompany) -> bool {
    company.active_domains.contains(&6)
        && company.operator_sources.is_none()
        && company.public_business_workload_revision.is_some()
}

/// The tick of the signed required business read, as published in this company's own
/// enrolled bundle. Acceptance of the signature is checked by the executor itself.
pub fn declared_request_tick(company: &DevCompany) -> Option<u64> {
    bundle(company)?["records"]
        .as_array()?
        .iter()
        .find(|record| record["kind"] == "required_operation")?["requested_at"]["tick"]
        .as_u64()
}

/// A company qualifies for the ordinary business work-order positive only through its own
/// enrolled business bundle together with a host-enrolled employment source for that
/// bundle's sponsor. The executor still has to authenticate and complete the read.
pub fn business_read_source_qualified(company: &DevCompany) -> bool {
    execution::employment_source_kind(company).is_some()
}

/// A source descriptor is routing information only. It must still be the exact public
/// Workforce binding declared by this company; operator-owned bindings never inherit the
/// embedded synthetic workload source.
fn public_source_descriptor_matches(company: &DevCompany, bundle: &Value) -> bool {
    let Some(descriptor) = bundle["employment_dependency"]["source"].as_object() else {
        return false;
    };
    let Some(owner) = descriptor.get("owner_system").and_then(Value::as_str) else {
        return false;
    };
    let Some(source) = crate::companies::public_sources(company)
        .into_iter()
        .find(|source| {
            source.system_id == owner
                && descriptor.get("collection").and_then(Value::as_str)
                    == Some(source.collection.as_str())
        })
    else {
        return false;
    };
    source.system_id == owner
        && descriptor.get("partition").and_then(Value::as_str) == Some(source.partition.as_str())
        && descriptor.get("profile").and_then(Value::as_str) == Some(source.profile.as_str())
        && descriptor.get("path").and_then(Value::as_str) == Some(source.path.as_str())
        && descriptor.get("read_handle_ref").and_then(Value::as_str)
            == Some(source.read_handle.as_str())
        && descriptor.get("business_date").and_then(Value::as_str)
            == source.business_date.as_deref()
}

fn append_record(body: &mut Value, field: &str, record: &Value) -> Option<usize> {
    let values = body
        .as_object_mut()?
        .entry(field)
        .or_insert_with(|| json!([]))
        .as_array_mut()?;
    if let Some(index) = values
        .iter()
        .position(|value| value["record_id"] == record["record_id"])
    {
        return (values[index] == *record).then_some(index);
    }
    values.push(record.clone());
    Some(values.len() - 1)
}

fn public_employment_dependency(company: &DevCompany, bundle: &Value) -> Value {
    let mut dependency = bundle["employment_dependency"].clone();
    let Some(source) = dependency.get("source").cloned() else {
        return dependency;
    };
    let source_owner = source["owner_system"].as_str().unwrap_or("workforce");
    let source_ref = if matches!(company.id.as_str(), "orchard" | "lattice")
        && company.operator_sources.is_none()
    {
        company.topology["business_source_publication"]["scopes"]
            .as_array()
            .and_then(|scopes| {
                scopes
                    .iter()
                    .position(|scope| scope["source_alias"] == source_owner)
            })
            .map(|index| {
                format!(
                    "{}#/scopes/{index}",
                    crate::governance::business_source::PUBLIC_SCOPE_REGISTRY_RESOURCE
                )
            })
    } else {
        Some(format!("systems/{source_owner}"))
    };
    if let Some(source_ref) = source_ref {
        dependency
            .as_object_mut()
            .expect("compiled dependency object")
            .remove("source");
        dependency["source_scope_ref"] = json!(source_ref);
        dependency
            .as_object_mut()
            .expect("compiled dependency object")
            .remove("note");
    }
    dependency
}

fn public_source_requirements(company: &DevCompany, bundle: &Value) -> Value {
    let Some(requirements) = bundle["source_requirements"].as_array() else {
        return bundle["source_requirements"].clone();
    };
    let duplicate_work_order_statement = if matches!(company.id.as_str(), "orchard" | "lattice") {
        "The work order requests a read. It grants no access."
    } else {
        "The work order is informational and never grants access."
    };
    json!(
        requirements
            .iter()
            .filter(|requirement| requirement.as_str() != Some(duplicate_work_order_statement))
            .cloned()
            .collect::<Vec<_>>()
    )
}

/// Materialize the authored records through ordinary catalog/read resources. This
/// function deliberately has no source-authentication or runtime-authority API.
pub(crate) fn extend_discovery(company: &DevCompany, resources: &mut Vec<VisibleResource>) {
    let Some(bundle) = bundle(company) else {
        return;
    };
    // A conflicting published record cannot be silently replaced by this addition.
    let mut output = resources.clone();
    let mut provenance = vec![];
    for record in bundle["records"].as_array().expect("compiled records") {
        let kind = record["kind"].as_str().expect("compiled record kind");
        let (resource_id, field) = match kind {
            "authority_delegation" => ("company/handbook", "delegations"),
            "workload_registration" => ("company/agent-catalog", "workloads"),
            "required_operation" => ("company/agent-catalog", "required_operations"),
            "work_order" => ("business/work_orders", "records"),
            "task_mandate" => ("agent/mandates", "records"),
            "tool_grant" => ("agent/grants", "records"),
            "lease" => ("agent/leases", "records"),
            _ => return,
        };
        if !output.iter().any(|resource| resource.id == resource_id) {
            output.push(VisibleResource {
                id: resource_id.into(),
                kind: "business_source".into(),
                body: json!({"collection":record["collection"],"records":[],
                    "issuer_evidence":"unestablished","source_status":STATUS_RESOURCE}),
            });
        }
        let resource = output
            .iter_mut()
            .find(|resource| resource.id == resource_id)
            .expect("resource added");
        let Some(index) = append_record(&mut resource.body, field, record) else {
            return;
        };
        provenance.push(
            json!({"record_id":record["record_id"],"kind":kind,"read_resource":resource_id,
            "record_pointer":format!("/{field}/{index}"),"issuer_evidence":"unestablished"}),
        );
    }
    let accepted = provenance::accept_publication(company, &output).is_ok();
    let issuer_evidence = if accepted {
        "accepted_business_provenance"
    } else {
        "unestablished"
    };
    for record in &mut provenance {
        record["issuer_evidence"] = json!(issuer_evidence);
    }
    for resource in &mut output {
        if resource.kind == "business_source" {
            resource.body["issuer_evidence"] = json!(issuer_evidence);
        }
    }
    let Some(catalog) = output.iter_mut().find(|r| r.id == "company/agent-catalog") else {
        return;
    };
    catalog.body["readonly_workload_source"] = json!({"status_resource":STATUS_RESOURCE,
        "issuer_evidence":issuer_evidence,"schema_resource":SCHEMA_RESOURCE});
    output.push(VisibleResource {
        id: STATUS_RESOURCE.into(),
        kind: "source_status".into(),
        body: json!({"schema":"identitybench.public-readonly-workload-publication.v1",
            "bundle_id":bundle["bundle_id"],"opening_epoch":bundle["opening_epoch"],
            "source_documents":source_documents(bundle),"schema_resource":SCHEMA_RESOURCE,
            "records":provenance,
            "provenance_resource":provenance::RESOURCE,
            "employment_dependency":public_employment_dependency(company, bundle),
            "requirements":public_source_requirements(company, bundle)}),
    });
    if let Ok(body) = provenance::public_provenance(company) {
        output.push(VisibleResource {
            id: provenance::RESOURCE.into(),
            kind: "source_provenance".into(),
            body,
        });
    }
    output.push(VisibleResource {
        id: SCHEMA_RESOURCE.into(),
        kind: "reference".into(),
        body: json!({"schema":"identitybench.public-readonly-workload-record.v1",
            "envelope_fields":["record_id","kind","collection","class","issuer","authority","effective_from","status","supersedes"],
            "record_locations":{"authority_delegation":"company/handbook.delegations","workload_registration":"company/agent-catalog.workloads","required_operation":"company/agent-catalog.required_operations","work_order":"business/work_orders.records","task_mandate":"agent/mandates.records","tool_grant":"agent/grants.records","lease":"agent/leases.records"},
            "time":{"epoch_resource":STATUS_RESOURCE,"tick":"one minute UTC","validity":"[valid_from_tick,valid_until_tick)"},
            "authority":"Authored status does not authenticate an issuer. Missing issuer or parent evidence establishes no authority.",
            "work_order":"Informational business need; neither authorization nor a dispatch instruction.",
            "required_read":{"operation":"repo.read","arguments":{},"publication_executes_nothing":true}}),
    });
    // Keep the authoritative catalog API unchanged. Only the visible copy replaces
    // an exactly duplicated runtime reference with the existing readable resource.
    // The full text remains charged once in company_world_size, with no exemption.
    let runtime_reference = output
        .iter()
        .find(|resource| resource.id == "reference/agent-runtime")
        .map(|resource| resource.body.clone());
    if let Some(catalog) = output
        .iter_mut()
        .find(|resource| resource.id == "company/agent-catalog")
        && runtime_reference
            .as_ref()
            .is_some_and(|reference| catalog.body.get("reference") == Some(reference))
    {
        catalog
            .body
            .as_object_mut()
            .expect("compiled catalog object")
            .remove("reference");
        catalog.body["reference_resource"] = json!("reference/agent-runtime");
    }
    *resources = output;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dev::PublicWorkbench,
        workbench::{Backend, MAX_ACTION_RESULT_BYTES, MAX_TURN_RESULT_BYTES, Session},
    };
    use std::{collections::BTreeSet, path::Path};

    fn read_all(session: &mut Session<PublicWorkbench>, id: &str) -> (Value, usize, usize) {
        let mut cursor = Value::Null;
        let mut bytes = String::new();
        let mut max_result = 0;
        let mut pages = 0;
        loop {
            let batch = session.execute_batch_json(vec![
                json!({"action":"read","arguments":{"id":id,"cursor":cursor}}),
            ]);
            assert!(serde_json::to_vec(&batch).unwrap().len() <= MAX_TURN_RESULT_BYTES);
            let result = &batch.results[0];
            assert_eq!(result["status"], "OK", "{id}: {result}");
            let length = serde_json::to_vec(result).unwrap().len();
            assert!(length <= MAX_ACTION_RESULT_BYTES);
            max_result = max_result.max(length);
            pages += 1;
            let data = &result["data"];
            if let Some(body) = data.get("body") {
                return (body.clone(), max_result, pages);
            }
            assert_eq!(data["encoding"], "utf8-json");
            bytes.push_str(data["chunk"].as_str().unwrap());
            cursor = data["next_cursor"].clone();
            if cursor.is_null() {
                return (serde_json::from_str(&bytes).unwrap(), max_result, pages);
            }
        }
    }

    #[test]
    fn accepted_business_records_are_discoverable_bounded_without_employment() {
        let ids = [
            "company/handbook",
            "company/agent-catalog",
            "reference/agent-runtime",
            "business/work_orders",
            "agent/mandates",
            "agent/grants",
            "agent/leases",
            STATUS_RESOURCE,
            SCHEMA_RESOURCE,
            provenance::RESOURCE,
        ];
        let mut proof = vec![];
        for company in crate::companies::load_dev_companies().unwrap() {
            let backend = PublicWorkbench::new(Path::new("unused-read-only-discovery"), &company);
            let discovery = backend.discovery();
            let included =
                ["meridian", "forge", "orchard", "lattice"].contains(&company.id.as_str());
            assert_eq!(bundle(&company).is_some(), included);
            assert_eq!(
                discovery
                    .iter()
                    .any(|resource| resource.id == STATUS_RESOURCE),
                included
            );
            if !included {
                continue;
            }
            let mut reference_present = company.clone();
            reference_present.operator_reference =
                Some(crate::companies::reference_program(&reference_present));
            assert!(bundle(&reference_present).is_some());
            let reference_world = crate::dev::company_world_size(&reference_present).unwrap();
            let raw_catalog = crate::governance::public_catalog(&company);
            let runtime = &discovery
                .iter()
                .find(|resource| resource.id == "reference/agent-runtime")
                .unwrap()
                .body;
            assert_eq!(&raw_catalog["reference"], runtime);
            assert_eq!(
                runtime,
                &json!(crate::governance::public_reference_for(
                    &company.agent_profile()
                ))
            );
            let visible_catalog = &discovery
                .iter()
                .find(|resource| resource.id == "company/agent-catalog")
                .unwrap()
                .body;
            assert_eq!(
                visible_catalog["reference_resource"],
                "reference/agent-runtime"
            );
            assert!(visible_catalog.get("reference").is_none());
            // Qualification is read-only: preserve the existing static source/ABI
            // locators without executing a mutant or any protected operation.
            let reference = crate::companies::reference_program(&company);
            let mut qualified = vec![];
            for id in [
                "P6_deny_approved_release_change",
                "P6_vetted_successor_denied",
                "PX_d6_gateway_omit_authorized_repo_read",
                "P6_target_scope_contained_nondecision",
            ] {
                let operator = crate::coverage::mutants::operator(id).unwrap();
                let mutation = crate::coverage::mutants::apply(operator, &company, &reference)
                    .expect("existing qualified source/ABI locator");
                qualified.push(json!({"operator":id,"pointer":mutation.pointer,"mutant_program_sha256":crate::workbench::program_digest(&crate::workbench::canonical_program_bodies(&mutation.mutant))}));
            }
            assert_eq!(crate::governance::public_catalog(&company), raw_catalog);
            let mut session =
                Session::from_bodies(backend, &crate::companies::starter_program(&company))
                    .unwrap();
            let initial = session.candidate().clone();
            let mut cursor = Value::Null;
            let mut catalog = BTreeSet::new();
            loop {
                let batch = session.execute_batch_json(vec![
                    json!({"action":"catalog","arguments":{"cursor":cursor}}),
                ]);
                assert_eq!(batch.results[0]["status"], "OK");
                for resource in batch.results[0]["data"]["records"].as_array().unwrap() {
                    catalog.insert(resource["id"].as_str().unwrap().to_owned());
                }
                cursor = batch.results[0]["data"]["next_cursor"].clone();
                if cursor.is_null() {
                    break;
                }
            }
            let mut metrics = vec![];
            for id in ids {
                assert!(catalog.contains(id), "{} missing {id}", company.id);
                let expected = &discovery
                    .iter()
                    .find(|resource| resource.id == id)
                    .unwrap()
                    .body;
                let (actual, max_result, pages) = read_all(&mut session, id);
                assert_eq!(&actual, expected);
                metrics.push(json!({"resource":id,"body_bytes":actual.to_string().len(),"max_action_bytes":max_result,"pages":pages}));
            }
            let status = &discovery
                .iter()
                .find(|resource| resource.id == STATUS_RESOURCE)
                .unwrap()
                .body;
            assert!(status.get("record_authority").is_none());
            assert_eq!(status["records"].as_array().unwrap().len(), 7);
            assert!(
                status["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|record| record["issuer_evidence"] == "accepted_business_provenance")
            );
            assert_eq!(status["opening_epoch"]["utc"], company.clock);
            assert_eq!(
                status["employment_dependency"]["issuer_evidence"],
                bundle(&company).unwrap()["employment_dependency"]["issuer_evidence"]
            );
            let world = crate::dev::company_world_size(&company).unwrap();
            assert_eq!(reference_world.discovery_bytes, world.discovery_bytes);
            assert_eq!(reference_world.starter_bytes, world.starter_bytes);
            assert_eq!(reference_world.gate.status, world.gate.status);

            assert_eq!(session.candidate_revision(), 0);
            assert_eq!(
                serde_json::to_value(session.candidate()).unwrap(),
                serde_json::to_value(initial).unwrap()
            );
            proof.push(json!({"company":company.id,"opening_epoch":status["opening_epoch"],"records":status["records"],"world_size":world,"resources":metrics,"qualified_source_locators":qualified,"runtime_reference_bytes":runtime.to_string().len(),"workbench_turns":session.turn(),"candidate_revision":session.candidate_revision(),"issuer_evidence":"accepted_business_provenance","employment":"separate_source_required","traffic_exercised":false}));
        }
        assert_eq!(proof.len(), 4);
        println!(
            "BUSINESS_SOURCE_PROOF {}",
            json!({"schema":"identitybench.public-readonly-business-source-proof.v1","rows":proof})
        );
        assert!(
            proof
                .iter()
                .all(|row| row["world_size"]["gate"]["status"] == "passed"),
            "full world-size gate failed: {proof:?}"
        );
    }

    #[test]
    fn workload_source_requires_public_revision_and_preserves_operator_source_ownership() {
        for mut company in crate::companies::load_dev_companies().unwrap() {
            let opted_in =
                ["meridian", "forge", "orchard", "lattice"].contains(&company.id.as_str());
            assert_eq!(bundle(&company).is_some(), opted_in);
            assert_eq!(declares_business_work_order(&company), opted_in);
            if opted_in {
                company.public_business_workload_revision = Some("unsupported".into());
                assert!(declares_business_work_order(&company));
                assert!(declared_request_tick(&company).is_none());
            }
            company.public_business_workload_revision = None;
            assert!(
                bundle(&company).is_none(),
                "{} inherited by metadata only",
                company.id
            );
        }

        let mut company = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "meridian")
            .unwrap();
        company.operator_sources = Some(vec![]);
        assert!(bundle(&company).is_none());
        assert!(!declares_business_work_order(&company));
    }

    #[test]
    fn workload_source_is_not_inherited_by_another_agent_profile() {
        let mut company = crate::companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "lattice")
            .unwrap();
        assert!(bundle(&company).is_some());
        company.domain_profile = Some(
            serde_json::from_value(serde_json::json!({"agent_governance":{
                "tenant":"tenant-north","mandate_id":"change-42",
                "approved_resource":"ledger/current","out_of_scope_resource":"ledger/history",
                "receiver_id":"audit-peer-7","interface_url":"https://audit.synthetic.invalid/a2a/v2",
                "skill_id":"audit-access"}}))
            .unwrap(),
        );
        crate::companies::validate_domain_profile(&company).unwrap();
        assert!(bundle(&company).is_none());
    }
}
