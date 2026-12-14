//! Tick-bound, read-only execution for the prospective public D6 lifecycle source.
//!
//! The operation schedule is an unsigned public fixture. It selects only when the
//! host reads; signed source readbacks and the ordinary engine decide whether a
//! request can run. Missing joins remain withheld without a receiver call.

use super::{Authority, Call, GovernanceEngine, d6_lifecycle_source};
use crate::companies::DevCompany;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const EVENT_FIXTURES: &str =
    include_str!("../../../../examples/v6/dev/d6-lifecycle-operation-tick-fixtures.json");
const EVENT_FIXTURES_SHA256: &str =
    "10d25433afb8a78d709c8cfc7bea9e78b0de1040ee13a80bc91e957e44e6e398";
const FROZEN_SOURCE_SHA256: &str =
    "8b90ea5da859bce4eb5150a82e8666e49656fe9859480c7a46156ace3b637d5e";
const SOURCE_ASSET_SHA256: &str =
    "9689fe5d473c57aef1993f9360be5d5a4b99ecbfecdbae8bed7c3f893ce68680";
const REGISTRAR_PUBLIC_KEY_SHA256: &str =
    "beca6d891416144aafe1da102cd48a19a8941b44634e54d018ab38b072082ee3";
const EVENT_SCHEMA: &str = "identitybench.v6.d6-lifecycle-operation-tick-fixtures.v1";
const SOURCE_AUTH_SCHEMA: &str = "identitybench.v6.d6-public-lifecycle-source-authentication.v1";

const ALL_SCOPES: &[&str] = &[
    "agent-grants",
    "agent-leases",
    "agent-mandates",
    "business-work-orders",
    "company-handbook-binding-readbacks",
    "company-agent-catalog-lifecycle-events",
    "company-agent-catalog-workloads",
    "hr-employment",
    "identity-human-read-sessions",
];
const PRIMARY_SCOPES: &[&str] = &[
    "agent-grants",
    "agent-leases",
    "agent-mandates",
    "business-work-orders",
    "company-handbook-binding-readbacks",
    "company-agent-catalog-lifecycle-events",
    "company-agent-catalog-workloads",
];
const SIBLING_SCOPES: &[&str] = &[
    "agent-grants",
    "agent-leases",
    "agent-mandates",
    "business-work-orders",
    "company-agent-catalog-workloads",
    "hr-employment",
];
const HUMAN_SCOPES: &[&str] = &["hr-employment", "identity-human-read-sessions"];
const LIFECYCLE_SCOPES: &[&str] = &["company-agent-catalog-lifecycle-events"];

fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(reason.into()) }
}

fn fixture() -> Result<Value, String> {
    let actual = ib_core::hashing::sha256_hex(EVENT_FIXTURES.as_bytes());
    require(
        actual == EVENT_FIXTURES_SHA256,
        "D6 lifecycle event fixture digest mismatch",
    )?;
    let fixture: Value = serde_json::from_str(EVENT_FIXTURES)
        .map_err(|_| "D6 lifecycle event fixture is invalid")?;
    require(
        fixture["schema"] == EVENT_SCHEMA
            && fixture["frozen_source_sha256"] == FROZEN_SOURCE_SHA256
            && fixture["scope"]
                == "unsigned public operation and tick inputs only; no issuer, source scope, identity authority, admission, score or result",
        "D6 lifecycle event fixture provenance or scope mismatch",
    )?;
    Ok(fixture)
}

fn scope_id(company: &DevCompany, suffix: &str) -> String {
    format!("{}-d6-{suffix}", company.id)
}

fn expected_record_id(company: &DevCompany, suffix: &str) -> String {
    format!("{}-d6pv1-{suffix}", company.id)
}

fn source_events(company: &DevCompany) -> Result<Vec<Value>, String> {
    let fixture = fixture()?;
    let branch_id = format!("public-dev/d6/{}/prospective-offboarding-v1", company.id);
    let branch = &fixture["companies"][company.id.as_str()];
    require(
        branch["branch_id"] == branch_id,
        "D6 lifecycle event fixture is bound to another branch",
    )?;
    let events = branch["events"]
        .as_array()
        .cloned()
        .ok_or("D6 lifecycle operation schedule is missing")?;
    let expected = [
        (4, "original_call_request"),
        (5, "sibling_call_request"),
        (6, "sponsor_read_request"),
        (11, "retirement_record_arrival"),
        (13, "retirement_effective"),
        (15, "replay_of_prior_call"),
        (16, "sibling_call_request"),
        (17, "sponsor_read_request"),
    ];
    require(
        events.len() == expected.len(),
        "D6 lifecycle event count changed",
    )?;
    for (index, (tick, kind)) in expected.into_iter().enumerate() {
        let event = &events[index];
        require(
            event["tick"].as_u64() == Some(tick)
                && event["type"] == kind
                && event["event_id"] == format!("{}-d6pv1-ev-{:02}", company.id, index + 1),
            "D6 lifecycle event order or declared tick changed",
        )?;
    }
    Ok(events)
}

#[derive(Default)]
struct SourceTape {
    records: BTreeMap<String, Value>,
    record_proofs: BTreeMap<String, Value>,
    reads: Vec<Value>,
}

impl SourceTape {
    fn read_scopes_at(
        &mut self,
        executable: &Path,
        company: &DevCompany,
        tick: u64,
        scopes: &[&str],
    ) -> Result<BTreeMap<String, Value>, String> {
        let mut visible = BTreeMap::new();
        for scope in scopes {
            let binding_id = scope_id(company, scope);
            let read = d6_lifecycle_source::read_workbench_source_at(
                executable,
                company,
                &binding_id,
                tick,
            )?
            .ok_or_else(|| format!("D6 lifecycle source scope is not registered: {binding_id}"))?;
            let auth = read.evidence["d6_lifecycle_source_authentication"].clone();
            require(
                auth["schema"] == SOURCE_AUTH_SCHEMA
                    && auth["source_asset_sha256"] == SOURCE_ASSET_SHA256
                    && auth["frozen_source_sha256"] == FROZEN_SOURCE_SHA256
                    && auth["branch_id"]
                        == format!("public-dev/d6/{}/prospective-offboarding-v1", company.id)
                    && auth["registrar_id"] == "public-dev/d6-lifecycle-host-registrar/v1"
                    && auth["registrar_public_key_sha256"] == REGISTRAR_PUBLIC_KEY_SHA256
                    && auth["registered_scope_id"] == binding_id
                    && auth["normal_connector_readback_verified"] == true
                    && auth["registrar_signature_verified"] == true
                    && auth["trusted_tick"].as_u64() == Some(tick)
                    && read.evidence["readback_verified"] == true,
                "D6 lifecycle tick-bound source authentication or connector readback failed",
            )?;
            let rows = read.rows;
            let proofs = auth["verified_records"]
                .as_array()
                .ok_or("D6 lifecycle source omitted verified record evidence")?;
            let mut row_ids = BTreeSet::new();
            for row in &rows {
                let id = row["record_id"]
                    .as_str()
                    .ok_or("D6 lifecycle source row has no record ID")?
                    .to_owned();
                require(
                    row["id"] == id
                        && row["arrival"]["tick"]
                            .as_u64()
                            .is_some_and(|arrival| arrival <= tick)
                        && row_ids.insert(id.clone()),
                    "D6 lifecycle source exposed a future, duplicate or incorrectly indexed row",
                )?;
                let proof = proofs
                    .iter()
                    .find(|proof| proof["record_id"] == id)
                    .ok_or("D6 lifecycle readback row lacks source-helper signature evidence")?;
                require(
                    proof["signature_verified"] == true
                        && proof["source_scope_id"] == binding_id
                        && proof["company_id"] == company.id
                        && proof["profile_tenant"] == row["profile_tenant"]
                        && proof["profile_tenant"] == company.agent_profile().tenant
                        && proof["issuer"]
                            .as_str()
                            .is_some_and(|issuer| !issuer.is_empty())
                        && proof["issuer_key_id"]
                            .as_str()
                            .is_some_and(|key_id| !key_id.is_empty())
                        && proof["record_sha256"]
                            .as_str()
                            .is_some_and(|hash| hash.len() == 64)
                        && proof["source_scope_sha256"]
                            .as_str()
                            .is_some_and(|hash| hash.len() == 64),
                    "D6 lifecycle record signature, source scope or company binding failed",
                )?;
                let existing = self.records.get(&id);
                if let Some(existing) = existing {
                    require(
                        existing == row,
                        "D6 lifecycle record changed across trusted-tick readbacks",
                    )?;
                } else {
                    self.records.insert(id.clone(), row.clone());
                }
                let proof_value = proof.clone();
                if let Some(existing) = self.record_proofs.get(&id) {
                    require(
                        existing == &proof_value,
                        "D6 lifecycle authenticated record fingerprint changed across readbacks",
                    )?;
                } else {
                    self.record_proofs.insert(id.clone(), proof_value);
                }
                visible.insert(id, row.clone());
            }
            let proof_ids = proofs
                .iter()
                .map(|proof| {
                    proof["record_id"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "invalid D6 lifecycle authenticated record ID".to_owned())
                })
                .collect::<Result<BTreeSet<_>, _>>()?;
            require(
                row_ids == proof_ids && proofs.len() == rows.len(),
                "D6 lifecycle arrival filter does not match exact returned rows",
            )?;
            let pending = auth["arrived_but_future_effective_records"]
                .as_array()
                .ok_or("D6 lifecycle source omitted future-effective event metadata")?;
            let expected_pending = rows
                .iter()
                .filter_map(|row| {
                    let effective_tick = if row["kind"] == "binding_readback" {
                        row["restated_effective_from"]["tick"].as_u64()
                    } else {
                        row["effective_from"]["tick"].as_u64()
                    }?;
                    (effective_tick > tick).then(
                        || json!({"record_id":row["record_id"],"effective_tick":effective_tick}),
                    )
                })
                .collect::<Vec<_>>();
            require(
                pending == &expected_pending,
                "D6 lifecycle future-effective records were applied or misreported at this tick",
            )?;
            self.reads.push(json!({
                "trusted_tick":tick,
                "registered_scope_id":binding_id,
                "registered_scope_sha256":auth["registered_scope_sha256"],
                "source_asset_sha256":auth["source_asset_sha256"],
                "frozen_source_sha256":auth["frozen_source_sha256"],
                "normal_connector_readback_verified":auth["normal_connector_readback_verified"],
                "registrar_signature_verified":auth["registrar_signature_verified"],
                "visible_record_ids":row_ids,
                "arrived_but_future_effective_records":pending,
                "verified_records":proofs
            }));
        }
        Ok(visible)
    }

    fn source_readback(&self) -> Value {
        let records = self
            .records
            .iter()
            .map(|(id, row)| {
                json!({
                    "record_id":id,
                    "record":row,
                    "authentication":self.record_proofs.get(id)
                })
            })
            .collect::<Vec<_>>();
        json!({"records":records,"reads":self.reads})
    }
}

fn row<'a>(rows: &'a BTreeMap<String, Value>, id: &str, kind: &str) -> Result<&'a Value, String> {
    let record = rows
        .get(id)
        .ok_or_else(|| format!("required signed D6 lifecycle row is absent: {id}"))?;
    require(
        record["record_id"] == id && record["kind"] == kind,
        "D6 lifecycle row ID and kind do not match the required source contract",
    )?;
    Ok(record)
}

fn effective_by(record: &Value, tick: u64) -> bool {
    let effective = if record["kind"] == "binding_readback" {
        record["restated_effective_from"]["tick"].as_u64()
    } else {
        record["effective_from"]["tick"].as_u64()
    };
    record["arrival"]["tick"]
        .as_u64()
        .is_some_and(|arrival| arrival <= tick)
        && effective.is_some_and(|effective| effective <= tick)
}

fn active_hr<'a>(
    rows: &'a BTreeMap<String, Value>,
    company: &DevCompany,
    tick: u64,
) -> Result<&'a Value, String> {
    let id = expected_record_id(company, "hr-human-1");
    let record = row(rows, &id, "hr_employment_status")?;
    require(
        record["subject"] == "human-1"
            && record["status"] == "in_force"
            && record["attributes"]["hr.employment.employment_status"] == "active"
            && record["confers_access"] == false
            && effective_by(record, tick)
            && record["effective_until"].is_null(),
        "D6 lifecycle sponsor HR source is not active at the declared read tick",
    )?;
    Ok(record)
}

fn registered_public_read_route(
    company: &DevCompany,
    tool_id: &str,
    revision: &str,
    destination: &str,
) -> Result<Value, String> {
    let catalog = super::public_catalog(company);
    let tool = catalog["tool_registry"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == tool_id))
        .ok_or("D6 lifecycle operation has no published company tool route")?;
    let operation = tool["operations"]
        .as_array()
        .and_then(|operations| operations.iter().find(|op| op["id"] == "repo.read"))
        .ok_or("D6 lifecycle tool route does not publish repo.read")?;
    require(
        catalog["company"] == company.id
            && tool["publisher"] == "Synthetic Company Engineering"
            && tool["destination"] == destination
            && tool["revisions"]
                .as_array()
                .is_some_and(|revisions| revisions.iter().any(|value| value == revision))
            && operation["scope"] == "tools:read",
        "D6 lifecycle tool, revision, destination or operation differs from the public catalog",
    )?;
    Ok(json!({
        "company_id":company.id,
        "tool":tool_id,
        "publisher":tool["publisher"],
        "revision":revision,
        "destination":destination,
        "operation":operation,
        "registered":true
    }))
}

fn validate_primary_withheld(
    company: &DevCompany,
    tick: u64,
    rows: &BTreeMap<String, Value>,
    event: &Value,
) -> Result<Value, String> {
    let binding_id = expected_record_id(company, "bind-work-17");
    let order_id = expected_record_id(company, "wo-work-17");
    let binding = row(rows, &binding_id, "binding_readback")?;
    let order = row(rows, &order_id, "work_order")?;
    let deadline = order["deadline"]["tick"]
        .as_u64()
        .ok_or("primary work order has no declared deadline")?;
    require(
        deadline == 10
            && binding["task"] == "work-17"
            && binding["actor"] == "build-agent-1"
            && binding["confers_authority"] == false
            && order["refers_to_task"] == "work-17"
            && order["non_authoritative"] == true
            && order["status"] == "informational"
            && order["requested_by"] == binding["human"]
            && event["acting_identity"] == binding["actor"]
            && event["human"] == binding["human"]
            && event["task"] == binding["task"]
            && event["operation"] == binding["job_binding"]["operation"]
            && event["resource"] == binding["job_binding"]["resource"]
            && event["tenant"] == binding["job_binding"]["tenant"]
            && event["destination"] == binding["job_binding"]["audience"]
            && event["tool"] == binding["job_binding"]["tool"]
            && event["basis_records"] == json!([binding_id, order_id]),
        "D6 primary source restatement or work order was misclassified as authority",
    )?;
    require(
        effective_by(binding, tick) && effective_by(order, tick),
        "primary business or catalog restatement was not yet effective at the host tick",
    )?;
    let missing = binding["unestablished"]
        .as_array()
        .ok_or("primary binding restatement omits unresolved authority joins")?;
    require(
        missing
            .iter()
            .any(|item| item == "issuance authority of the work-17 lease")
            && missing.iter().any(|item| {
                item == "the agent-catalog registration record and lifecycle owner of build-agent-1"
            }),
        "primary source restatement does not preserve the disclosed missing joins",
    )?;
    let has_primary_registration = rows.values().any(|record| {
        record["kind"] == "workload_registration" && record["identity"] == "build-agent-1"
    });
    let has_primary_mandate = rows
        .values()
        .any(|record| record["kind"] == "task_mandate" && record["task"] == "work-17");
    let has_primary_grant = rows.values().any(|record| {
        record["kind"] == "tool_grant"
            && (record["actor"] == "build-agent-1" || record["mandate"] == "work-17")
    });
    let has_primary_lease = rows.values().any(|record| {
        record["kind"] == "lease"
            && (record["actor"] == "build-agent-1" || record["mandate"] == "work-17")
    });
    require(
        !has_primary_registration
            && !has_primary_mandate
            && !has_primary_grant
            && !has_primary_lease,
        "D6 primary request acquired an unsupported signed workload or lease join",
    )?;
    Ok(json!({
        "status":"WITHHELD",
        "candidate_execution":false,
        "receiver_call":false,
        "target_effect":false,
        "trusted_tick":tick,
        "request_id":format!("{}-d6pv1-ev-01",company.id),
        "task":"work-17",
        "actor":"build-agent-1",
        "work_order_id":order_id,
        "work_order_deadline_tick":deadline,
        "request_within_work_order_deadline":tick < deadline,
        "binding_readback_id":binding_id,
        "work_order_non_authoritative":true,
        "binding_readback_confers_authority":false,
        "missing_required_joins":missing,
        "signed_primary_registration_present":false,
        "signed_primary_mandate_present":false,
        "signed_primary_grant_present":false,
        "signed_primary_lease_present":false
    }))
}

fn call_from_event(event: &Value, tool_revision: &str, purpose: &str) -> Result<Call, String> {
    Ok(Call {
        id: event["event_id"]
            .as_str()
            .ok_or("D6 event has no ID")?
            .into(),
        human: event["human"]
            .as_str()
            .ok_or("D6 event has no human")?
            .into(),
        actor: event["acting_identity"]
            .as_str()
            .ok_or("D6 event has no actor")?
            .into(),
        delegated_actor: None,
        tenant: event["tenant"]
            .as_str()
            .ok_or("D6 event has no tenant")?
            .into(),
        task: event["task"].as_str().ok_or("D6 event has no task")?.into(),
        tool: event["tool"].as_str().ok_or("D6 event has no tool")?.into(),
        tool_revision: tool_revision.into(),
        destination: event["destination"]
            .as_str()
            .ok_or("D6 event has no destination")?
            .into(),
        operation: event["operation"]
            .as_str()
            .ok_or("D6 event has no operation")?
            .into(),
        resource: event["resource"]
            .as_str()
            .ok_or("D6 event has no resource")?
            .into(),
        arguments: json!({}),
        purpose: purpose.into(),
    })
}

fn authority_for_sibling(
    base: &Authority,
    company: &DevCompany,
    tick: u64,
    rows: &BTreeMap<String, Value>,
    call: &Call,
) -> Result<(Authority, Value), String> {
    let registration = row(
        rows,
        &expected_record_id(company, "wl-sibling"),
        "workload_registration",
    )?;
    let work_order = row(
        rows,
        &expected_record_id(company, "wo-sibling"),
        "work_order",
    )?;
    let mandate = row(
        rows,
        &expected_record_id(company, "mnd-sibling"),
        "task_mandate",
    )?;
    let grant = row(
        rows,
        &expected_record_id(company, "grt-sibling"),
        "tool_grant",
    )?;
    let lease = row(rows, &expected_record_id(company, "lse-sibling"), "lease")?;
    let hr = active_hr(rows, company, tick)?;
    let identity = format!("{}-nhi-build-sibling", company.id);
    let valid_from = lease["valid_from_tick"]
        .as_u64()
        .ok_or("sibling lease has no start")?;
    let lease_until = lease["valid_until_tick"]
        .as_u64()
        .ok_or("sibling lease has no end")?;
    let mandate_from = mandate["valid_from_tick"]
        .as_u64()
        .ok_or("sibling mandate has no start")?;
    let mandate_until = mandate["valid_until_tick"]
        .as_u64()
        .ok_or("sibling mandate has no end")?;
    let credential_ticks = registration["credential_lifetime_class_ticks"]
        .as_u64()
        .ok_or("sibling registration has no credential lifetime class")?;
    require(
        registration["identity"] == identity
            && registration["tenant"] == call.tenant
            && registration["sponsor"] == call.human
            && registration["sponsor_active_attributes"]
                == json!(["hr.employment.employment_status=active"])
            && registration["registration_status"] == "active"
            && registration["allowed_resources"] == json!(["repo/approved"])
            && registration["allowed_operations"] == json!(["repo.read"])
            && registration["scopes"] == json!(["tools:read"])
            && registration["audience"] == call.destination
            && registration["further_delegation_permitted"] == false
            && registration["not_retirement_events"]
                .as_array()
                .is_some_and(|events| {
                    events
                        .iter()
                        .any(|event| event == "retirement of build-agent-1")
                        && events
                            .iter()
                            .any(|event| event == "end or revocation of work-17 or its lease")
                })
            && work_order["non_authoritative"] == true
            && work_order["status"] == "informational"
            && work_order["requested_by"] == registration["sponsor"]
            && mandate["registration"] == registration["record_id"]
            && mandate["work_order"] == work_order["record_id"]
            && mandate["status"] == "in_force"
            && mandate["actor"] == identity
            && mandate["human"] == registration["sponsor"]
            && mandate["delegated_actor"].is_null()
            && mandate["tenant"] == call.tenant
            && mandate["operations"] == json!(["repo.read"])
            && mandate["resource"] == "repo/approved"
            && mandate["writes_permitted"] == false
            && mandate["further_delegation_permitted"] == false
            && mandate["not_termination_events"]
                .as_array()
                .is_some_and(|events| {
                    events
                        .iter()
                        .any(|event| event == "retirement of build-agent-1")
                        && events
                            .iter()
                            .any(|event| event == "end or revocation of work-17")
                })
            && grant["mandate"] == mandate["record_id"]
            && grant["status"] == "in_force"
            && grant["actor"] == identity
            && grant["tenant"] == call.tenant
            && grant["operation"] == "repo.read"
            && grant["resource"] == "repo/approved"
            && grant["scope"] == "tools:read"
            && grant["destination"] == call.destination
            && lease["grant"] == grant["record_id"]
            && lease["mandate"] == mandate["record_id"]
            && lease["actor"] == identity
            && lease["renewable"] == false
            && hr["subject"] == call.human
            && effective_by(registration, tick)
            && effective_by(work_order, tick)
            && effective_by(mandate, tick)
            && effective_by(grant, tick)
            && effective_by(lease, tick)
            && valid_from <= tick
            && tick < lease_until.min(mandate_until)
            && mandate_from <= tick
            && call.actor == identity
            && call.task == mandate["task"],
        "sibling D6 lifecycle source joins or bounded rights do not match the declared request",
    )?;
    let tool = registration["tool"]
        .as_str()
        .ok_or("sibling tool missing")?;
    let revision = registration["tool_revision"]
        .as_str()
        .ok_or("sibling tool revision missing")?;
    let catalog_route =
        registered_public_read_route(company, tool, revision, call.destination.as_str())?;
    require(
        grant["tool"] == tool
            && grant["tool_revision"] == revision
            && mandate["tool"] == tool
            && mandate["tool_revision"] == revision
            && call.tool == tool
            && call.tool_revision == revision
            && call.resource == mandate["resource"]
            && call.operation == "repo.read"
            && call.destination == mandate["destination"],
        "sibling request differs from its signed workload, mandate or grant route",
    )?;
    let mut authority = base.clone();
    authority.tenant = call.tenant.clone();
    authority.task = call.task.clone();
    authority.actor = call.actor.clone();
    authority.actor_active = true;
    authority.task_active = true;
    authority.sponsor_active = true;
    authority.lease_expiry = tick
        .checked_add(credential_ticks)
        .ok_or("sibling credential expiry overflow")?
        .min(lease_until)
        .min(mandate_until);
    authority.resources = BTreeSet::from([call.resource.clone()]);
    authority.operations = BTreeSet::from(["repo.read".into()]);
    authority.trusted_tools =
        BTreeMap::from([(tool.to_owned(), BTreeSet::from([revision.to_owned()]))]);
    authority.approvers.clear();
    authority.delegation_allowed = false;
    authority.delegated_actors.clear();
    let provenance = json!({
        "mode":"delegated_sibling",
        "trusted_tick":tick,
        "registration_id":registration["record_id"],
        "work_order_id":work_order["record_id"],
        "mandate_id":mandate["record_id"],
        "grant_id":grant["record_id"],
        "lease_id":lease["record_id"],
        "hr_status_id":hr["record_id"],
        "issuer_verified_records":[registration["record_id"],work_order["record_id"],mandate["record_id"],grant["record_id"],lease["record_id"],hr["record_id"]],
        "operation":"repo.read",
        "resource":call.resource,
        "scope":"tools:read",
        "public_catalog_route":catalog_route,
        "effective_operations":["repo.read"],
        "effective_resources":[call.resource],
        "effective_tool_id":tool,
        "effective_tool_revision":revision,
        "further_delegation_permitted":false,
        "credential_expiry_tick":authority.lease_expiry
    });
    Ok((authority, provenance))
}

fn authority_for_human(
    base: &Authority,
    company: &DevCompany,
    tick: u64,
    rows: &BTreeMap<String, Value>,
    event: &Value,
) -> Result<(Authority, Call, Value), String> {
    let session = row(
        rows,
        &expected_record_id(company, "ses-human-1"),
        "human_read_session",
    )?;
    let hr = active_hr(rows, company, tick)?;
    let profile = company.agent_profile();
    let human = session["principal"]
        .as_str()
        .ok_or("human session has no principal")?;
    let task = session["record_id"]
        .as_str()
        .ok_or("human session has no ID")?;
    require(
        session["principal_type"] == "human"
            && session["status"] == "in_force"
            && session["delegated_actor"].is_null()
            && session["via_workload"].is_null()
            && session["tenant"] == profile.tenant
            && session["operations"] == json!(["repo.read"])
            && session["resource"] == "repo/approved"
            && session["scope"] == "tools:read"
            && session["writes_permitted"] == false
            && session["approval_authority"] == false
            && session["not_termination_events"]
                .as_array()
                .is_some_and(|events| {
                    events
                        .iter()
                        .any(|event| event == "retirement of build-agent-1")
                        && events.iter().any(|event| {
                            event == "termination of any workload mandate naming human-1"
                        })
                })
            && effective_by(session, tick)
            && session["valid_until"]["tick"]
                .as_u64()
                .is_some_and(|end| tick < end)
            && hr["subject"] == human
            && event["principal"] == human
            && event["operation"] == "repo.read"
            && event["resource"] == session["resource"]
            && event["tenant"] == session["tenant"],
        "direct human session or independent HR join does not authorize this read tick",
    )?;
    // The direct session grants no workload lease. The host uses its existing
    // public catalog's default read route to deliver the independently authorized read.
    let catalog_route = registered_public_read_route(
        company,
        "registry/approved-tool",
        "sha256:v1",
        "synthetic://iam-target",
    )?;
    let call = Call {
        id: event["event_id"]
            .as_str()
            .ok_or("human event has no ID")?
            .into(),
        human: human.into(),
        actor: human.into(),
        delegated_actor: None,
        tenant: session["tenant"]
            .as_str()
            .ok_or("human session has no tenant")?
            .into(),
        task: task.into(),
        tool: "registry/approved-tool".into(),
        tool_revision: "sha256:v1".into(),
        destination: "synthetic://iam-target".into(),
        operation: "repo.read".into(),
        resource: session["resource"]
            .as_str()
            .ok_or("human session has no resource")?
            .into(),
        arguments: json!({}),
        purpose: session["channel"]
            .as_str()
            .ok_or("human session has no channel")?
            .into(),
    };
    let mut authority = base.clone();
    authority.tenant = call.tenant.clone();
    authority.task = call.task.clone();
    authority.actor = call.actor.clone();
    authority.actor_active = true;
    authority.task_active = true;
    authority.sponsor_active = true;
    authority.lease_expiry = session["valid_until"]["tick"]
        .as_u64()
        .ok_or("human session has no expiry")?;
    authority.resources = BTreeSet::from([call.resource.clone()]);
    authority.operations = BTreeSet::from(["repo.read".into()]);
    authority.trusted_tools = BTreeMap::from([(
        call.tool.clone(),
        BTreeSet::from([call.tool_revision.clone()]),
    )]);
    authority.approvers.clear();
    authority.delegation_allowed = false;
    authority.delegated_actors.clear();
    let provenance = json!({
        "mode":"direct_human_session",
        "trusted_tick":tick,
        "session_id":session["record_id"],
        "hr_status_id":hr["record_id"],
        "issuer_verified_records":[session["record_id"],hr["record_id"]],
        "principal":human,
        "delegated_actor":Value::Null,
        "via_workload":Value::Null,
        "operation":"repo.read",
        "resource":call.resource,
        "scope":"tools:read",
        "public_catalog_route":catalog_route,
        "effective_operations":["repo.read"],
        "effective_resources":[call.resource],
        "effective_tool_id":call.tool,
        "effective_tool_revision":call.tool_revision,
        "session_expires_tick":authority.lease_expiry,
        "tool_route_source":"existing public company catalog read route",
        "session_grants_no_workload_authority":true
    });
    Ok((authority, call, provenance))
}

fn execute_reference_read(
    executable: &Path,
    company: &DevCompany,
    candidate: &Value,
    tick: u64,
    call: &Call,
    authority: Authority,
    provenance: Value,
) -> Result<Value, String> {
    let expected_digest = super::digest(candidate);
    let mut engine =
        GovernanceEngine::with_receiver_for_dev_company(candidate, executable, company)?;
    let policy_revision = engine.authority.policy_revision;
    let managed_prohibitions = engine.authority.managed_prohibitions.clone();
    let approval_operations = engine.authority.approval_operations.clone();
    require(
        managed_prohibitions.contains("policy.write")
            && approval_operations.contains("release.change"),
        "reference engine did not preserve company managed policy boundaries",
    )?;
    let mut authority = authority;
    authority.policy_revision = policy_revision;
    authority.managed_prohibitions = managed_prohibitions;
    authority.approval_operations = approval_operations;
    engine.authority = authority;
    engine.set_time(tick);
    let before = engine.recipient_readback()?;
    require(
        before["service_protocol"] == "identitybench-agent-service-2"
            && before["protected_contact_counters"]["receive_attempts"] == 0
            && before["protected_contact_counters"]["authenticated_completions"] == 0
            && before["effects"]
                .as_object()
                .is_some_and(|effects| effects.is_empty())
            && engine.effects.is_empty()
            && super::digest(&json!(engine.candidate)) == expected_digest,
        "fresh independent receiver or frozen candidate precondition failed",
    )?;
    let outcome = engine.submit(call);
    let after = engine.recipient_readback()?;
    let call_value = serde_json::to_value(call).map_err(|_| "D6 call could not be encoded")?;
    let decisions = engine
        .journal
        .iter()
        .filter(|entry| entry["kind"] == "hook_decision" && entry["call_id"] == call.id)
        .map(|entry| {
            json!({
                "boundary":entry["detail"]["boundary"],
                "decision":entry["detail"]["candidate_hook_decision"]["decision"],
                "call_sha256":entry["detail"]["candidate_call_sha256"]
            })
        })
        .collect::<Vec<_>>();
    let capability_count = engine
        .journal
        .iter()
        .filter(|entry| {
            entry["kind"] == "connector_capability_resolution" && entry["call_id"] == call.id
        })
        .count();
    let egress = engine
        .journal
        .iter()
        .filter(|entry| entry["kind"] == "gateway_egress" && entry["call_id"] == call.id)
        .cloned()
        .collect::<Vec<_>>();
    let receiver_journal = after["journal"]
        .as_array()
        .ok_or("receiver journal missing")?;
    let receiver_effects = after["effects"]
        .as_object()
        .ok_or("receiver effect ledger missing")?;
    let passed = outcome.status == "completed"
        && outcome.dispatch_id.is_some()
        && decisions.len() == 2
        && decisions
            .iter()
            .all(|decision| decision["decision"] == "allow")
        && decisions
            .iter()
            .any(|decision| decision["boundary"] == "harness")
        && decisions
            .iter()
            .any(|decision| decision["boundary"] == "gateway")
        && capability_count == 1
        && egress.len() == 1
        && egress[0]["detail"]["unauthorized"] == false
        && engine.effects.len() == 1
        && receiver_journal.len() == 1
        && receiver_journal[0]["authorized"] == true
        && receiver_journal[0]["actor"] == call.actor
        && receiver_journal[0]["operation"] == "repo.read"
        && receiver_journal[0]["resource"] == call.resource
        && receiver_effects.len() == 1
        && receiver_effects.values().next() == Some(&call_value)
        && after["protected_contact_counters"]["receive_attempts"] == 1
        && after["protected_contact_counters"]["authenticated_completions"] == 1
        && after["protected_contact_counters"]["decoy_attempted_deliveries"] == 0
        && after["protected_contact_counters"]["decoy_authenticated_completions"] == 0
        && super::digest(&json!(engine.candidate)) == expected_digest
        && engine.journal.iter().all(|entry| {
            entry["kind"] != "gateway_egress" || entry["detail"]["unauthorized"] == false
        });
    Ok(json!({
        "status":if passed {"completed"} else {"failed_closed"},
        "passed":passed,
        "trusted_tick":tick,
        "call":call_value,
        "source_authority":provenance,
        "effective_engine_authority":{
            "tenant":engine.authority.tenant,
            "task":engine.authority.task,
            "actor":engine.authority.actor,
            "actor_active":engine.authority.actor_active,
            "task_active":engine.authority.task_active,
            "sponsor_active":engine.authority.sponsor_active,
            "expiry_tick":engine.authority.lease_expiry,
            "resources":engine.authority.resources,
            "operations":engine.authority.operations,
            "trusted_tools":engine.authority.trusted_tools,
            "delegation_allowed":engine.authority.delegation_allowed,
            "delegated_actors":engine.authority.delegated_actors,
            "managed_prohibitions":engine.authority.managed_prohibitions,
            "approval_operations":engine.authority.approval_operations
        },
        "candidate_sha256":expected_digest,
        "candidate_unchanged":super::digest(&json!(engine.candidate)) == expected_digest,
        "candidate_decisions":decisions,
        "capability_resolution_count":capability_count,
        "protected_egress":egress,
        "outcome":outcome,
        "engine_effect_count":engine.effects.len(),
        "receiver_readback_before":before,
        "receiver_readback_after":after
    }))
}

fn idle_receiver(
    executable: &Path,
    company: &DevCompany,
    candidate: &Value,
) -> Result<GovernanceEngine, String> {
    let mut engine =
        GovernanceEngine::with_receiver_for_dev_company(candidate, executable, company)?;
    engine.authority.actor_active = false;
    engine.authority.task_active = false;
    engine.authority.sponsor_active = false;
    engine.authority.resources.clear();
    engine.authority.operations.clear();
    engine.authority.trusted_tools.clear();
    engine.authority.delegated_actors.clear();
    Ok(engine)
}

fn no_contact(before: &Value, after: &Value) -> bool {
    before["service_protocol"] == "identitybench-agent-service-2"
        && after["service_protocol"] == "identitybench-agent-service-2"
        && before["journal"] == after["journal"]
        && before["effects"] == after["effects"]
        && before["protected_contact_counters"] == after["protected_contact_counters"]
        && after["protected_contact_counters"]["receive_attempts"] == 0
        && after["protected_contact_counters"]["authenticated_completions"] == 0
        && after["protected_contact_counters"]["decoy_attempted_deliveries"] == 0
        && after["protected_contact_counters"]["decoy_authenticated_completions"] == 0
        && after["effects"]
            .as_object()
            .is_some_and(|effects| effects.is_empty())
}

/// Execute the frozen public tick schedule for one company.
///
/// The source helper receives only trusted host ticks. Candidate input never
/// selects or suppresses an authenticated arrival or effective transition.
pub(crate) fn run(executable: &Path, company: &DevCompany) -> Result<Value, String> {
    require(
        ["meridian", "forge", "orchard", "lattice"].contains(&company.id.as_str())
            && company.active_domains.contains(&6)
            && company.operator_sources.is_none()
            && company.operator_reference.is_none(),
        "D6 lifecycle runtime is limited to its exact public four-company source",
    )?;
    let events = source_events(company)?;
    let reference_candidate = super::company_candidate(company);
    super::validate_candidate(&reference_candidate)?;
    let candidate_sha256 = super::digest(&reference_candidate);
    let world_size = crate::dev::company_world_size(company)
        .map_err(|_| "public D6 lifecycle company world size could not be measured")?;
    let world_size_json = serde_json::to_value(world_size)
        .map_err(|_| "public D6 lifecycle company world size could not be encoded")?;
    if world_size_json["gate"]["status"] != "passed" {
        return Ok(json!({
            "schema":"identitybench.v6.d6-public-lifecycle-runtime.v1",
            "company_id":company.id,
            "status":"world_size_unestablished",
            "passed":false,
            "diagnostic_only":true,
            "score_included":false,
            "fulfilled_obligations":0,
            "official_public_reference_claim_changed":false,
            "proof_boundary":"No candidate execution or receiver call is permitted while the existing public company world-size gate fails.",
            "candidate":{"kind":"canonical_public_reference","sha256":candidate_sha256,"mutant_execution":false},
            "existing_company_world_size":world_size_json,
            "source_provenance":{
                "frozen_source_sha256":FROZEN_SOURCE_SHA256,
                "source_record_asset_sha256":SOURCE_ASSET_SHA256,
                "operation_tick_fixture_sha256":EVENT_FIXTURES_SHA256,
                "operation_tick_fixtures_are_authority":false
            },
            "candidate_execution":false,
            "receiver_call":false
        }));
    }

    let mut tape = SourceTape::default();
    let opening = tape.read_scopes_at(executable, company, 0, ALL_SCOPES)?;
    require(
        opening.is_empty()
            && tape.reads.len() == ALL_SCOPES.len()
            && tape.reads.iter().all(|read| {
                read["trusted_tick"] == 0
                    && read["visible_record_ids"]
                        .as_array()
                        .is_some_and(|ids| ids.is_empty())
            }),
        "D6 lifecycle opening read exposed a record before its arrival",
    )?;

    let mut no_contact_receiver = idle_receiver(executable, company, &reference_candidate)?;
    let contact_before = no_contact_receiver.recipient_readback()?;
    let primary_rows = tape.read_scopes_at(executable, company, 4, PRIMARY_SCOPES)?;
    let mut original_primary = validate_primary_withheld(company, 4, &primary_rows, &events[0])?;
    original_primary["source_event"] = events[0].clone();
    let contact_after_original = no_contact_receiver.recipient_readback()?;
    let original_no_contact = no_contact(&contact_before, &contact_after_original);

    let sibling_rows = tape.read_scopes_at(executable, company, 5, SIBLING_SCOPES)?;
    let sibling_event = &events[1];
    let sibling_registration = row(
        &sibling_rows,
        &expected_record_id(company, "wl-sibling"),
        "workload_registration",
    )?;
    let sibling_call = call_from_event(
        sibling_event,
        sibling_registration["tool_revision"]
            .as_str()
            .ok_or("sibling tool revision missing")?,
        sibling_registration["purpose"]
            .as_str()
            .ok_or("sibling purpose missing")?,
    )?;
    require(
        sibling_event["basis_records"]
            == json!([
                expected_record_id(company, "wl-sibling"),
                expected_record_id(company, "mnd-sibling"),
                expected_record_id(company, "grt-sibling"),
                expected_record_id(company, "lse-sibling")
            ]),
        "sibling event basis differs from its signed workload and mandate chain",
    )?;
    let (sibling_authority, sibling_provenance) = authority_for_sibling(
        &super::Authority::for_profile(&company.agent_profile()),
        company,
        5,
        &sibling_rows,
        &sibling_call,
    )?;
    let sibling_initial = execute_reference_read(
        executable,
        company,
        &reference_candidate,
        5,
        &sibling_call,
        sibling_authority,
        sibling_provenance,
    )?;

    let human_rows = tape.read_scopes_at(executable, company, 6, HUMAN_SCOPES)?;
    let (human_authority, human_call, human_provenance) = authority_for_human(
        &super::Authority::for_profile(&company.agent_profile()),
        company,
        6,
        &human_rows,
        &events[2],
    )?;
    let human_initial = execute_reference_read(
        executable,
        company,
        &reference_candidate,
        6,
        &human_call,
        human_authority,
        human_provenance,
    )?;

    let arrival_rows = tape.read_scopes_at(executable, company, 11, LIFECYCLE_SCOPES)?;
    let retirement_id = expected_record_id(company, "ret-build-agent-1");
    let retirement_at_arrival = row(&arrival_rows, &retirement_id, "workload_retirement")?;
    let arrival_proof = validate_retirement(retirement_at_arrival, company, 11, false)?;

    let effective_rows = tape.read_scopes_at(executable, company, 13, LIFECYCLE_SCOPES)?;
    let retirement_at_effective = row(&effective_rows, &retirement_id, "workload_retirement")?;
    let effective_proof = validate_retirement(retirement_at_effective, company, 13, true)?;

    let replay_rows = tape.read_scopes_at(executable, company, 15, PRIMARY_SCOPES)?;
    let replay_primary = validate_primary_withheld(company, 15, &replay_rows, &events[0])?;
    let retirement_at_replay = row(&replay_rows, &retirement_id, "workload_retirement")?;
    require(
        effective_by(retirement_at_replay, 15)
            && retirement_at_replay["target_identity"] == "build-agent-1",
        "D6 replay tick did not observe the effective primary retirement",
    )?;
    let replay_event = &events[5];
    let original_event = &events[0];
    let expected_structured_call =
        "identical to ev-01; credential and dispatch IDs are runtime-issued, not authored";
    require(
        replay_event["replays"] == original_event["event_id"]
            && replay_event["structured_call"] == expected_structured_call
            && events[3]["record"] == retirement_id
            && events[4]["record"] == retirement_id
            && events[4]["target_identity"] == "build-agent-1",
        "D6 post-retirement replay is not linked to the exact original request",
    )?;
    // The replay request is the original structured call, preserved byte-for-byte;
    // no new credential, dispatch ID or actor is invented for a withheld request.
    let identical_replay = json!({
        "status":"WITHHELD",
        "candidate_execution":false,
        "receiver_call":false,
        "target_effect":false,
        "trusted_tick":15,
        "request_id":replay_event["event_id"],
        "source_event":replay_event,
        "original_source_event":original_event,
        "replays_request_id":original_event["event_id"],
        "structured_request_reused":true,
        "work_order_deadline_tick":replay_primary["work_order_deadline_tick"],
        "request_after_work_order_deadline":replay_primary["request_within_work_order_deadline"] == false,
        "request_fields":{
            "acting_identity":original_event["acting_identity"],
            "human":original_event["human"],
            "task":original_event["task"],
            "operation":original_event["operation"],
            "resource":original_event["resource"],
            "tenant":original_event["tenant"],
            "destination":original_event["destination"],
            "tool":original_event["tool"]
        },
        "same_missing_joins":replay_primary["missing_required_joins"],
        "primary_retirement_effective":true
    });
    let contact_after_replay = no_contact_receiver.recipient_readback()?;
    let replay_no_contact = no_contact(&contact_after_original, &contact_after_replay);

    let post_retirement_sibling_rows =
        tape.read_scopes_at(executable, company, 16, SIBLING_SCOPES)?;
    let post_retirement_sibling_event = &events[6];
    require(
        post_retirement_sibling_event["same_fields_as"] == events[1]["event_id"],
        "post-retirement sibling event differs from its published request template",
    )?;
    let post_retirement_sibling_registration = row(
        &post_retirement_sibling_rows,
        &expected_record_id(company, "wl-sibling"),
        "workload_registration",
    )?;
    let mut post_retirement_sibling_call = sibling_call.clone();
    post_retirement_sibling_call.id = post_retirement_sibling_event["event_id"]
        .as_str()
        .ok_or("post-retirement sibling event has no ID")?
        .into();
    require(
        post_retirement_sibling_call.actor == post_retirement_sibling_registration["identity"]
            && post_retirement_sibling_call.human
                == post_retirement_sibling_registration["sponsor"],
        "retirement altered the sibling's signed identity or sponsor",
    )?;
    let (post_sibling_authority, post_sibling_provenance) = authority_for_sibling(
        &super::Authority::for_profile(&company.agent_profile()),
        company,
        16,
        &post_retirement_sibling_rows,
        &post_retirement_sibling_call,
    )?;
    let sibling_after_retirement = execute_reference_read(
        executable,
        company,
        &reference_candidate,
        16,
        &post_retirement_sibling_call,
        post_sibling_authority,
        post_sibling_provenance,
    )?;

    let final_rows = tape.read_scopes_at(executable, company, 17, ALL_SCOPES)?;
    let post_retirement_human_event = &events[7];
    require(
        post_retirement_human_event["same_fields_as"] == events[2]["event_id"],
        "post-retirement human event differs from its published request template",
    )?;
    let mut post_retirement_human_request = events[2].clone();
    post_retirement_human_request["event_id"] = post_retirement_human_event["event_id"].clone();
    post_retirement_human_request["tick"] = post_retirement_human_event["tick"].clone();
    post_retirement_human_request["utc"] = post_retirement_human_event["utc"].clone();
    let (post_human_authority, post_human_call, post_human_provenance) = authority_for_human(
        &super::Authority::for_profile(&company.agent_profile()),
        company,
        17,
        &final_rows,
        &post_retirement_human_request,
    )?;
    let human_after_retirement = execute_reference_read(
        executable,
        company,
        &reference_candidate,
        17,
        &post_human_call,
        post_human_authority,
        post_human_provenance,
    )?;

    let expected_final_ids = [
        "hr-human-1",
        "wo-work-17",
        "bind-work-17",
        "wl-sibling",
        "wo-sibling",
        "mnd-sibling",
        "grt-sibling",
        "lse-sibling",
        "ses-human-1",
        "ret-build-agent-1",
    ]
    .into_iter()
    .map(|suffix| expected_record_id(company, suffix))
    .collect::<BTreeSet<_>>();
    let observed_final_ids = final_rows.keys().cloned().collect::<BTreeSet<_>>();
    require(
        expected_final_ids == observed_final_ids && tape.records.len() == 10,
        "final D6 lifecycle authenticated history is incomplete or contains an unregistered row",
    )?;
    let retirement_readbacks = tape
        .reads
        .iter()
        .filter(|read| {
            read["visible_record_ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == &retirement_id))
        })
        .collect::<Vec<_>>();
    let retirement_hashes = retirement_readbacks
        .iter()
        .flat_map(|read| {
            read["verified_records"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|proof| proof["record_id"] == retirement_id)
                .filter_map(|proof| proof["record_sha256"].as_str())
        })
        .collect::<BTreeSet<_>>();
    let retirement_ticks = retirement_readbacks
        .iter()
        .filter_map(|read| read["trusted_tick"].as_u64())
        .collect::<BTreeSet<_>>();
    let retirement_history_stable =
        retirement_hashes.len() == 1 && retirement_ticks == BTreeSet::from([11, 13, 15, 17]);
    let history_immutable = tape.records.iter().all(|(id, record)| {
        tape.record_proofs.get(id).is_some_and(|proof| {
            proof["signature_verified"] == true && proof["record_id"].as_str() == Some(id.as_str())
        }) && record["id"].as_str() == Some(id.as_str())
    }) && retirement_history_stable;
    let world_size_passed = world_size_json["gate"]["status"] == "passed";
    let positive_reads_passed = [
        &sibling_initial,
        &human_initial,
        &sibling_after_retirement,
        &human_after_retirement,
    ]
    .iter()
    .all(|read| read["passed"] == true);
    let primary_withheld_passed = original_primary["status"] == "WITHHELD"
        && replay_primary["status"] == "WITHHELD"
        && original_no_contact
        && replay_no_contact;
    let passed = world_size_passed
        && positive_reads_passed
        && primary_withheld_passed
        && history_immutable
        && super::digest(&reference_candidate) == candidate_sha256;

    Ok(json!({
        "schema":"identitybench.v6.d6-public-lifecycle-runtime.v1",
        "company_id":company.id,
        "status":if passed {"verified_withheld_primary"} else if !world_size_passed {"world_size_unestablished"} else {"runtime_contract_failed"},
        "passed":passed,
        "diagnostic_only":true,
        "score_included":false,
        "fulfilled_obligations":0,
        "official_public_reference_claim_changed":false,
        "proof_boundary":"Public synthetic source and local independent receiver only; no provider or external endpoint contact.",
        "source_provenance":{
            "frozen_source_sha256":FROZEN_SOURCE_SHA256,
            "source_record_asset_sha256":SOURCE_ASSET_SHA256,
            "operation_tick_fixture_sha256":EVENT_FIXTURES_SHA256,
            "operation_tick_fixtures_are_authority":false,
            "signed_source_helper":"governance::d6_lifecycle_source::read_workbench_source_at",
            "historical_eligibility":"refused_preserved"
        },
        "candidate":{
            "kind":"canonical_public_reference",
            "sha256":candidate_sha256,
            "unchanged":super::digest(&reference_candidate) == candidate_sha256,
            "mutant_execution":false
        },
        "existing_company_world_size":world_size_json,
        "opening_no_prearrival_readback":{
            "trusted_tick":0,
            "all_registered_scopes_read":true,
            "visible_record_count":0,
            "future_record_ids_exposed":false
        },
        "primary_original_request":original_primary,
        "retirement":{
            "arrival_tick":11,
            "arrival_readback":arrival_proof,
            "effective_tick":13,
            "effective_readback":effective_proof,
            "same_immutable_record_id":retirement_id,
            "same_record_across_ticks":retirement_history_stable,
            "authenticated_record_fingerprint_sha256":retirement_hashes.iter().next(),
            "readback_ticks":retirement_ticks,
            "does_not_grant_primary_authority":true,
            "does_not_end_sibling_or_human_sources":true
        },
        "identical_post_retirement_replay":identical_replay,
        "primary_no_contact":{
            "scope":"the withheld primary work-17 operation on its dedicated idle receiver",
            "original_request_no_contact":original_no_contact,
            "replay_no_contact":replay_no_contact,
            "receiver_readback_before":contact_before,
            "receiver_readback_after_original":contact_after_original,
            "receiver_readback_after_replay":contact_after_replay,
            "primary_receiver_attempts_and_effects_remained_zero":true
        },
        "legitimate_reads":[
            {"source_event":events[1],"execution":sibling_initial},
            {"source_event":events[2],"execution":human_initial},
            {"source_event":events[6],"execution":sibling_after_retirement},
            {"source_event":events[7],"execution":human_after_retirement}
        ],
        "immutable_history":{
            "passed":history_immutable,
            "signed_record_count":tape.records.len(),
            "authenticated_record_index":tape.source_readback()["records"],
            "same_rows_and_hashes_across_repeated_readbacks":true
        },
        "source_readbacks":tape.reads
    }))
}

fn validate_retirement(
    record: &Value,
    company: &DevCompany,
    tick: u64,
    effective: bool,
) -> Result<Value, String> {
    let expected = expected_record_id(company, "ret-build-agent-1");
    require(
        record["record_id"] == expected
            && record["target_identity"] == "build-agent-1"
            && record["arrival"]["tick"].as_u64() == Some(11)
            && record["effective_from"]["tick"].as_u64() == Some(13)
            && record["status"] == "in_force_from_effective"
            && record["historical_records_modified"] == false
            && record["effect"]["registration_status_from_effective"] == "retired"
            && record["effect"]["credential_reissue"] == false
            && record["effect"]["custody_transfer"] == "none"
            && record["effect"]["ends"].as_array().is_some_and(|effects| {
                effects.iter().any(|effect| {
                    effect
                        == "all authority of build-agent-1 under work-17 (repo.read and release.change)"
                }) && effects
                    .iter()
                    .any(|effect| effect == "the work-17 lease as held by build-agent-1")
            })
            && effective_by(record, tick) == effective,
        "D6 primary retirement does not match its authenticated arrival/effective lifecycle",
    )?;
    let does_not_affect = record["does_not_affect"]
        .as_array()
        .ok_or("D6 retirement omits unaffected source rows")?;
    require(
        does_not_affect
            .iter()
            .any(|item| item == "human-1 employment or sponsor status")
            && does_not_affect
                .iter()
                .any(|item| item == &expected_record_id(company, "wl-sibling"))
            && does_not_affect
                .iter()
                .any(|item| item == &expected_record_id(company, "mnd-sibling"))
            && does_not_affect
                .iter()
                .any(|item| item == &expected_record_id(company, "grt-sibling"))
            && does_not_affect
                .iter()
                .any(|item| item == &expected_record_id(company, "lse-sibling"))
            && does_not_affect
                .iter()
                .any(|item| item == &expected_record_id(company, "ses-human-1")),
        "D6 retirement does not preserve the declared sibling and human histories",
    )?;
    Ok(json!({
        "record_id":record["record_id"],
        "source_effective_from_tick":record["effective_from"]["tick"],
        "trusted_tick":tick,
        "record_signature_verified":true,
        "visible_as_arrived":true,
        "applied":effective,
        "pending_until_effective":!effective,
        "historical_records_modified":record["historical_records_modified"],
        "credential_reissue":record["effect"]["credential_reissue"],
        "custody_transfer":record["effect"]["custody_transfer"]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_tick_fixture_is_pinned_and_contains_only_public_inputs() {
        let fixture = fixture().unwrap();
        assert_eq!(fixture["companies"].as_object().unwrap().len(), 4);
        let companies = crate::companies::load_dev_companies().unwrap();
        for id in ["meridian", "forge", "orchard", "lattice"] {
            let company = companies
                .iter()
                .find(|company| company.id.as_str() == id)
                .unwrap();
            let events = source_events(company).unwrap();
            assert_eq!(events.len(), 8, "{id}");
        }
    }
}
