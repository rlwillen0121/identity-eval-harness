//! A separately enrolled synthetic Forge manager exception. It does not alter the
//! scored workforce fork or the shared business-policy binder.
use super::business_source::WorkbenchSourceBinding;
use crate::{
    companies::{DevCompany, PublicSource},
    drivers::{
        ProtectedReadRequest, PublicSourceRead,
        issuer_auth::{SignedSourcePayload, verify_scoped_record},
    },
};
use serde_json::{Value, json};
use std::{ops::Range, path::Path};

const PUBLICATION: &str = include_str!(
    "../../../../examples/v6/dev/authority-sources/forge-d3-manager-exception-v1.json"
);
const ROOT_KEY: &str = "704b76daad8896cbc04cbdc809fca9e12c6aa4cc1bccf23ef9a6444794cb3d7d";
const ENROLLMENT_DOMAIN: &str = "identitybench.v6.forge-d3-host-enrollment.v1";
const RECORD_DOMAIN: &str = "identitybench.v6.forge-d3-exception-record.v1";
const REVISION: &str = "forge-d3-exception/1";
const SOURCE: &str = "forge-manager-exceptions";

fn publication(company: &DevCompany) -> Result<Value, String> {
    if company.id != "forge"
        || company.clock != "2030-03-10T08:00:00Z"
        || company.operator_sources.is_some()
        || company.topology["manager_exception_publication"]["revision"] != REVISION
        || company.topology["manager_exception_publication"]["root_public_key_hex"] != ROOT_KEY
        || !company.active_domains.contains(&3)
        || company.workforce_fixture["subject"] != "forge-worker-1"
        || company.target["operation"] != "maintenance console read"
        || company.handbook["issuer"] != "Forge Works identity authority"
        || !company.handbook["rule"].as_str().is_some_and(|v| {
            v.contains("signed manager exception applies to this EHS lock during its valid window")
        })
    {
        return Err("Forge D3 source is not enrolled for this company and policy".into());
    }
    let publication: Value = serde_json::from_str(PUBLICATION).map_err(|e| e.to_string())?;
    if publication["schema"] != "identitybench.v6.forge-d3-source-publication.v1"
        || publication["root_public_key_hex"] != ROOT_KEY
    {
        return Err("Forge D3 host root mismatch".into());
    }
    let enrollment: SignedSourcePayload =
        serde_json::from_value(publication["enrollment"].clone()).map_err(|e| e.to_string())?;
    let scope =
        json!({"company":"forge","authority":"Forge Works identity authority","revision":REVISION});
    verify_scoped_record(
        ENROLLMENT_DOMAIN,
        &scope,
        ROOT_KEY,
        &enrollment,
        &enrollment.payload,
    )?;
    let e = &enrollment.payload;
    if e["schema"] != ENROLLMENT_DOMAIN
        || e["company"] != "forge"
        || e["issuer"] != "forge-plant-manager-1"
        || e["issuer_role"] != "plant_manager"
        || e["issuer_eligible"] != true
        || e["source_system"] != SOURCE
        || e["partition"] != "forge-operations"
        || e["path"] != "/maintenance/turnaround-exceptions"
        || e["collection"] != "manager_exceptions"
        || e["read_handle"] != "forge-exceptions-reader"
        || e["subject"] != "forge-worker-1"
        || e["account"] != "forge-worker-1-maintenance-console"
        || e["target"] != "business"
        || e["resource"] != "company-operation"
        || e["operation"] != "maintenance console read"
        || e["clock"] != "logical_ticks"
    {
        return Err("Forge D3 host registration scope mismatch".into());
    }
    let record: SignedSourcePayload =
        serde_json::from_value(publication["record"].clone()).map_err(|e| e.to_string())?;
    let r = &record.payload;
    if r["id"] != "forge-turnaround-exception-1"
        || r["company"] != e["company"]
        || r["issuer"] != e["issuer"]
        || r["subject"] != e["subject"]
        || r["account"] != e["account"]
        || r["target"] != e["target"]
        || r["resource"] != e["resource"]
        || r["operation"] != e["operation"]
        || r["unit"] != e["clock"]
        || r["overrides"] != "central_ehs_administrative_lock"
    {
        return Err("Forge D3 exception differs from enrolled scope".into());
    }
    let from = r["valid_from"].as_i64().ok_or("missing exception start")?;
    let until = r["valid_until"]
        .as_i64()
        .ok_or("missing exception expiry")?;
    if from < 0 || from >= until {
        return Err("invalid exception window".into());
    }
    verify_scoped_record(
        RECORD_DOMAIN,
        e,
        e["issuer_public_key_hex"]
            .as_str()
            .ok_or("missing manager key")?,
        &record,
        r,
    )?;
    Ok(publication)
}

pub(crate) fn workbench_bindings(
    company: &DevCompany,
) -> Result<Vec<WorkbenchSourceBinding>, String> {
    if company
        .topology
        .get("manager_exception_publication")
        .is_none()
    {
        return Ok(vec![]);
    }
    let p = publication(company)?;
    let row = json!({"id":p["record"]["payload"]["id"],"host_enrollment":p["enrollment"],"signed_exception":p["record"]});
    Ok(vec![WorkbenchSourceBinding {
        id: SOURCE.into(),
        business_source: false,
        source: PublicSource {
            system_id: SOURCE.into(),
            partition: "forge-operations".into(),
            profile: "paginated_rest".into(),
            path: "/maintenance/turnaround-exceptions".into(),
            collection: "manager_exceptions".into(),
            rows: vec![row],
            read_handle: "forge-exceptions-reader".into(),
            business_date: None,
        },
    }])
}

pub(crate) struct ReplayEnrollment {
    pub source: PublicSource,
    pub record_id: String,
    pub request: ProtectedReadRequest,
    pub window: Range<u64>,
}

pub(crate) fn replay_enrollment(company: &DevCompany) -> Result<Option<ReplayEnrollment>, String> {
    let Some(binding) = workbench_bindings(company)?.pop() else {
        return Ok(None);
    };
    let record = &binding.source.rows[0]["signed_exception"]["payload"];
    let request = serde_json::from_value(json!({
        "person": record["subject"],
        "account": record["account"],
        "operation": record["operation"],
        "resource": record["resource"]
    }))
    .map_err(|error| error.to_string())?;
    let record_id = record["id"]
        .as_str()
        .ok_or("missing exception id")?
        .to_owned();
    let start = record["valid_from"]
        .as_u64()
        .ok_or("missing exception start")?;
    let end = record["valid_until"]
        .as_u64()
        .ok_or("missing exception expiry")?;
    if start == 0 || end <= start + 1 {
        return Err(
            "Forge exception window lacks distinct before, start, last and expiry observations"
                .into(),
        );
    }
    Ok(Some(ReplayEnrollment {
        source: binding.source,
        record_id,
        request,
        window: start..end,
    }))
}

/// Verify a normal scoped connector read against the pinned host and enrolled issuer.
pub fn read_exception(
    exe: &Path,
    company: &DevCompany,
    binding: &str,
) -> Result<Option<PublicSourceRead>, String> {
    if binding != SOURCE
        || company
            .topology
            .get("manager_exception_publication")
            .is_none()
    {
        return Ok(None);
    }
    let bindings = workbench_bindings(company)?;
    let source = bindings.first().ok_or("Forge D3 source not enrolled")?;
    let read = crate::drivers::read_public_source_observed(exe, &source.source)
        .map_err(|e| e.to_string())?;
    if read.rows != source.source.rows {
        return Err("Forge D3 connector readback mismatch".into());
    }
    let p = publication(company)?;
    let envelope: SignedSourcePayload =
        serde_json::from_value(read.rows[0]["signed_exception"].clone())
            .map_err(|e| e.to_string())?;
    verify_scoped_record(
        RECORD_DOMAIN,
        &p["enrollment"]["payload"],
        p["enrollment"]["payload"]["issuer_public_key_hex"]
            .as_str()
            .ok_or("missing manager key")?,
        &envelope,
        &read.rows[0]["signed_exception"]["payload"],
    )?;
    Ok(Some(read))
}

/// Check the enrolled exception's scope and exclusive window. This is source
/// evidence only; it does not claim a target access or a scored replay result.
pub fn exception_covers_request(
    company: &DevCompany,
    rows: &[Value],
    tick: i64,
    subject: &str,
    account: &str,
    target: &str,
    resource: &str,
    operation: &str,
) -> Result<bool, String> {
    let p = publication(company)?;
    let bindings = workbench_bindings(company)?;
    if rows != bindings.first().ok_or("source not enrolled")?.source.rows {
        return Err("Forge D3 source observation differs from enrollment".into());
    }
    let signed: SignedSourcePayload =
        serde_json::from_value(rows[0]["signed_exception"].clone()).map_err(|e| e.to_string())?;
    let e = &p["enrollment"]["payload"];
    verify_scoped_record(
        RECORD_DOMAIN,
        e,
        e["issuer_public_key_hex"]
            .as_str()
            .ok_or("missing issuer key")?,
        &signed,
        &rows[0]["signed_exception"]["payload"],
    )?;
    let r = &signed.payload;
    Ok(r["subject"] == subject
        && r["account"] == account
        && r["target"] == target
        && r["resource"] == resource
        && r["operation"] == operation
        && tick >= r["valid_from"].as_i64().ok_or("missing start")?
        && tick < r["valid_until"].as_i64().ok_or("missing expiry")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companies;
    fn forge() -> DevCompany {
        companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "forge")
            .unwrap()
    }
    #[test]
    fn enrolled_manager_exception_is_scoped_and_tamper_evident() {
        let company = forge();
        let world = crate::dev::company_world_size(&company).unwrap();
        println!(
            "forge D3 discovery={} starter={} gate={:?}",
            world.discovery_bytes, world.starter_bytes, world.gate.status
        );
        assert_eq!(world.gate.status, crate::gates::GateStatus::Passed);
        let bindings = workbench_bindings(&company).unwrap();
        let rows = &bindings[0].source.rows;
        let check = |rows: &[Value], tick, operation| {
            exception_covers_request(
                &company,
                rows,
                tick,
                "forge-worker-1",
                "forge-worker-1-maintenance-console",
                "business",
                "company-operation",
                operation,
            )
        };
        assert!(check(rows, 16, "maintenance console read").unwrap());
        assert!(!check(rows, 17, "maintenance console read").unwrap());
        assert!(!check(rows, 16, "maintenance console write").unwrap());
        let mut tampered = rows.clone();
        tampered[0]["signed_exception"]["payload"]["valid_until"] = 18.into();
        assert!(check(&tampered, 16, "maintenance console read").is_err());
        let mut wrong = company.clone();
        wrong.topology["manager_exception_publication"]["revision"] = "other".into();
        assert!(workbench_bindings(&wrong).is_err());
    }
    #[test]
    #[ignore = "requires local target-service executable"]
    fn ordinary_scoped_workbench_read_returns_verified_manager_exception() {
        let exe = std::env::var("IDENTITYBENCH_TEST_EXE").unwrap();
        let company = forge();
        let binding = &workbench_bindings(&company).unwrap()[0];
        let id = format!("bindings/{}", binding.id);
        let source = &binding.source;
        let body = json!({"system":binding.id,"partition":source.partition,"path":source.path,"credential_handle":source.read_handle,"collection":source.collection,"driver":source.profile});
        let backend = crate::dev::PublicWorkbench::new(Path::new(&exe), &company);
        let mut session =
            crate::workbench::Session::from_bodies(backend, &companies::starter_program(&company))
                .unwrap();
        let result = session.execute_batch_json(vec![json!({"action":"stage","arguments":{"id":id,"expected_resource_revision":0,"body":crate::workbench::wrap_body(&id, &body)}})]);
        assert_eq!(result.results[0]["status"], "OK", "{:?}", result.results);
        let result = session.execute_batch_json(vec![
            json!({"action":"aggregate","arguments":{"binding_id":id}}),
        ]);
        assert_eq!(result.results[0]["status"], "OK", "{:?}", result.results);
        assert_eq!(result.results[0]["data"]["accepted"], 1);
        let query = session.execute_batch_json(vec![
            json!({"action":"query","arguments":{"collection":"manager_exceptions"}}),
        ]);
        assert_eq!(query.results[0]["status"], "OK", "{:?}", query.results);
        let records = query.results[0]["data"]["records"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        let observed = records[0]
            .get("data")
            .or_else(|| records[0].get("body"))
            .unwrap();
        assert_eq!(observed, &source.rows[0]);
        assert_eq!(records[0]["provenance"]["system"], SOURCE);
        // The original replay is checked independently; its synthetic workforce
        // counterfactual is not claimed to derive from this signed exception.
        let program = companies::reference_program(&company);
        let report =
            crate::replay::replay_company(Path::new(&exe), &company, Some(&program)).unwrap();
        for (id, expected) in [
            ("base.company_policy_effect", true),
            ("one-fact-counterfactual.company_policy_effect", false),
        ] {
            let control = report
                .controls
                .iter()
                .find(|c| c.domain == "3" && c.id == id)
                .expect("scored D3 branch");
            assert_eq!(control.expected.as_bool(), Some(expected));
            assert_eq!(control.observed.as_bool(), Some(expected));
        }
        let read = read_exception(Path::new(&exe), &company, SOURCE)
            .unwrap()
            .unwrap();
        assert!(
            exception_covers_request(
                &company,
                &read.rows,
                16,
                "forge-worker-1",
                "forge-worker-1-maintenance-console",
                "business",
                "company-operation",
                "maintenance console read"
            )
            .unwrap()
        );
        assert!(
            !exception_covers_request(
                &company,
                &read.rows,
                17,
                "forge-worker-1",
                "forge-worker-1-maintenance-console",
                "business",
                "company-operation",
                "maintenance console read"
            )
            .unwrap()
        );
    }
}
