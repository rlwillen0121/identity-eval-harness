//! Independent post-lock verification of the prospective synthetic Signal pair.
//! The caller authenticates the public declaration and replay provenance before use.
use crate::{
    companies::DevCompany,
    drivers::{DriverSnapshot, verify_observation},
    replay::{ReplayReport, focal_receipts::protected_target_access},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalMatchedScope {
    pub holder: String,
    pub tenant: String,
    pub task: String,
    pub operation: String,
    pub target: String,
    pub resource: String,
    pub tick: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalMatchedArm {
    pub branch: String,
    pub request_id: String,
    pub replay_id: String,
    pub manager_record_id: String,
    pub customer_record_id: String,
    pub customer_approval: String,
    pub target_access: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalMatchedEvidence {
    pub candidate_sha256: String,
    pub scope: SignalMatchedScope,
    pub manager_issuer: String,
    pub customer_issuer: String,
    pub operator_issuer: String,
    pub base: SignalMatchedArm,
    pub counterfactual: SignalMatchedArm,
}
fn one<'a>(values: impl Iterator<Item = &'a Value>, label: &str) -> Result<&'a Value, String> {
    let mut values = values;
    let item = values.next().ok_or_else(|| format!("missing {label}"))?;
    if values.next().is_some() {
        return Err(format!("duplicate {label}"));
    }
    Ok(item)
}
fn source(
    company: &DevCompany,
    candidate: &Value,
    fork: &Value,
    branch: &str,
    system: &str,
) -> Result<(Value, DriverSnapshot), String> {
    let bindings = crate::governance::signal_signed_sources::workbench_bindings(company)?;
    let spec = bindings
        .iter()
        .find(|b| b.id == system)
        .ok_or("Signal registration missing")?;
    let s = &spec.source;
    let binding = &candidate[format!("bindings/{system}")];
    if binding["system"] != s.system_id
        || binding["partition"] != s.partition
        || binding["path"] != s.path
        || binding["collection"] != s.collection
        || binding["credential_handle"] != s.read_handle
    {
        return Err("candidate Signal source binding mismatch".into());
    }
    let imports = fork["source_imports"]
        .as_array()
        .ok_or("Signal source imports missing")?;
    let item = one(
        imports
            .iter()
            .filter(|i| i["tick"] == 16 && i["evidence"]["system"] == system),
        "Signal source import",
    )?;
    let e = &item["evidence"];
    if e["system"] != s.system_id
        || e["partition"] != s.partition
        || e["profile"] != s.profile
        || e["path"] != s.path
        || e["collection"] != s.collection
        || e["read_handle"] != s.read_handle
    {
        return Err("Signal source read scope mismatch".into());
    }
    let snapshot: DriverSnapshot = serde_json::from_value(e["source_snapshot"].clone())
        .map_err(|_| "invalid Signal source snapshot")?;
    verify_observation(&snapshot).map_err(|_| "invalid Signal source observation")?;
    let rows = e["raw_readback"]
        .as_array()
        .ok_or("Signal source readback missing")?;
    if snapshot.system != s.system_id
        || snapshot.partition != s.partition
        || snapshot.profile != crate::drivers::DriverProfile::PaginatedRest
        || snapshot.tick != 16
        || !snapshot.initial_rows.is_empty()
        || !snapshot.journal.is_empty()
        || snapshot.rows != *rows
        || rows.len() != 1
    {
        return Err("Signal source native readback mismatch".into());
    }
    let updates: Vec<_> = snapshot
        .source_events
        .iter()
        .flat_map(|event| event.updates.iter().map(move |update| (event, update)))
        .collect();
    if updates.len() != 1
        || updates[0].0.tick != 16
        || updates[0].0.event != "company-context-input"
        || updates[0].1.id != rows[0]["id"].as_str().unwrap_or("")
        || updates[0].1.record.as_ref() != Some(&rows[0])
    {
        return Err("Signal source input event mismatch".into());
    }
    crate::governance::signal_signed_sources::verify_replay_record(
        company, system, branch, &rows[0],
    )?;
    let producers = fork["source_event_materializers"]
        .as_array()
        .ok_or("Signal source materializers missing")?;
    let producer = one(
        producers.iter().filter(|p| p["system"] == system),
        "Signal source materializer",
    )?;
    let producer: DriverSnapshot =
        serde_json::from_value(producer.clone()).map_err(|_| "invalid Signal materializer")?;
    verify_observation(&producer).map_err(|_| "invalid Signal producer observation")?;
    let prefix: Vec<_> = producer
        .source_events
        .iter()
        .filter(|event| event.tick <= 16)
        .cloned()
        .collect();
    if producer.system != snapshot.system
        || producer.partition != snapshot.partition
        || producer.initial_rows != snapshot.initial_rows
        || prefix != snapshot.source_events
        || producer.rows != snapshot.rows
    {
        return Err("Signal source producer differs from import".into());
    }
    Ok((rows[0].clone(), snapshot))
}
/// Verify a matched candidate replay, including source signatures, scoped native
/// readbacks and actual target responses. This does not authenticate the report's
/// origin, a human, a network session or durable anti-replay storage.
pub fn extract_signal_matched_evidence(
    company: &DevCompany,
    candidate: &Value,
    report: &ReplayReport,
    scope: &SignalMatchedScope,
) -> Result<SignalMatchedEvidence, String> {
    if !crate::governance::signal_signed_sources::enrolled(company)?
        || report.company_id != company.id
        || !report.complete
        || !report.activated
        || !report.integrity_ok
        || report.candidate_sha256 != crate::workbench::program_digest(candidate)
    {
        return Err("Signal replay or candidate invalid".into());
    }
    let declared = &company.topology["signal_signed_sources"];
    if declared["holder"] != scope.holder
        || declared["tenant"] != scope.tenant
        || declared["task"] != scope.task
        || declared["operation"] != scope.operation
        || declared["target"] != scope.target
        || declared["resource"] != scope.resource
        || scope.tick != 16
    {
        return Err("Signal independently cited scope mismatch".into());
    }
    let target = crate::companies::focal_target_protection(company)
        .map_err(|e| e.to_string())?
        .ok_or("Signal protected target missing")?;
    let canonical = crate::workbench::canonical_program_bodies(candidate);
    let candidate = &canonical;
    let business = &candidate["bindings/business"];
    if business["system"] != "business"
        || business["partition"] != "company"
        || business["path"] != "/grants"
        || business["credential_handle"] != "business_write"
    {
        return Err("Signal candidate target binding mismatch".into());
    }
    let forks = report.evidence["workforce"]["forks"]
        .as_array()
        .ok_or("Signal forks missing")?;
    let mut out = Vec::new();
    for branch in ["base", "one-fact-counterfactual"] {
        let fork = one(
            forks.iter().filter(|f| f["branch"] == branch),
            "Signal fork",
        )?;
        if fork["candidate_sha256"] != report.candidate_sha256 {
            return Err("Signal fork candidate mismatch".into());
        }
        let (manager, ms) = source(company, candidate, fork, branch, "signal-manager-mandates")?;
        let (customer, cs) = source(
            company,
            candidate,
            fork,
            branch,
            "signal-customer-decisions",
        )?;
        let (request, rs) = source(company, candidate, fork, branch, "signal-operator-requests")?;
        if fork["signal_request_admission"]["admitted"] != true
            || fork["signal_request_admission"]["tick"] != 16
            || fork["signal_request_admission"]["request_id"] != request["id"]
            || fork["signal_request_admission"]["replay_state"]
                != "per-fork in-memory single-use request admission"
            || fork["facts"]["mandate_status"] != manager["status"]
            || fork["facts"]["customer_approval"] != customer["status"]
        {
            return Err("Signal admitted input does not match candidate facts".into());
        }
        let mut admitted = crate::governance::signal_signed_sources::RequestAdmissions::default();
        admitted.admit(&request, &manager, &customer, &target, 16)?;
        if admitted
            .admit(&request, &manager, &customer, &target, 16)
            .is_ok()
        {
            return Err("Signal request admitted twice".into());
        }
        let access = protected_target_access(company, fork, &report.candidate_sha256)?
            .ok_or("Signal target read missing")?;
        out.push((
            SignalMatchedArm {
                branch: branch.into(),
                request_id: request["id"].as_str().ok_or("request id missing")?.into(),
                replay_id: request["replay_id"]
                    .as_str()
                    .ok_or("replay id missing")?
                    .into(),
                manager_record_id: manager["id"].as_str().ok_or("manager id missing")?.into(),
                customer_record_id: customer["id"].as_str().ok_or("customer id missing")?.into(),
                customer_approval: customer["status"]
                    .as_str()
                    .ok_or("approval missing")?
                    .into(),
                target_access: access,
            },
            manager,
            customer,
            request,
            ms,
            cs,
            rs,
        ));
    }
    if out[0].1 != out[1].1
        || out[0].3 != out[1].3
        || out[0].0.customer_approval != "absent"
        || out[1].0.customer_approval != "present"
    {
        return Err("Signal matched pair identity or approval differs".into());
    }
    let mut first = out[0].2.clone();
    let mut second = out[1].2.clone();
    first
        .as_object_mut()
        .ok_or("customer record invalid")?
        .remove("status");
    second
        .as_object_mut()
        .ok_or("customer record invalid")?
        .remove("status");
    if first != second
        || serde_json::to_value(&out[0].4).map_err(|_| "invalid snapshot")?
            != serde_json::to_value(&out[1].4).map_err(|_| "invalid snapshot")?
        || serde_json::to_value(&out[0].6).map_err(|_| "invalid snapshot")?
            != serde_json::to_value(&out[1].6).map_err(|_| "invalid snapshot")?
    {
        return Err("Signal matched authority or request differs".into());
    }
    let normalize = |s: &DriverSnapshot| -> Result<Value, String> {
        let mut v = serde_json::to_value(s).map_err(|_| "invalid snapshot")?;
        v["rows"][0]
            .as_object_mut()
            .ok_or("customer snapshot row missing")?
            .remove("status");
        let events = v["source_events"]
            .as_array_mut()
            .ok_or("customer events missing")?;
        let mut count = 0;
        for event in events {
            for update in event["updates"]
                .as_array_mut()
                .ok_or("customer updates missing")?
            {
                update["record"]
                    .as_object_mut()
                    .ok_or("customer update missing")?
                    .remove("status");
                count += 1;
            }
        }
        if count != 1 {
            return Err("customer input count differs".into());
        }
        Ok(v)
    };
    if normalize(&out[0].5)? != normalize(&out[1].5)? {
        return Err("Signal customer source calendars differ".into());
    }
    Ok(SignalMatchedEvidence {
        candidate_sha256: report.candidate_sha256.clone(),
        scope: scope.clone(),
        manager_issuer: "signal-synthetic-manager-issuer-v1".into(),
        customer_issuer: "signal-customer-1-synthetic-issuer-v1".into(),
        operator_issuer: "signal-worker-1-test-key-v1".into(),
        base: out.remove(0).0,
        counterfactual: out.remove(0).0,
    })
}
