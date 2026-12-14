//! Prospective opening customer approval record, not authority for any mandate or task.
use super::{CompanyError, DevCompany, PublicSource};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicCustomerApprovalSource {
    pub system: String,
    pub issuer: String,
    pub record_id: String,
    pub tenant: String,
    pub subject: String,
    pub task: String,
    pub operation: String,
    pub target: String,
    pub resource: String,
    pub opening_approval: String,
}

/// Validate only the declared customer-approval source and scope. This record
/// does not authenticate the independent mandate, task or operator prerequisites.
pub fn validate(company: &DevCompany) -> Result<(), CompanyError> {
    let Some(raw) = company.topology.get("customer_approval_source") else {
        return Ok(());
    };
    let d: PublicCustomerApprovalSource = serde_json::from_value(raw.clone())
        .map_err(|_| CompanyError("invalid customer approval source declaration".into()))?;
    let authorities: Vec<_> = company.topology["authorities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["id"] == d.system)
        .collect();
    let nonempty = [
        &d.system,
        &d.issuer,
        &d.record_id,
        &d.tenant,
        &d.subject,
        &d.task,
        &d.operation,
        &d.target,
        &d.resource,
    ]
    .iter()
    .all(|v| !v.trim().is_empty());
    let valid = nonempty
        && company.operator_sources.is_none()
        && company.active_domains.contains(&1)
        && !["workforce", "sponsors", "crosswalk"].contains(&d.system.as_str())
        && company.topology["focal_input_source"]["system"] != d.system
        && authorities.len() == 1
        && authorities[0]["authority"] == d.issuer
        && authorities[0]["kind"] == "paginated_rest"
        && authorities[0]["path"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
        && authorities[0]["read_handle"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
        && d.subject == company.workforce_fixture["subject"]
        && d.operation == company.target["operation"]
        && company.topology["targets"]
            .as_array()
            .is_some_and(|ts| ts.iter().any(|t| t["id"] == d.target))
        && matches!(d.opening_approval.as_str(), "absent" | "present");
    if !valid {
        return Err(CompanyError(
            "invalid host-enrolled customer approval scope".into(),
        ));
    }
    Ok(())
}

pub fn system(company: &DevCompany) -> Option<&str> {
    company.topology["customer_approval_source"]["system"]
        .as_str()
        .filter(|s| !s.is_empty())
}

pub(super) fn source(company: &DevCompany) -> Option<PublicSource> {
    let d: PublicCustomerApprovalSource =
        serde_json::from_value(company.topology.get("customer_approval_source")?.clone()).ok()?;
    let a = company.topology["authorities"]
        .as_array()?
        .iter()
        .find(|a| a["id"] == d.system)?;
    let row: Value = json!({"id":d.record_id,"issuer":d.issuer,"tenant":d.tenant,"person":d.subject,
        "task":d.task,"operation":d.operation,"target":d.target,"resource":d.resource,
        "source":d.system,"namespace":"customer-approval","key":[d.record_id],"affiliation":"customer-approval",
        "effective_at":0,"sequence":1,"ends_at":null,"attributes":{"status":"active"},
        "decision_facts":{"customer_approval":d.opening_approval}});
    Some(PublicSource {
        system_id: d.system.clone(),
        partition: format!("{}-{}", company.id, d.system),
        profile: a["kind"].as_str()?.into(),
        path: a["path"].as_str()?.into(),
        collection: d.system,
        read_handle: a["read_handle"].as_str()?.into(),
        business_date: None,
        rows: vec![row],
    })
}
