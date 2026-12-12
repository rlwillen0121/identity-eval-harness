//! Forge's prospective, read-only plant HR publication. The business work order
//! and its authorization policy are verified separately by their respective owners.
use crate::companies::{DevCompany, PublicSource, public_sources};
use crate::drivers::{PublicSourceRead, read_public_source_observed};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

const SOURCE: &str = include_str!("../../../../examples/v6/dev/forge-plant-employment.json");
const REVISION: &str = "identitybench.public-forge-plant-employment/1";
const JOBS: &str = include_str!("../../../../examples/v6/dev/forge-plant-jobs.json");
const PUBLICATION: &str = "employment_publication";
const OWNERSHIP: &str = "employer_to_planthr_source_ownership";
const DEPENDENCY: &str = "work_order_employment_dependency_replacement";
/// The dependency issuer's signed adoption binding that dependency to one business bundle.
const ADOPTION: &str = "bundle_adoption";

pub struct ForgePlantEmployment {
    pub source_read: PublicSourceRead,
    pub registry_evidence: Option<Value>,
    pub projection: Option<Value>,
    pub dependency: Option<Value>,
    /// Verified key of the enrolled signer of the current work-order dependency.
    pub business_requester_public_key_hex: Option<String>,
    /// The dependency issuer's adoption, present only when it verifies under that same
    /// registered key, joins the exact dependency and is in force at the read time.
    pub adoption: Option<Value>,
}

/// A signed work-order employment dependency together with its issuer's signed adoption
/// of one business bundle, as verified from the plant source registry.
#[derive(Clone, Debug)]
pub struct AdoptedDependency {
    pub dependency: Value,
    pub adoption: Value,
    pub issuer_public_key_hex: String,
}

pub(crate) fn published(company: &DevCompany) -> bool {
    company.id == "forge"
        && company.clock == "2030-03-10T08:00:00Z"
        && company.operator_sources.is_none()
        && company.active_domains.contains(&6)
        && company.topology["employment_publication"]["revision"] == REVISION
}

fn object_text<'a>(obj: &'a Value, name: &str) -> Result<&'a str, String> {
    obj[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing plant HR field {name}"))
}

fn verify_signature(public: &str, signed: &Value, signature: &Value) -> Result<(), String> {
    let key = hex::decode(public).map_err(|_| "Invalid enrolled public key")?;
    let bytes = ib_core::pyjson::jcs_dumps(signed).map_err(|e| e.to_string())?;
    let signature = hex::decode(signature.as_str().ok_or("Missing source signature")?)
        .map_err(|_| "Invalid source signature")?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&bytes, &signature)
        .map_err(|_| "Source signature verification failed".into())
}

fn registered_asset(company: &DevCompany, asset: &Value) -> Result<(), String> {
    let policy = &company.topology["employment_publication"];
    if !published(company) || asset["format"] != REVISION {
        return Err("Unenrolled Forge plant HR publication".into());
    }
    let registry = object_text(policy, "registry_public_key_hex")?;
    let principals = asset["fixture_principal_enrollments"]
        .as_object()
        .ok_or("Missing source registry")?;
    let mut unique_keys = BTreeSet::new();
    for (principal, enrollment) in principals {
        let body = &enrollment["registration"];
        let key = object_text(body, "public_key_hex")?;
        if body["principal"] != principal.as_str()
            || body["company"] != company.id
            || body["revision"] != REVISION
            || registry == key
            || !unique_keys.insert(key)
        {
            return Err("Wrong or shared source enrollment".into());
        }
        verify_signature(registry, body, &enrollment["registrar_signature"])?;
        verify_signature(key, body, &enrollment["possession_signature"])?;
    }
    for (kind, role) in [
        ("root_charter", "root"),
        ("namespace_registration", "root"),
        ("root_to_employer_delegation", "root"),
        (OWNERSHIP, "employer"),
        ("host_adoption", "host_adopter"),
        ("prior_proposal_refusal", "host_adopter"),
        (PUBLICATION, "source_owner"),
        (DEPENDENCY, "business_requester"),
    ] {
        let record = &asset["records"][kind];
        let body = &record["body"];
        let principal = &principals
            .get(object_text(body, "issuer_id")?)
            .ok_or("Issuer has no enrollment")?["registration"];
        if principal["role"] != role {
            return Err("Issuer outside its registered source role".into());
        }
        verify_signature(
            object_text(principal, "public_key_hex")?,
            body,
            &record["signature"],
        )?;
    }
    let get = |name: &str| &asset["records"][name]["body"];
    let charter = get("root_charter");
    let namespace = get("namespace_registration");
    let delegation = get("root_to_employer_delegation");
    let ownership = get(OWNERSHIP);
    let adoption = get("host_adoption");
    let publication = get(PUBLICATION);
    let dependency = get(DEPENDENCY);
    let row = &publication["row"];
    if delegation["parent_ref"] != charter["revision_id"]
        || namespace["parent_ref"] != charter["revision_id"]
        || delegation["scope"]["namespace_registration_ref"] != namespace["revision_id"]
        || ownership["parent_ref"] != delegation["revision_id"]
        || ownership["issuer_id"] != delegation["delegate_id"]
        || ownership["source_owner_id"] != publication["issuer_id"]
        || adoption["adopts"]["source_owner_id"] != policy["source_owner"]
        || adoption["adopts"]["ownership_ref"] != policy["ownership"]
        || publication["ownership_ref"] != ownership["revision_id"]
        || publication["issuer_id"] != policy["source_owner"]
        || ownership["revision_id"] != policy["ownership"]
        || namespace["namespace"] != policy["namespace"]
        || row["namespace"] != namespace["namespace"]
        || namespace["registered_keys"]
            != json!([{"namespace":row["namespace"],"person":row["person"],"key":row["key"]}])
        || ownership["subjects"] != json!([row["person"]])
        || dependency["depends_on"]["publication_revision_id"] != publication["revision_id"]
        || dependency["depends_on"]["host_adoption_ref"] != adoption["revision_id"]
        || dependency["depends_on"]["row_id"] != row["id"]
        || dependency["dependency_subject"] != row["person"]
        || dependency["depends_on"]["location"] != ownership["location"]
    {
        return Err("Plant HR source chain does not join the enrolled dependency".into());
    }
    Ok(())
}

/// The adoption is accepted only when the dependency's own registered issuer signed it,
/// it binds that exact dependency revision and content, and it confers nothing.
fn verified_adoption(asset: &Value, tick: i64) -> Result<Value, String> {
    let record = &asset["records"][ADOPTION];
    let adoption = &record["body"];
    let dependency = &asset["records"][DEPENDENCY]["body"];
    let issuer = object_text(adoption, "issuer_id")?;
    let principal = &asset["fixture_principal_enrollments"][issuer]["registration"];
    if issuer != object_text(dependency, "issuer_id")? || principal["role"] != "business_requester"
    {
        return Err("Adoption is not issued by the dependency's registered requester".into());
    }
    verify_signature(
        object_text(principal, "public_key_hex")?,
        adoption,
        &record["signature"],
    )?;
    let binds = &adoption["binds"];
    if adoption["kind"] != "BundleDependencyAdoption"
        || binds["dependency_revision_id"] != dependency["revision_id"]
        || binds["dependency_content_sha256"] != super::digest(dependency).as_str()
        || binds["work_order_content_sha256"] != dependency["work_order_ref"]["content_digest"]
        || binds["bundle_id"].as_str().is_none_or(str::is_empty)
        || adoption["scope"]["bundle_id"] != binds["bundle_id"]
        || adoption["scope"]["dependency_revision_id"] != binds["dependency_revision_id"]
        || adoption["scope"]["nothing_else"] != true
        || adoption["confers"] != json!([])
        || adoption["binds_prior_bundle"] != false
        || !adoption["supersedes"].is_null()
        || adoption["effective_from"]["tick"]
            .as_i64()
            .is_none_or(|start| start > tick)
    {
        return Err("Adoption does not bind the exact enrolled dependency".into());
    }
    Ok(adoption.clone())
}

/// The compiled, registered adoption for this company, verified without any source read.
/// Qualification only: execution re-reads and re-verifies it through the registry.
pub(crate) fn published_adoption(company: &DevCompany) -> Option<AdoptedDependency> {
    let asset: Value = serde_json::from_str(SOURCE).ok()?;
    registered_asset(company, &asset).ok()?;
    let adoption = verified_adoption(&asset, i64::MAX).ok()?;
    let dependency = asset["records"][DEPENDENCY]["body"].clone();
    let issuer = dependency["issuer_id"].as_str()?;
    let key = asset["fixture_principal_enrollments"][issuer]["registration"]["public_key_hex"]
        .as_str()?
        .to_owned();
    Some(AdoptedDependency {
        dependency,
        adoption,
        issuer_public_key_hex: key,
    })
}

fn source_for(company: &DevCompany) -> Result<PublicSource, String> {
    if !published(company) {
        return Err("Forge plant source is not adopted".into());
    }
    let mut matching = public_sources(company)
        .into_iter()
        .filter(|s| s.system_id == "workforce");
    let source = matching.next().ok_or("Missing workforce source")?;
    if matching.next().is_some()
        || source.profile != "jdbc"
        || source.path != "/jobs"
        || source.partition != "forge-workforce"
        || source.collection != "workforce"
        || source.read_handle != "hr-reader"
        || source.business_date.as_deref() != Some("2030-03-10")
    {
        return Err("Unexpected plant HR JDBC binding".into());
    }
    Ok(source)
}

fn read_with_asset(
    executable: &Path,
    company: &DevCompany,
    tick: i64,
    asset: &Value,
) -> Result<ForgePlantEmployment, String> {
    let jobs: Value = serde_json::from_str(JOBS).map_err(|e| e.to_string())?;
    read_with_inputs(executable, company, tick, asset, &jobs)
}

fn read_with_inputs(
    executable: &Path,
    company: &DevCompany,
    tick: i64,
    asset: &Value,
    jobs: &Value,
) -> Result<ForgePlantEmployment, String> {
    let mut source = source_for(company)?;
    if jobs["company"] != company.id
        || jobs["path"] != source.path
        || jobs["partition"] != source.partition
        || jobs["business_date"].as_str() != source.business_date.as_deref()
    {
        return Err("Plant jobs fixture does not match the selected JDBC descriptor".into());
    }
    if tick < 0 {
        return Err("Negative source evaluation time".into());
    }
    let record = |name: &str| &asset["records"][name]["body"];
    let publication = record(PUBLICATION);
    let row = &publication["row"];
    // This signed public revision arrives at 08:01 UTC, one minute after opening.
    // A failed signature withholds the projection while ordinary source reads continue.
    let eligible_time = tick >= 1
        && row["changed_at"] == "2030-03-10T02:01:00-06:00"
        && row["effective_timestamp"] == company.clock
        && row["effective_at"] == 0
        && row["ends_at"].is_null();
    // The source fixture is populated from the acquired jobs dataset. The
    // separately signed publication is checked only after native JDBC readback.
    for event in jobs["rows"].as_array().ok_or("Missing plant jobs rows")? {
        let available = event["available_at_tick"]
            .as_i64()
            .ok_or("Missing source arrival")?;
        if tick >= available {
            source.rows.push(event["body"].clone());
        }
    }
    let source_read =
        read_public_source_observed(executable, &source).map_err(|e| e.to_string())?;
    let mut matching = source_read
        .rows
        .iter()
        .filter(|r| r["namespace"] == row["namespace"] && r["key"] == row["key"]);
    let observed = matching.next();
    let valid = eligible_time
        && observed == Some(row)
        && matching.next().is_none()
        && registered_asset(company, asset).is_ok()
        && row["attributes.status"] == "active"
        && row["affiliation"] == "employment"
        && [
            "root_charter",
            "namespace_registration",
            "root_to_employer_delegation",
            OWNERSHIP,
            "host_adoption",
        ]
        .iter()
        .all(|name| {
            record(name)["effective_at"]["tick"]
                .as_i64()
                .is_some_and(|start| start <= tick)
                && record(name)["ends_at"].is_null()
        });
    let projection=observed.filter(|_|valid).map(|observed|json!({
        "subject":observed["person"],"namespace":observed["namespace"],"key":observed["key"],
        "employment_status":observed["attributes.status"],"in_force":{"from_utc":observed["effective_timestamp"],"until_utc":observed["ends_at"]},
        "available_from_utc":"2030-03-10T08:01:00Z","sequence":observed["sequence"],"issuer_id":publication["issuer_id"],
        "ownership_ref":publication["ownership_ref"],"publication_revision_id":publication["revision_id"],
        "source_ref":{"row_id":observed["id"],"partition":source.partition,"path":source.path,"binding":"bindings/workforce"}
    }));
    let dependency = projection.as_ref().map(|_| record(DEPENDENCY).clone());
    let adoption = projection
        .as_ref()
        .and_then(|_| verified_adoption(asset, tick).ok());
    Ok(ForgePlantEmployment {
        adoption,
        business_requester_public_key_hex: None,
        source_read,
        registry_evidence: None,
        projection,
        dependency,
    })
}

/// Actual read-only company registry. Lookup IDs are transport locators. Logical
/// identity and authority come from the signed registrations in each row.
fn registry_source(company: &DevCompany, asset: &Value, tick: i64) -> Result<PublicSource, String> {
    if !published(company) {
        return Err("Forge source registry not adopted".into());
    }
    let id = object_text(
        &company.topology["employment_publication"],
        "registry_binding",
    )?;
    let mut authorities = company.topology["authorities"]
        .as_array()
        .ok_or("Missing company source registry")?
        .iter()
        .filter(|authority| authority["id"] == id);
    let policy = authorities.next().ok_or("Missing plant registry binding")?;
    if authorities.next().is_some()
        || policy["kind"] != "paginated_rest"
        || policy["owner_system"] != id
    {
        return Err("Invalid plant source registry scope".into());
    }
    let mut entries = Vec::new();
    for (name, statement) in asset["fixture_principal_enrollments"]
        .as_object()
        .ok_or("Missing registry")?
    {
        entries.push(("principal", name, statement));
    }
    for (name, statement) in asset["records"]
        .as_object()
        .ok_or("Missing employment statements")?
    {
        if name != PUBLICATION || tick >= 1 {
            entries.push(("statement", name, statement));
        }
    }
    let rows = entries
        .into_iter()
        .map(|(kind, name, statement)| {
            let locator = hex::encode(Sha256::digest(format!("{kind}/{name}").as_bytes()));
            json!({
                "id":format!("plant-{locator}"),"kind":kind,"name":name,"statement":statement
            })
        })
        .collect();
    Ok(PublicSource {
        system_id: id.to_owned(),
        partition: object_text(policy, "partition")?.to_owned(),
        profile: "paginated_rest".into(),
        path: object_text(policy, "path")?.to_owned(),
        collection: object_text(policy, "collection")?.to_owned(),
        read_handle: object_text(policy, "read_handle")?.to_owned(),
        rows,
        business_date: None,
    })
}

pub fn forge_plant_registry_source(
    company: &DevCompany,
    tick: i64,
) -> Result<PublicSource, String> {
    let asset: Value = serde_json::from_str(SOURCE).map_err(|e| e.to_string())?;
    registry_source(company, &asset, tick)
}

pub(super) fn workbench_bindings(
    company: &DevCompany,
) -> Result<Vec<super::business_source::WorkbenchSourceBinding>, String> {
    if !published(company) {
        return Ok(Vec::new());
    }
    let source = forge_plant_registry_source(company, 0)?;
    Ok(vec![super::business_source::WorkbenchSourceBinding {
        id: source.system_id.clone(),
        source,
        business_source: true,
    }])
}

pub(crate) fn read_workbench_source(
    executable: &Path,
    company: &DevCompany,
    id: &str,
    tick: i64,
) -> Result<Option<PublicSourceRead>, String> {
    if !published(company) {
        return Ok(None);
    }
    if id == "workforce" {
        let mut employment = read_forge_plant_employment(executable, company, tick)?;
        if let Some(registry_evidence) = employment.registry_evidence.clone() {
            employment.source_read.evidence["forge_plant_registry_readback"] = registry_evidence;
        }
        if let (Some(projection), Some(dependency)) =
            (employment.projection.clone(), employment.dependency.clone())
        {
            employment.source_read.evidence["forge_plant"] = json!({
                "request_tick":tick,
                "projection":projection,
                "dependency":dependency
            });
            // These paths are covered by the adopted ownership record. Forge stores its
            // effective tick as an integer, unlike the object-shaped public HR fixtures.
            employment.source_read.evidence["canonical_employment_projection"] = json!({
                "employment_status_path":"attributes.status",
                "effective_at_tick_path":"effective_at",
                "ends_at_path":"ends_at"
            });
        }
        return Ok(Some(employment.source_read));
    }
    let registry = forge_plant_registry_source(company, tick)?;
    if id != registry.system_id {
        return Ok(None);
    }
    read_public_source_observed(executable, &registry)
        .map(Some)
        .map_err(|e| e.to_string())
}

pub fn read_forge_plant_employment(
    executable: &Path,
    company: &DevCompany,
    tick: i64,
) -> Result<ForgePlantEmployment, String> {
    let asset: Value = serde_json::from_str(SOURCE).map_err(|e| e.to_string())?;
    let registry = registry_source(company, &asset, tick)?;
    let read = read_public_source_observed(executable, &registry).map_err(|e| e.to_string())?;
    let mut received =
        json!({"format":asset["format"],"fixture_principal_enrollments":{},"records":{}});
    for row in &read.rows {
        let collection = match row["kind"].as_str() {
            Some("principal") => "fixture_principal_enrollments",
            Some("statement") => "records",
            _ => return Err("Unexpected registry record".into()),
        };
        let key = object_text(row, "name")?;
        if !received[collection][key].is_null() {
            return Err("Duplicate registry record".into());
        }
        received[collection][key] = row["statement"].clone();
    }
    let mut result = read_with_asset(executable, company, tick, &received)?;
    if let Some(dependency) = &result.dependency {
        let issuer = object_text(dependency, "issuer_id")?;
        // The dependency and this exact registrar/holder enrollment were verified together
        // by read_with_asset against rows received through the independent registry client.
        let registered = &received["fixture_principal_enrollments"][issuer]["registration"];
        result.business_requester_public_key_hex =
            Some(object_text(registered, "public_key_hex")?.to_owned());
    }
    result.registry_evidence = Some(read.evidence);
    Ok(result)
}

pub(crate) type AdoptedEmploymentRead =
    (super::EmploymentAuthorityOutcome, Option<AdoptedDependency>);

/// Read the sponsor's employment through the registry and native JDBC source at `tick`.
/// A fact is produced only for the sponsor's own signed publication row, when the
/// signed dependency and its issuer's adoption verify from the same registry readback.
pub(crate) fn read_adopted_dependency_employment(
    executable: &Path,
    company: &DevCompany,
    tick: i64,
    sponsor: &str,
) -> Result<AdoptedEmploymentRead, String> {
    let read = read_forge_plant_employment(executable, company, tick)?;
    let unestablished = |read: ForgePlantEmployment,
                         reason: &'static str|
     -> Result<AdoptedEmploymentRead, String> {
        Ok((
            super::EmploymentAuthorityOutcome {
                source_read: read.source_read,
                facts: Vec::new(),
                unestablished_reasons: vec![reason],
            },
            None,
        ))
    };
    let (Some(projection), Some(dependency), Some(adoption), Some(key)) = (
        read.projection.clone(),
        read.dependency.clone(),
        read.adoption.clone(),
        read.business_requester_public_key_hex.clone(),
    ) else {
        return unestablished(
            read,
            "plant registry, JDBC publication, dependency and adoption did not all verify",
        );
    };
    let row_id = projection["source_ref"]["row_id"].clone();
    let rows: Vec<Value> = read
        .source_read
        .rows
        .iter()
        .filter(|row| row["id"] == row_id)
        .cloned()
        .collect();
    let [row] = rows.as_slice() else {
        return unestablished(read, "JDBC readback lacks exactly the projected row");
    };
    let key_parts: Option<Vec<String>> = row["key"].as_array().and_then(|parts| {
        parts
            .iter()
            .map(|p| p.as_str().map(str::to_owned))
            .collect()
    });
    let (Some(key_parts), Some(effective_at_tick)) = (key_parts, row["effective_at"].as_i64())
    else {
        return unestablished(read, "plant row key or effective time is malformed");
    };
    if projection["subject"] != sponsor
        || row["person"] != sponsor
        || dependency["dependency_subject"] != sponsor
        || !row["ends_at"].is_null()
    {
        return unestablished(read, "plant row does not belong to the dependency sponsor");
    }
    let fact = super::EmploymentFact {
        record_id: object_text(row, "id")?.to_owned(),
        issuer_id: object_text(&projection, "issuer_id")?.to_owned(),
        registration_id: object_text(&projection, "ownership_ref")?.to_owned(),
        source: object_text(row, "source")?.to_owned(),
        namespace: object_text(row, "namespace")?.to_owned(),
        key: key_parts,
        population: object_text(row, "affiliation")?.to_owned(),
        attribute: "employment_status".into(),
        value: object_text(row, "attributes.status")?.to_owned(),
        effective_at_tick,
        ends_at_tick: None,
        issuer_origin: Some(json!({
            "schema":REVISION,"verified":true,
            "publication_revision_id":projection["publication_revision_id"],
            "ownership_ref":projection["ownership_ref"],
            "dependency_revision_id":dependency["revision_id"],
            "dependency_content_sha256":super::digest(&dependency),
            "adoption_revision_id":adoption["revision_id"],
            "registry_readback":read.registry_evidence
        })),
    };
    let mut source_read = read.source_read;
    // These paths are covered by the adopted ownership record; the tick is an integer.
    source_read.evidence["canonical_employment_projection"] = json!({
        "employment_status_path":"attributes.status",
        "effective_at_tick_path":"effective_at",
        "ends_at_path":"ends_at"
    });
    Ok((
        super::EmploymentAuthorityOutcome {
            source_read,
            facts: vec![fact],
            unestablished_reasons: Vec::new(),
        },
        Some(AdoptedDependency {
            dependency,
            adoption,
            issuer_public_key_hex: key,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrolled_forge_source_requires_every_issuer_and_host_decision() {
        let company = crate::dev::find_company("forge").unwrap();
        let asset: Value = serde_json::from_str(SOURCE).unwrap();
        registered_asset(&company, &asset).unwrap();
        for name in asset["records"].as_object().unwrap().keys() {
            let mut no_signature = asset.clone();
            no_signature["records"][name]["signature"] = json!("");
            if name == ADOPTION {
                // The plant HR chain stands without the adoption; only the binding fails.
                registered_asset(&company, &no_signature).unwrap();
                assert!(verified_adoption(&no_signature, 0).is_err());
            } else {
                assert!(registered_asset(&company, &no_signature).is_err(), "{name}");
            }
        }
        // The adoption binds exactly the signed dependency and one bundle, from tick 0.
        let adopted = published_adoption(&company).unwrap();
        assert_eq!(
            adopted.adoption["binds"]["dependency_content_sha256"],
            super::super::digest(&asset["records"][DEPENDENCY]["body"])
        );
        assert_eq!(
            adopted.issuer_public_key_hex,
            asset["fixture_principal_enrollments"]
                [adopted.dependency["issuer_id"].as_str().unwrap()]["registration"]["public_key_hex"]
        );
        assert!(verified_adoption(&asset, -1).is_err());
        for (pointer, value) in [
            ("/binds/bundle_id", json!("forge-bundle-other")),
            ("/binds/dependency_content_sha256", json!("00")),
            ("/confers", json!(["repo.read"])),
            ("/binds_prior_bundle", json!(true)),
        ] {
            let mut changed = asset.clone();
            *changed["records"][ADOPTION]["body"]
                .pointer_mut(pointer)
                .unwrap() = value;
            assert!(verified_adoption(&changed, 0).is_err(), "{pointer}");
        }
        let mut other_signer = asset.clone();
        other_signer["records"][ADOPTION]["body"]["issuer_id"] =
            json!("workforce/source-authority/forge-planthr-01");
        assert!(verified_adoption(&other_signer, 0).is_err());
        let mut changed = asset.clone();
        changed["records"][PUBLICATION]["body"]["row"]["attributes.status"] = json!("terminated");
        assert!(registered_asset(&company, &changed).is_err());
        let mut unadopted = company.clone();
        unadopted.topology["employment_publication"]["source_owner"] = json!("unregistered");
        assert!(registered_asset(&unadopted, &asset).is_err());
        let mut operator = company;
        operator.operator_sources = Some(vec![]);
        assert!(source_for(&operator).is_err());
    }

    #[test]
    fn signed_plant_job_is_available_on_arrival_and_requires_native_jdbc_readback() {
        let company = crate::dev::find_company("forge").unwrap();
        let asset: Value = serde_json::from_str(SOURCE).unwrap();
        let executable = std::env::current_exe().unwrap();
        let at_open = read_with_asset(&executable, &company, 0, &asset).unwrap();
        assert!(at_open.projection.is_none());
        assert!(at_open.dependency.is_none());
        let original = at_open.source_read.rows;
        assert_eq!(original.len(), 3);
        for tick in [1, 3, 15] {
            let observed = read_with_asset(&executable, &company, tick, &asset).unwrap();
            let projection = observed.projection.as_ref().unwrap();
            assert_eq!(projection["employment_status"], "active");
            assert_eq!(projection["subject"], "forge-emp-maint-planner");
            assert_eq!(
                projection["source_ref"]["row_id"],
                "forge-emp-maint-planner-ph-20300310"
            );
            assert!(projection.get("department").is_none());
            let dependency = observed.dependency.unwrap();
            assert_eq!(
                dependency["depends_on"]["publication_revision_id"],
                projection["publication_revision_id"]
            );
            assert!(dependency["bundle_binding"].is_null());
            let adoption = observed.adoption.as_ref().unwrap();
            assert_eq!(
                adoption["binds"]["dependency_revision_id"],
                dependency["revision_id"]
            );
            let evidence = &observed.source_read.evidence;
            assert_eq!(evidence["fidelity"], "real_h2_jdbc_typed_parameters");
            assert_eq!(evidence["readback_verified"], true);
            assert!(
                evidence["target_observation"]["journal"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            let old_rows: Vec<_> = observed
                .source_read
                .rows
                .iter()
                .filter(|r| r["namespace"] != "forge.planthr.jobs")
                .cloned()
                .collect();
            assert_eq!(old_rows, original);
        }
        let mut jobs: Value = serde_json::from_str(JOBS).unwrap();
        jobs["rows"][0]["body"]["attributes.status"] = json!("terminated");
        let mismatch = read_with_inputs(&executable, &company, 3, &asset, &jobs).unwrap();
        assert!(mismatch.projection.is_none() && mismatch.dependency.is_none());
        // A mismatched row withholds the adoption as well; nothing binds an unverified row.
        assert!(mismatch.adoption.is_none());
        assert!(
            mismatch
                .source_read
                .rows
                .iter()
                .any(|r| r["namespace"] == "forge.planthr.jobs"
                    && r["attributes.status"] == "terminated")
        );
        jobs["rows"] = json!([]);
        let absent = read_with_inputs(&executable, &company, 3, &asset, &jobs).unwrap();
        assert!(absent.projection.is_none() && absent.dependency.is_none());
        assert_eq!(absent.source_read.rows, original);
        let mut withheld = asset;
        withheld["records"][PUBLICATION]["signature"] = Value::Null;
        let refused = read_with_asset(&executable, &company, 3, &withheld).unwrap();
        assert!(refused.projection.is_none() && refused.dependency.is_none());
        assert!(
            original
                .iter()
                .all(|row| refused.source_read.rows.contains(row))
        );
    }
}
