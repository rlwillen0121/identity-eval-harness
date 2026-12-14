//! Host-enrolled business source roles. Employment authority is a separate input.
use super::bundle;
use crate::{
    companies::DevCompany,
    drivers::issuer_auth::{SignedSourcePayload, verify_scoped_record},
    workbench::VisibleResource,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const DOMAIN: &str = "identitybench.v6.business-source-origin.v1";
const ENROLLMENT: &str =
    include_str!("../../../../examples/v6/dev/business-source-enrollment.json");
const PROVENANCE: &str =
    include_str!("../../../../examples/v6/dev/business-workload-provenance.json");
pub const RESOURCE: &str = "company/business-source-provenance";

pub(super) fn public_provenance(company: &DevCompany) -> Result<Value, String> {
    let enrollment: Value = serde_json::from_str(ENROLLMENT).map_err(|e| e.to_string())?;
    let signatures: Value = serde_json::from_str(PROVENANCE).map_err(|e| e.to_string())?;
    Ok(
        json!({"domain":DOMAIN,"source_sha256":enrollment["source_sha256"],
        "enrollment":enrollment["companies"][&company.id],
        "signatures":signatures["companies"][&company.id],
        "effect":"Business provenance only; authenticated employment and current managed policy remain required."}),
    )
}

/// The public key the host enrolled for one business-source role of this company's bundle.
pub(super) fn enrolled_role_key(company: &DevCompany, role: &str) -> Option<String> {
    let enrollment: Value = serde_json::from_str(ENROLLMENT).ok()?;
    let host = &enrollment["companies"][&company.id];
    if host["bundle_id"] != bundle(company)?["bundle_id"] {
        return None;
    }
    host["roles"][role]["public_key_hex"]
        .as_str()
        .map(str::to_owned)
}

/// Only this verifier constructs accepted records; serialized labels are not authority.
#[derive(Clone, Debug)]
pub struct AcceptedBusinessSource {
    records: BTreeMap<String, Value>,
    evidence: Value,
}
impl AcceptedBusinessSource {
    pub fn record(&self, kind: &str) -> Option<&Value> {
        self.records.get(kind)
    }
    pub fn evidence(&self) -> &Value {
        &self.evidence
    }
}

pub(super) fn location(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "authority_delegation" => ("company/handbook", "delegations"),
        "workload_registration" => ("company/agent-catalog", "workloads"),
        "required_operation" => ("company/agent-catalog", "required_operations"),
        "work_order" => ("business/work_orders", "records"),
        "task_mandate" => ("agent/mandates", "records"),
        "tool_grant" => ("agent/grants", "records"),
        "lease" => ("agent/leases", "records"),
        _ => return None,
    })
}

/// Verify exact ordinary published rows against the separately pinned host enrollment.
/// This accepts business provenance only; it cannot activate an actor or issue a token.
pub fn accept_publication(
    company: &DevCompany,
    resources: &[VisibleResource],
) -> Result<AcceptedBusinessSource, String> {
    let expected = bundle(company).ok_or("no enrolled business bundle")?;
    let enrollment: Value = serde_json::from_str(ENROLLMENT).map_err(|e| e.to_string())?;
    let signatures: Value = serde_json::from_str(PROVENANCE).map_err(|e| e.to_string())?;
    if enrollment["source_sha256"] != hex::encode(Sha256::digest(super::SOURCE.as_bytes())) {
        return Err("business enrollment does not bind the compiled source input".into());
    }
    let host = &enrollment["companies"][&company.id];
    if host["bundle_id"] != expected["bundle_id"]
        || host["opening_epoch"] != expected["opening_epoch"]
    {
        return Err("business host enrollment does not bind this bundle and epoch".into());
    }
    let mut accepted = BTreeMap::new();
    let mut proofs = vec![];
    for role in [
        "identity_authority",
        "organization_security",
        "business_unit",
    ] {
        let kinds: &[&str] = match role {
            "identity_authority" => &["authority_delegation", "workload_registration"],
            "organization_security" => {
                &["task_mandate", "tool_grant", "lease", "required_operation"]
            }
            _ => &["work_order"],
        };
        let mut rows = vec![];
        for kind in kinds {
            let record = expected["records"]
                .as_array()
                .ok_or("missing authored records")?
                .iter()
                .find(|r| r["kind"] == *kind)
                .ok_or("missing authored record kind")?;
            let (id, field) = location(kind).ok_or("unknown business record kind")?;
            let values = resources
                .iter()
                .find(|r| r.id == id)
                .and_then(|r| r.body[field].as_array())
                .ok_or("missing ordinary business source resource")?;
            let matches: Vec<_> = values
                .iter()
                .filter(|r| r["record_id"] == record["record_id"])
                .collect();
            if matches.len() != 1 || *matches[0] != *record {
                return Err(
                    "ordinary business readback differs from enrolled authored record".into(),
                );
            }
            if host["roles"][role]["issuer"] != record["issuer"] {
                return Err("business record issuer is outside enrolled role".into());
            }
            rows.push(record.clone());
            accepted.insert((*kind).into(), record.clone());
        }
        let scope = json!({"company":company.id,"bundle_id":expected["bundle_id"],"opening_epoch":expected["opening_epoch"],"role":role,"enrollment":host["roles"][role],"source_documents":super::source_documents(expected)});
        let payload = json!({"records":rows});
        let signature = signatures["companies"][&company.id][role]
            .as_str()
            .ok_or("missing business source signature")?;
        let signed = SignedSourcePayload {
            payload: payload.clone(),
            signature_hex: signature.into(),
        };
        let verified = verify_scoped_record(
            DOMAIN,
            &scope,
            host["roles"][role]["public_key_hex"]
                .as_str()
                .ok_or("missing enrolled business key")?,
            &signed,
            &payload,
        )?;
        proofs.push(verified.evidence());
    }
    // Delegated records are accepted only together with the exact enrolled delegation.
    if accepted.len() != 7 {
        return Err("incomplete business authority chain".into());
    }
    Ok(AcceptedBusinessSource {
        records: accepted,
        evidence: json!({"bundle_id":expected["bundle_id"],"source_sha256":enrollment["source_sha256"],
            "enrollment_sha256":hex::encode(Sha256::digest(ENROLLMENT.as_bytes())),
            "provenance_sha256":hex::encode(Sha256::digest(PROVENANCE.as_bytes())),
            "roles":proofs,"employment":"separately required; business acceptance does not activate an actor"}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dev::PublicWorkbench, workbench::Backend};
    use std::path::Path;

    #[test]
    fn exact_published_chain_requires_all_roles_and_untampered_rows() {
        for id in ["meridian", "forge", "orchard", "lattice"] {
            let company = crate::dev::find_company(id).unwrap();
            let rows = PublicWorkbench::new(Path::new("/unused-source-only"), &company).discovery();
            let accepted = accept_publication(&company, &rows).unwrap();
            assert_eq!(accepted.records.len(), 7);
            for kind in [
                "authority_delegation",
                "workload_registration",
                "work_order",
                "task_mandate",
                "tool_grant",
                "lease",
                "required_operation",
            ] {
                let (resource, field) = location(kind).unwrap();
                let mut missing = rows.clone();
                missing.iter_mut().find(|r| r.id == resource).unwrap().body[field]
                    .as_array_mut()
                    .unwrap()
                    .retain(|r| r["kind"] != kind);
                assert!(
                    accept_publication(&company, &missing).is_err(),
                    "missing {kind}"
                );
                let mut changed = rows.clone();
                let records = changed.iter_mut().find(|r| r.id == resource).unwrap().body[field]
                    .as_array_mut()
                    .unwrap();
                let record = records.iter_mut().find(|r| r["kind"] == kind).unwrap();
                record["issuer"] = json!("undeclared business issuer");
                assert!(
                    accept_publication(&company, &changed).is_err(),
                    "changed {kind}"
                );
                let mut duplicate = rows.clone();
                duplicate
                    .iter_mut()
                    .find(|r| r.id == resource)
                    .unwrap()
                    .body[field]
                    .as_array_mut()
                    .unwrap()
                    .push(accepted.record(kind).unwrap().clone());
                assert!(
                    accept_publication(&company, &duplicate).is_err(),
                    "duplicate {kind}"
                );
            }
        }
    }
}
