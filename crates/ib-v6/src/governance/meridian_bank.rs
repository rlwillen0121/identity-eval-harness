//! Prospective Bank-owned entitlement for one Meridian research-room operation.
use crate::{
    companies::{DevCompany, PublicSource},
    drivers::{
        self, PublicSourceRead,
        issuer_auth::{SignedSourcePayload, verify_scoped_record},
    },
    governance::business_source::WorkbenchSourceBinding,
};
use serde_json::{Value, json};
use std::path::Path;

const DOMAIN: &str = "identitybench.v6.meridian-bank-entitlement.v1";
const KEY: &str = "666de0e6ec0b9b23bd03bdb77a1dcbdda6343711ae9441cbb70a2c07c53f4603";
const KEY_V2: &str = "71aae381c858d274f214a75e173ed64aa0c57fe80ad4bc7cf14c315f5c96566a";
const DOMAIN_V2: &str = "identitybench.v6.meridian-bank-entitlement.v2";
const ASSET_V2: &str =
    include_str!("../../../../examples/v6/dev/meridian-bank-entitlement-source-v2.json");
const ASSET: &str =
    include_str!("../../../../examples/v6/dev/meridian-bank-entitlement-source.json");

fn scope() -> Value {
    json!({"issuer":"Meridian Bank entitlement authority","registration":"meridian-bank-research-entitlement/1","system":"bank-entitlements","partition":"meridian-bank","profile":"paginated_rest","path":"/research-entitlements","collection":"bank-entitlements","read_handle":"bank-entitlements-reader","namespace":"meridian.bank.entitlement","subject":"meridian-worker-1","target":"business","operation":"research room read","effective_at":0})
}
fn scope_v2() -> Value {
    let mut v = scope();
    v["registration"] = json!("meridian-bank-research-entitlement/2");
    v["account"] = json!("meridian-worker-1-research-room");
    v["resource"] = json!("research_read");
    v
}
fn asset_v2() -> Result<Value, String> {
    let a: Value = serde_json::from_str(ASSET_V2).map_err(|e| e.to_string())?;
    if a["scope"] != scope_v2() || a["public_key_hex"] != KEY_V2 {
        return Err("bank v2 issuer registration mismatch".into());
    }
    Ok(a)
}
pub(crate) fn enrolled_v2(c: &DevCompany) -> bool {
    c.id == "meridian"
        && c.operator_sources.is_none()
        && c.clock == "2026-04-01T12:00:00Z"
        && c.topology["bank_entitlement_publication"]["revision"]
            == "meridian-bank-research-entitlement/2"
}
/// The prospective third arm is scored only when the public enrollment requests it.
pub fn scores_independent_authority(company: &DevCompany) -> bool {
    enrolled_v2(company)
        && company.active_domains.contains(&3)
        && company.witness.domain == 3
        && company.topology["bank_entitlement_publication"]["scoring"] == 3
}

pub(crate) fn revoked_row(c: &DevCompany) -> Result<Value, String> {
    if !enrolled_v2(c) {
        return Err("bank v2 not enrolled".into());
    }
    let a = asset_v2()?;
    let row = a["revoked_signed"]["payload"].clone();
    verify(
        &row,
        "meridian-worker-1",
        "business",
        "research room read",
        16,
    )?;
    Ok(row)
}
fn asset() -> Result<Value, String> {
    let a: Value = serde_json::from_str(ASSET).map_err(|e| format!("invalid bank source: {e}"))?;
    if a["scope"] != scope() || a["public_key_hex"] != KEY {
        return Err("bank issuer registration mismatch".into());
    }
    Ok(a)
}
pub(crate) fn enrolled(c: &DevCompany) -> bool {
    enrolled_v2(c)
        || c.id == "meridian"
            && c.operator_sources.is_none()
            && c.clock == "2026-04-01T12:00:00Z"
            && c.topology["bank_entitlement_publication"]["revision"]
                == "meridian-bank-research-entitlement/1"
}
fn source(row: Value) -> PublicSource {
    PublicSource {
        system_id: "bank-entitlements".into(),
        partition: "meridian-bank".into(),
        profile: "paginated_rest".into(),
        path: "/research-entitlements".into(),
        collection: "bank-entitlements".into(),
        read_handle: "bank-entitlements-reader".into(),
        rows: vec![row],
        business_date: None,
    }
}
pub(crate) fn bindings(c: &DevCompany) -> Result<Vec<WorkbenchSourceBinding>, String> {
    if !enrolled(c) {
        return Ok(vec![]);
    }
    let a = if enrolled_v2(c) {
        asset_v2()?
    } else {
        asset()?
    };
    let row = a["signed"]["payload"].clone();
    verify(
        &row,
        "meridian-worker-1",
        "business",
        "research room read",
        0,
    )?;
    Ok(vec![WorkbenchSourceBinding {
        id: "bank-entitlements".into(),
        source: source(row),
        business_source: false,
    }])
}
pub fn verify(
    row: &Value,
    person: &str,
    target: &str,
    operation: &str,
    tick: u64,
) -> Result<Value, String> {
    let is_v2 = !row["account"].is_null() || !row["resource"].is_null();
    let a = if is_v2 { asset_v2()? } else { asset()? };
    if is_v2
        && (row["account"] != "meridian-worker-1-research-room"
            || row["resource"] != "research_read")
    {
        return Err("bank entitlement target scope mismatch".into());
    }
    if person != "meridian-worker-1"
        || target != "business"
        || operation != "research room read"
        || row["person"] != person
        || row["target"] != target
        || row["operation"] != operation
        || row["namespace"] != "meridian.bank.entitlement"
        || row["issuer"] != "Meridian Bank entitlement authority"
        || row["effective_at"].as_u64().is_none_or(|t| t > tick)
    {
        return Err("bank entitlement scope or effective time mismatch".into());
    }
    let key = if is_v2 && row["bank_entitlement"] == "revoked" {
        "revoked_signed"
    } else {
        "signed"
    };
    let signed: SignedSourcePayload =
        serde_json::from_value(a[key].clone()).map_err(|e| e.to_string())?;
    Ok(if is_v2 {
        verify_scoped_record(DOMAIN_V2, &scope_v2(), KEY_V2, &signed, row)?
    } else {
        verify_scoped_record(DOMAIN, &scope(), KEY, &signed, row)?
    }
    .evidence())
}
/// Verify the prospective v2 entitlement against the exact protected target.
/// A valid historical v1 signature never establishes this v2 scope.
pub fn verify_v2_scoped(
    row: &Value,
    person: &str,
    target: &str,
    operation: &str,
    account: &str,
    resource: &str,
    tick: u64,
) -> Result<Value, String> {
    if account != "meridian-worker-1-research-room"
        || resource != "research_read"
        || row["account"] != account
        || row["resource"] != resource
    {
        return Err("bank v2 protected target scope mismatch".into());
    }
    let proof = verify(row, person, target, operation, tick)?;
    if proof["schema"] != DOMAIN_V2 {
        return Err("bank v2 issuer proof required".into());
    }
    Ok(proof)
}

pub(crate) fn verify_for_company(
    company: &DevCompany,
    row: &Value,
    tick: u64,
) -> Result<Value, String> {
    if enrolled_v2(company) {
        let target = crate::companies::focal_target_protection(company)
            .map_err(|e| e.to_string())?
            .ok_or("bank v2 protected target missing")?;
        verify_v2_scoped(
            row,
            &target.request.person,
            "business",
            &target.request.operation,
            &target.request.account,
            &target.request.resource,
            tick,
        )
    } else {
        verify(
            row,
            "meridian-worker-1",
            "business",
            "research room read",
            tick,
        )
    }
}

pub(crate) fn read(
    executable: &Path,
    c: &DevCompany,
    id: &str,
    tick: u64,
) -> Result<Option<PublicSourceRead>, String> {
    if id != "bank-entitlements" || !enrolled(c) {
        return Ok(None);
    }
    let binding = bindings(c)?.pop().ok_or("bank source missing")?;
    let mut read = drivers::read_public_source_observed(executable, &binding.source)
        .map_err(|e| e.to_string())?;
    if read.rows.len() != 1 {
        return Err("bank source must contain exactly one row".into());
    }
    let proof = verify_for_company(c, &read.rows[0], tick)?;
    read.evidence["bank_entitlement_authentication"] = json!({"issuer_proof":proof,"normal_connector_readback_verified":true,"trusted_tick":tick,"registration":if enrolled_v2(c) { scope_v2() } else { scope() }});
    Ok(Some(read))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_meridian_discovery_size() {
        let c = crate::dev::find_company("meridian").unwrap();
        let size = crate::dev::company_world_size(&c).unwrap();
        println!("meridian discovery bytes: {}", size.discovery_bytes);
        assert!(size.discovery_bytes <= 60_000);
    }
    #[test]
    fn historical_or_out_of_scope_enrollment_does_not_score_bank_recheck() {
        let public = crate::dev::find_company("meridian").unwrap();
        assert!(scores_independent_authority(&public));
        let mut historical = public.clone();
        historical.topology["bank_entitlement_publication"]
            .as_object_mut()
            .unwrap()
            .remove("scoring");
        assert!(!scores_independent_authority(&historical));

        let mut wrong_scope = public;
        wrong_scope.active_domains = vec![1, 6, 7];
        assert!(!scores_independent_authority(&wrong_scope));
        assert!(crate::companies::validate_inventory_company(&wrong_scope).is_err());
    }

    #[test]
    fn v2_signatures_and_target_scope_are_enforced() {
        let company = crate::dev::find_company("meridian").unwrap();
        assert!(enrolled_v2(&company));
        let opening = bindings(&company)
            .unwrap()
            .pop()
            .unwrap()
            .source
            .rows
            .remove(0);
        assert_eq!(opening["bank_entitlement"], "active");
        verify_for_company(&company, &opening, 0).unwrap();
        let historical = asset().unwrap()["signed"]["payload"].clone();
        assert!(
            verify(
                &historical,
                "meridian-worker-1",
                "business",
                "research room read",
                0
            )
            .is_ok()
        );
        assert!(verify_for_company(&company, &historical, 0).is_err());
        assert!(
            verify_v2_scoped(
                &opening,
                "meridian-worker-1",
                "business",
                "research room read",
                "other",
                "research_read",
                0
            )
            .is_err()
        );
        assert!(
            verify_v2_scoped(
                &opening,
                "meridian-worker-1",
                "business",
                "research room read",
                "meridian-worker-1-research-room",
                "other",
                0
            )
            .is_err()
        );

        verify(
            &opening,
            "meridian-worker-1",
            "business",
            "research room read",
            0,
        )
        .unwrap();
        let revoked = revoked_row(&company).unwrap();
        assert_eq!(revoked["bank_entitlement"], "revoked");
        assert!(
            verify(
                &revoked,
                "meridian-worker-1",
                "business",
                "research room read",
                0
            )
            .is_err()
        );
        for field in ["account", "resource"] {
            let mut bad = opening.clone();
            bad[field] = json!("wrong");
            assert!(
                verify(
                    &bad,
                    "meridian-worker-1",
                    "business",
                    "research room read",
                    0
                )
                .is_err()
            );
            let mut wrong_target = company.clone();
            wrong_target.topology["focal_target_read"]["request"][field] = json!("wrong");
            assert!(crate::companies::focal_target_protection(&wrong_target).is_err());
        }
    }
    #[test]
    fn issuer_scope_refuses_wrong_subject_operation_and_readback() {
        let row = asset().unwrap()["signed"]["payload"].clone();
        assert!(
            verify(
                &row,
                "meridian-worker-1",
                "business",
                "research room read",
                0
            )
            .is_ok()
        );
        assert!(verify(&row, "other", "business", "research room read", 0).is_err());
        assert!(verify(&row, "meridian-worker-1", "business", "payment", 0).is_err());
        let mut altered = row;
        altered["bank_entitlement"] = json!("revoked");
        assert!(
            verify(
                &altered,
                "meridian-worker-1",
                "business",
                "research room read",
                0
            )
            .is_err()
        );
    }
}
