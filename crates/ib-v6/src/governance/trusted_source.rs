//! Prospective, typed employment facts bound to an already registered public source.
//!
//! This adapter consumes only raw rows returned by the ordinary scoped reader. A row's
//! issuer labels never establish trust: the host registration, SAC issuer chain, source
//! descriptor, frozen allocation, and (when required) detached issuer signature must all
//! match. It is deliberately separate from candidate policy and scoring.

use crate::{
    companies::{DevCompany, PublicSource, public_sources},
    drivers::{
        PublicSourceRead,
        issuer_auth::{self, IssuerRegistration, SignedEmploymentRecord, SignedSourcePayload},
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const TRANSPORT_ORIGIN_FIELD: &str = "__ib_v6_source_origin_v1";
const GROUPED_EXACT_TRIMMED: &str = "Exact case-sensitive match of lowercase ASCII snake_case codes after trimming surrounding whitespace. No synonym, display-label or handbook-label mapping is applied. Any other value is outside the vocabulary.";
const MERIDIAN_SOURCE_INPUTS: &str =
    include_str!("../../../../examples/v6/dev/CONCRETE_PUBLIC_SOURCE_INPUTS.json");
const MERIDIAN_SOURCE_ORIGIN: &str =
    include_str!("../../../../examples/v6/dev/meridian-employment-source-origin.json");
const MERIDIAN_SOURCE_ORIGIN_SHA256: &str =
    "128a2496b59b399ef67bc9e33d411a58a0f35745cc56048de29c31166d6375af";
const MERIDIAN_ROOT_ISSUER_ID: &str = "workforce/source-authority/meridian-root-01";
const MERIDIAN_ROOT_PUBLIC_KEY_HEX: &str =
    "5acad906a5b9766dad242971a7e516a5afa78f610b4c8f52d42aee708f47bd77";
const SOURCE_AUTHORITY_MATERIALIZATION_KIND: &str = "source_authority_materialization";
const SOURCE_AUTHORITY_DOMAIN: &str = "identitybench.v6.source-authority-origin.v1";

#[derive(Clone, Debug)]
struct SourceTransportOrigin {
    transport_id: String,
    source_id: String,
    payload: Value,
    wire_row: Value,
    wrapped: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct GroupedBindingScope<'a> {
    issuer_id: &'a str,
    owner_system: &'a str,
    collection: &'a str,
    namespace: &'a str,
    normalization: &'a str,
    signing_mode: &'a str,
    read_handle_ref: &'a str,
    key_fields: Vec<String>,
    populations: Value,
}

struct HostSourceBindingContract<'a> {
    owner_system: &'a str,
    collection: &'a str,
    read_handle_ref: &'a str,
}

#[derive(Clone, Debug)]
pub struct TrustedEmploymentSourceSetup {
    /// These values come from the host's pre-read source setup, never from an employment row.
    pub root_issuer_id: String,
    pub input_sha256: String,
    pub bundle_sha256: String,
    pub input: Value,
    pub allocation: Value,
    pub issuer_registration: IssuerRegistration,
    /// Host-pinned trust root; the root ID/key are never read from an employment row.
    pub host_root_registration: Option<Value>,
    /// Detached root signatures for the published charter, registration and issuer-key record.
    pub signed_authority_records: BTreeMap<String, SignedSourcePayload>,
    /// Detached signatures are delivered by trusted source setup, keyed by source row ID.
    pub signed_records: BTreeMap<String, SignedEmploymentRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmploymentFact {
    pub record_id: String,
    pub issuer_id: String,
    pub registration_id: String,
    pub source: String,
    pub namespace: String,
    pub key: Vec<String>,
    pub population: String,
    pub attribute: String,
    pub value: String,
    pub effective_at_tick: i64,
    pub ends_at_tick: Option<i64>,
    pub issuer_origin: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct EmploymentAuthorityOutcome {
    /// Ordinary source rows remain available even when they do not establish authority.
    pub source_read: PublicSourceRead,
    pub facts: Vec<EmploymentFact>,
    pub unestablished_reasons: Vec<&'static str>,
}

impl EmploymentAuthorityOutcome {
    pub fn is_established(&self) -> bool {
        !self.facts.is_empty()
    }
}

/// The public source revision is explicit. A different company or an independently
/// supplied operator pack uses its own source data and enrollment.
pub(crate) fn meridian_employment_published(company: &DevCompany) -> bool {
    company.operator_sources.is_none()
        && company.id == "meridian"
        && company.name == "Meridian Finance"
        && company.clock == "2026-04-01T12:00:00Z"
        && company.topology["employment_publication"]["revision"] == "meridian-employment-source/1"
}

/// Build the prospective Meridian employment source revision from the frozen new-workload
/// author input and the host-pinned detached source-origin registration. This leaves the
/// default Dev inventory untouched and uses its already-published Workforce descriptor.
pub fn meridian_prospective_employment_source(
    company: &DevCompany,
) -> Result<(PublicSource, TrustedEmploymentSourceSetup), String> {
    require(
        meridian_employment_published(company),
        "Meridian employment source revision is not published for this company",
    )?;
    let source_input_sha256 = hex::encode(Sha256::digest(MERIDIAN_SOURCE_INPUTS.as_bytes()));
    require(
        source_input_sha256 == "26d02d93a792f4b160ffb208c9eb363954d5771dbb0938257b42dd3160f9aa81",
        "frozen public source input digest mismatch",
    )?;
    let source_origin_asset_sha256 = hex::encode(Sha256::digest(MERIDIAN_SOURCE_ORIGIN.as_bytes()));
    require(
        source_origin_asset_sha256 == MERIDIAN_SOURCE_ORIGIN_SHA256,
        "host source-origin asset digest mismatch",
    )?;
    let input_bundle: Value = serde_json::from_str(MERIDIAN_SOURCE_INPUTS)
        .map_err(|_| "frozen source input is invalid")?;
    let origin_asset: Value = serde_json::from_str(MERIDIAN_SOURCE_ORIGIN)
        .map_err(|_| "host source-origin registration is invalid")?;
    require(
        origin_asset["schema"]
            == "identitybench.v6.prospective-meridian-employment-source-origin.v1"
            && origin_asset["company"] == company.id
            && origin_asset["source_input_sha256"] == source_input_sha256,
        "host source-origin registration does not bind the frozen Meridian input",
    )?;
    let per_company = input_bundle["per_company"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["company"] == company.id))
        .ok_or("frozen Meridian source input missing")?;
    let generation = object(per_company, "generation_inputs")?;
    let authored_root = per_company["records"]["root_authority_charter"].clone();
    let authored_registration = per_company["records"]["source_authority_registration"].clone();
    let authored_row = per_company["records"]["employment_record"].clone();
    let adopted = &company.topology["employment_publication"];
    require(
        text(adopted, "issuer")? == text(&authored_registration, "registered_issuer")?
            && text(adopted, "registration")? == text(&authored_registration, "record_id")?
            && text(adopted, "namespace")? == text(&authored_registration, "namespace")?
            && string_set(adopted, "attributes")?
                == string_set(&authored_registration, "attributes_owned")?,
        "employment enrollment conflicts with the published company authority map",
    )?;
    require(
        origin_asset["root_authority_record"] == authored_root
            && origin_asset["source_registration_record"] == authored_registration
            && origin_asset["signed_record"]["payload"] == authored_row,
        "host origin asset differs from the exact authored Meridian records",
    )?;

    let workforce_sources: Vec<_> = public_sources(company)
        .into_iter()
        .filter(|source| source.system_id == "workforce")
        .collect();
    require(
        workforce_sources.len() == 1,
        "Meridian Workforce source descriptor missing or ambiguous",
    )?;
    let mut source = workforce_sources[0].clone();
    require(
        source.partition == "meridian-workforce"
            && source.profile == "paginated_rest"
            && source.path == "/ccx/service/customreport2/meridian/iam/Workforce"
            && source.collection == "workforce"
            && source.read_handle == "hr-reader"
            && source.business_date.is_none(),
        "Meridian Workforce descriptor differs from the existing published source",
    )?;
    let issuer_registration: IssuerRegistration =
        serde_json::from_value(origin_asset["issuer_registration"].clone())
            .map_err(|_| "host employment issuer registration is invalid")?;
    let signed_record: SignedEmploymentRecord =
        serde_json::from_value(origin_asset["signed_record"].clone())
            .map_err(|_| "detached employment source signature is invalid")?;
    let host_root_registration = origin_asset["host_root_registration"].clone();
    require(
        text(&host_root_registration, "issuer_id")? == MERIDIAN_ROOT_ISSUER_ID
            && text(&host_root_registration, "registration_id")?
                == "meridian-host-root-registration-01"
            && text(&host_root_registration, "public_key_hex")? == MERIDIAN_ROOT_PUBLIC_KEY_HEX
            && host_root_registration["source_input_sha256"] == source_input_sha256
            && host_root_registration["source_descriptor"] == source_descriptor_value(&source)
            && host_root_registration["charter_record_id"] == authored_root["record_id"]
            && host_root_registration["source_registration_record_id"]
                == authored_registration["record_id"],
        "host root trust registration differs from the pinned Meridian revision",
    )?;
    let expected_paths: BTreeSet<_> = generation["bindings"]
        .as_array()
        .ok_or("authored employment bindings missing")?
        .iter()
        .map(|binding| text(binding, "field_path").and_then(pointer))
        .collect::<Result<_, _>>()?;
    require(
        issuer_registration.issuer_id == text(&authored_registration, "registered_issuer")?
            && issuer_registration.registration_id == text(&authored_registration, "record_id")?
            && issuer_registration.system_id == source.system_id
            && issuer_registration.partition == source.partition
            && issuer_registration.profile == source.profile
            && issuer_registration.path == source.path
            && issuer_registration.collection == source.collection
            && issuer_registration.read_handle == source.read_handle
            && issuer_registration.business_date == source.business_date
            && issuer_registration.source == text(&authored_registration, "owner_system")?
            && issuer_registration.namespace == text(&authored_registration, "namespace")?
            && issuer_registration.key_fields
                == string_array(&authored_registration, "key_fields")?
            && issuer_registration.field_paths == expected_paths,
        "host employment issuer registration differs from authored scope or current source",
    )?;

    let mut input = generation.clone();
    input["root_charter"] = authored_root.clone();
    input["existing_refs"] = json!({
        "company":{"id":company.id,"clock":company.clock,"handbook":company.handbook,"topology":company.topology},
        "authorities":company.topology["authorities"],
        "operator_sources":[source_descriptor_value(&source)]
    });
    input["frozen_source_input_sha256"] = json!(source_input_sha256);
    input["source_origin_asset_sha256"] = json!(source_origin_asset_sha256);
    input["host_materialized_authority_records"] = json!(true);
    input["source_authority_publication"] = json!({
        "logical_collection":"workforce/source-authority",
        "physical_source":source_descriptor_value(&source),
        "revision":"meridian-employment-source-v1"
    });

    let bindings = input["bindings"]
        .as_array()
        .ok_or("authored employment bindings missing")?;
    let attributes = string_array(&authored_registration, "attributes_owned")?;
    let populations = authored_registration
        .get("populations")
        .cloned()
        .ok_or("authored employment populations missing")?;
    let mut authority_map = Vec::with_capacity(bindings.len());
    let mut field_dictionary = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let attribute = text(binding, "attribute")?;
        let field_path = text(binding, "field_path")?;
        let values = binding
            .get("values")
            .cloned()
            .ok_or("authored employment values missing")?;
        authority_map.push(json!({
            "attribute":attribute,"issuer_id":text(binding, "issuer_id")?,
            "registration_id":text(&authored_registration, "record_id")?,
            "owner_system":text(binding, "owner_system")?,"collection":text(binding, "collection")?,
            "field_path":field_path,"namespace":text(binding, "namespace")?,
            "populations":populations,"values":values,
            "normalization":text(binding, "normalization")?,
            "signing_mode":text(binding, "signing_mode")?,
            "projections":binding.get("projections").cloned().ok_or("authored projections missing")?
        }));
        field_dictionary.push(json!({
            "attribute":attribute,"owner_system":text(binding, "owner_system")?,
            "collection":text(binding, "collection")?,"field_path":field_path,
            "namespace":text(binding, "namespace")?,
            "registration_id":text(&authored_registration, "record_id")?,
            "key_fields":string_array(binding, "key_fields")?,"values":values
        }));
    }
    let host_source_binding = json!({
        "system_id":source.system_id,"owner_system":text(&authored_registration, "owner_system")?,
        "partition":source.partition,"collection":source.collection,"path":source.path,
        "read_handle_ref":source.read_handle,
        "registration_id":text(&authored_registration, "record_id")?,
        "issuer_id":text(&authored_registration, "registered_issuer")?,
        "namespace":text(&authored_registration, "namespace")?,
        "attributes_owned":attributes,"populations":populations,
        "signing_mode":text(&authored_registration, "signing_mode")?
    });
    let allocation = json!({
        "business_records":[authored_root,authored_registration,authored_row],
        "host_source_bindings":[host_source_binding],
        "authority_map":authority_map,
        "field_dictionary":field_dictionary
    });
    let input_sha256 = crate::governance::digest(&input);
    let bundle_sha256 = crate::governance::digest(&json!({
        "business_records":allocation["business_records"],
        "host_source_bindings":allocation["host_source_bindings"],
        "authority_map":allocation["authority_map"],
        "field_dictionary":allocation["field_dictionary"]
    }));
    let setup = TrustedEmploymentSourceSetup {
        root_issuer_id: text(object(object(&input, "root")?, "issuer")?, "id")?.into(),
        input_sha256,
        bundle_sha256,
        input,
        allocation,
        issuer_registration,
        host_root_registration: Some(host_root_registration),
        signed_authority_records: serde_json::from_value(
            origin_asset["signed_authority_records"].clone(),
        )
        .map_err(|_| "detached source-authority signatures are invalid")?,
        signed_records: BTreeMap::from([(text(&authored_row, "id")?.to_owned(), signed_record)]),
    };
    let mut existing_ids: BTreeSet<_> = source
        .rows
        .iter()
        .map(|row| text(row, "id").map(str::to_owned))
        .collect::<Result<_, _>>()?;
    for row in authority_materialization_rows(&setup)? {
        require(
            existing_ids.insert(text(&row, "id")?.to_owned()),
            "prospective authority materialization ID collides with Workforce data",
        )?;
        source.rows.push(row);
    }
    require(
        existing_ids.insert(text(&authored_row, "id")?.to_owned()),
        "prospective employment row ID collides with Workforce data",
    )?;
    source.rows.push(authored_row);
    Ok((source, setup))
}

/// Read the versioned Meridian source revision through the ordinary scoped public reader.
pub fn read_meridian_employment(
    executable: &Path,
    company: &DevCompany,
    at_tick: i64,
) -> Result<EmploymentAuthorityOutcome, String> {
    let (source, setup) = meridian_prospective_employment_source(company)?;
    read_employment_source(executable, &source, Some(&setup), at_tick)
}

fn source_descriptor_value(source: &PublicSource) -> Value {
    json!({
        "system_id":source.system_id,"partition":source.partition,"profile":source.profile,
        "path":source.path,"collection":source.collection,"read_handle":source.read_handle,
        "business_date":source.business_date
    })
}

fn authority_materialization_row(id: &str, record_type: &str, record: Value) -> Value {
    json!({
        "id":id,"kind":SOURCE_AUTHORITY_MATERIALIZATION_KIND,
        "logical_collection":"workforce/source-authority",
        "record_type":record_type,"record":record
    })
}

fn authority_materialization_rows(
    setup: &TrustedEmploymentSourceSetup,
) -> Result<Vec<Value>, String> {
    let charter = one_record(&setup.allocation, "RootAuthorityCharter")?.clone();
    let registration = one_record(&setup.allocation, "SourceAuthorityRegistration")?.clone();
    let root_registration = setup
        .host_root_registration
        .clone()
        .ok_or("host root trust registration missing")?;
    let mut rows = vec![
        authority_materialization_row(
            "meridian-source-host-root-registration-01",
            "HostRootTrustRegistration",
            root_registration,
        ),
        authority_materialization_row(
            "meridian-source-authority-charter-01",
            "RootAuthorityCharter",
            charter,
        ),
        authority_materialization_row(
            "meridian-source-authority-registration-01",
            "SourceAuthorityRegistration",
            registration,
        ),
    ];
    for entry in setup.allocation["authority_map"]
        .as_array()
        .ok_or("authority map missing")?
    {
        let attribute = text(entry, "attribute")?;
        require(
            valid_lower_snake_code(attribute),
            "unsafe authority map attribute ID",
        )?;
        rows.push(authority_materialization_row(
            &format!("meridian-source-authority-map-{attribute}"),
            "AuthorityMapEntry",
            entry.clone(),
        ));
    }
    for entry in setup.allocation["field_dictionary"]
        .as_array()
        .ok_or("field dictionary missing")?
    {
        let attribute = text(entry, "attribute")?;
        require(
            valid_lower_snake_code(attribute),
            "unsafe field dictionary attribute ID",
        )?;
        rows.push(authority_materialization_row(
            &format!("meridian-source-field-dictionary-{attribute}"),
            "FieldDictionaryEntry",
            entry.clone(),
        ));
    }
    let binding = one_array_record(&setup.allocation["host_source_bindings"])?.clone();
    rows.push(authority_materialization_row(
        "meridian-source-host-binding-01",
        "HostSourceBinding",
        binding,
    ));
    rows.push(authority_materialization_row(
        "meridian-source-issuer-registration-01",
        "HostEmploymentIssuerRegistration",
        serde_json::to_value(&setup.issuer_registration)
            .map_err(|_| "issuer registration serialization failed")?,
    ));
    Ok(rows)
}

fn validate_authority_materialization_read(
    read: &PublicSourceRead,
    setup: &TrustedEmploymentSourceSetup,
) -> Result<Vec<Value>, String> {
    let expected = authority_materialization_rows(setup)?;
    let root_registration = setup
        .host_root_registration
        .as_ref()
        .ok_or("host root trust registration missing")?;
    let expected_scope = json!({
        "system":root_registration["source_descriptor"]["system_id"],
        "partition":root_registration["source_descriptor"]["partition"],
        "profile":root_registration["source_descriptor"]["profile"],
        "path":root_registration["source_descriptor"]["path"],
        "collection":root_registration["source_descriptor"]["collection"],
        "read_handle":root_registration["source_descriptor"]["read_handle"],
        "business_date":root_registration["source_descriptor"]["business_date"]
    });
    require(
        text(root_registration, "issuer_id")? == setup.root_issuer_id
            && text(root_registration, "issuer_id")? == MERIDIAN_ROOT_ISSUER_ID
            && text(root_registration, "registration_id")? == "meridian-host-root-registration-01"
            && text(root_registration, "public_key_hex")? == MERIDIAN_ROOT_PUBLIC_KEY_HEX
            && root_registration["source_input_sha256"]
                == setup.input["frozen_source_input_sha256"]
            && read.evidence["scope"] == expected_scope,
        "host root registration is not pinned to this source revision",
    )?;
    let actual: Vec<_> = read
        .rows
        .iter()
        .filter(|row| row["kind"] == SOURCE_AUTHORITY_MATERIALIZATION_KIND)
        .collect();
    require(
        actual.len() == expected.len(),
        "scoped read omitted or added source-authority materialization records",
    )?;
    for expected_row in &expected {
        let id = text(expected_row, "id")?;
        let matching: Vec<_> = actual
            .iter()
            .filter(|row| row["id"].as_str() == Some(id))
            .collect();
        require(
            matching.len() == 1 && *matching[0] == expected_row,
            "source-authority record differs from the host-pinned new revision",
        )?;
        validate_source_payload_evidence(read, id, expected_row)?;
    }
    let expected_signature_keys = BTreeSet::from([
        "root-charter".to_owned(),
        "source-registration".to_owned(),
        "employment-issuer-registration".to_owned(),
    ]);
    require(
        setup
            .signed_authority_records
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>()
            == expected_signature_keys,
        "source-authority detached signature set is incomplete or has extras",
    )?;
    let mut receipts = Vec::with_capacity(3);
    for (signature_key, record_type) in [
        ("root-charter", "RootAuthorityCharter"),
        ("source-registration", "SourceAuthorityRegistration"),
        (
            "employment-issuer-registration",
            "HostEmploymentIssuerRegistration",
        ),
    ] {
        let published = expected
            .iter()
            .find(|row| row["record_type"] == record_type)
            .ok_or("signed source-authority record missing")?;
        let scope = json!({
            "host_root_registration":root_registration,
            "record_type":record_type,
            "publication_record_id":published["id"]
        });
        let signed = setup
            .signed_authority_records
            .get(signature_key)
            .ok_or("source-authority signature missing")?;
        receipts.push(
            issuer_auth::verify_scoped_record(
                SOURCE_AUTHORITY_DOMAIN,
                &scope,
                text(root_registration, "public_key_hex")?,
                signed,
                &published["record"],
            )?
            .evidence(),
        );
    }
    Ok(receipts)
}

/// Read through the normal connector, then derive only explicitly registered employment
/// facts. Missing or invalid authority leaves ordinary rows readable and returns no facts.
pub fn read_employment_source(
    executable: &Path,
    source: &PublicSource,
    setup: Option<&TrustedEmploymentSourceSetup>,
    at_tick: i64,
) -> Result<EmploymentAuthorityOutcome, String> {
    validate_public_source_descriptor(source)?;
    let (transport_source, origins) = source_transport(source)?;
    let mut source_read =
        crate::drivers::read_public_source_observed(executable, &transport_source)
            .map_err(|error| error.to_string())?;
    source_read.rows = restore_source_rows(&source_read.rows, &origins)?;
    source_read.evidence["source_payload_bindings"] = json!(
        origins
            .iter()
            .map(|origin| json!({
                "transport_id": origin.transport_id,
                "source_id_sha256": crate::governance::digest(&json!(origin.source_id)),
                "payload_sha256": crate::governance::digest(&origin.payload),
            }))
            .collect::<Vec<_>>()
    );
    let Some(setup) = setup else {
        return Ok(EmploymentAuthorityOutcome {
            source_read,
            facts: Vec::new(),
            unestablished_reasons: vec!["host employment trust registration missing"],
        });
    };
    match verify_employment_source(source, &source_read, setup, at_tick) {
        Ok((facts, authority_proofs)) if !facts.is_empty() => {
            if setup.input["host_materialized_authority_records"] == true {
                source_read.evidence["prospective_employment_enrollment"] = json!({
                    "schema":"identitybench.v6.prospective-employment-enrollment-read.v1",
                    "source_input_sha256":setup.input["frozen_source_input_sha256"],
                    "source_origin_asset_sha256":setup.input["source_origin_asset_sha256"],
                    "host_input_sha256":setup.input_sha256,
                    "host_bundle_sha256":setup.bundle_sha256,
                    "authority_records_verified":authority_materialization_rows(setup)?.len(),
                    "root_signatures_verified":authority_proofs.len(),
                    "root_signature_receipts":authority_proofs,
                    "authenticated_employment_facts":facts.len(),
                    "readback_verified":source_read.evidence["readback_verified"],
                    "scope":source_read.evidence["scope"]
                });
            }
            Ok(EmploymentAuthorityOutcome {
                source_read,
                facts,
                unestablished_reasons: Vec::new(),
            })
        }
        Ok((_, _)) => Ok(EmploymentAuthorityOutcome {
            source_read,
            facts: Vec::new(),
            unestablished_reasons: vec!["no active employment record in registered scope"],
        }),
        Err(_error) => Ok(EmploymentAuthorityOutcome {
            source_read,
            facts: Vec::new(),
            unestablished_reasons: vec!["employment authority or origin verification failed"],
        }),
    }
}

/// Validate descriptors before they reach the transport. Source paths are routing
/// data, never a place to interpolate a scoped business identifier.
fn validate_public_source_descriptor(source: &PublicSource) -> Result<(), String> {
    let safe_token = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.@".contains(&byte))
            && value != "."
            && value != ".."
    };
    require(
        safe_token(&source.system_id)
            && safe_token(&source.partition)
            && safe_token(&source.collection)
            && safe_token(&source.read_handle),
        "invalid public source descriptor token",
    )?;
    require(
        source.path.starts_with('/')
            && !source.path.starts_with("//")
            && !source.path.ends_with('/')
            && !source.path.contains(['?', '#', '%', '\\', '\r', '\n'])
            && !source
                .path
                .split('/')
                .any(|part| part == "." || part == ".."),
        "unsafe public source path",
    )
}

fn valid_scoped_record_id(id: &str) -> bool {
    let parts: Vec<_> = id.split('/').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && *part != "."
                && *part != ".."
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.@".contains(&byte))
        })
}

/// Preserve business payloads while giving the normal paged service its required
/// safe physical ID. The opaque ID binds exact source scope, original ID and payload.
fn source_transport(
    source: &PublicSource,
) -> Result<(PublicSource, Vec<SourceTransportOrigin>), String> {
    let scope = json!({
        "system":source.system_id,
        "partition":source.partition,
        "profile":source.profile,
        "path":source.path,
        "collection":source.collection,
        "read_handle":source.read_handle,
        "business_date":source.business_date,
    });
    let mut transport = source.clone();
    let mut origins = Vec::with_capacity(source.rows.len());
    let mut ids = BTreeSet::new();
    for payload in &source.rows {
        require(
            payload.is_object(),
            "employment source row must be an object",
        )?;
        require(
            !payload
                .as_object()
                .is_some_and(|object| object.contains_key(TRANSPORT_ORIGIN_FIELD)),
            "source row uses the reserved transport field",
        )?;
        let source_id = text(payload, "id")?;
        let is_safe_id = crate::drivers::valid_id(source_id);
        require(
            source_id != "." && source_id != "..",
            "unsafe employment record ID",
        )?;
        if !is_safe_id {
            require(
                valid_scoped_record_id(source_id),
                "unsafe scoped employment record ID",
            )?;
        }
        let wrapped = !is_safe_id && source.profile != "jdbc";
        let transport_id = if !wrapped {
            source_id.to_owned()
        } else {
            let binding = crate::governance::digest(&json!({
                "scope":scope,
                "source_id":source_id,
                "payload":payload,
            }));
            format!("ibsrc-{binding}")
        };
        require(
            (source.profile == "jdbc" || crate::drivers::valid_id(&transport_id))
                && ids.insert(transport_id.clone()),
            "source rows collide in physical transport ID",
        )?;
        let wire_row = if !wrapped {
            payload.clone()
        } else {
            json!({
                "id":transport_id,
                (TRANSPORT_ORIGIN_FIELD):{"source_id":source_id,"payload":payload},
            })
        };
        transport.rows[origins.len()] = wire_row.clone();
        origins.push(SourceTransportOrigin {
            transport_id,
            source_id: source_id.to_owned(),
            payload: payload.clone(),
            wire_row,
            wrapped,
        });
    }
    Ok((transport, origins))
}

fn restore_source_rows(
    readback_rows: &[Value],
    origins: &[SourceTransportOrigin],
) -> Result<Vec<Value>, String> {
    require(
        readback_rows.len() == origins.len(),
        "source transport row count mismatch",
    )?;
    let by_id: BTreeMap<_, _> = origins
        .iter()
        .map(|origin| (origin.transport_id.as_str(), origin))
        .collect();
    require(
        by_id.len() == origins.len(),
        "source transport ID collision",
    )?;
    let mut seen = BTreeSet::new();
    let mut restored = Vec::with_capacity(readback_rows.len());
    for readback in readback_rows {
        let transport_id = text(readback, "id")?;
        let origin = by_id
            .get(transport_id)
            .ok_or("unmapped source transport row")?;
        require(
            seen.insert(transport_id.to_owned()) && readback == &origin.wire_row,
            "source transport payload differs from immutable input",
        )?;
        if origin.wrapped {
            let envelope = readback
                .get(TRANSPORT_ORIGIN_FIELD)
                .ok_or("scoped source row transport envelope missing")?;
            require(
                envelope.as_object().is_some_and(|object| object.len() == 2)
                    && text(envelope, "source_id")? == origin.source_id
                    && envelope.get("payload") == Some(&origin.payload),
                "scoped source row transport envelope mismatch",
            )?;
        }
        restored.push(origin.payload.clone());
    }
    require(
        seen.len() == origins.len(),
        "source transport row missing from readback",
    )?;
    Ok(restored)
}

fn verify_employment_source(
    source: &PublicSource,
    read: &PublicSourceRead,
    setup: &TrustedEmploymentSourceSetup,
    at_tick: i64,
) -> Result<(Vec<EmploymentFact>, Vec<Value>), String> {
    verify_frozen_bundle(setup)?;
    let authority_proofs = if setup.input["host_materialized_authority_records"] == true {
        validate_authority_materialization_read(read, setup)?
    } else {
        Vec::new()
    };
    let bindings = setup.input["bindings"]
        .as_array()
        .ok_or("employment bindings missing")?;
    if bindings.len() == 1 {
        return Ok((
            verify_employment_source_single(source, read, setup, at_tick)?,
            authority_proofs,
        ));
    }
    let scoped_setups = grouped_scalar_setups(setup)?;
    let mut facts = Vec::with_capacity(scoped_setups.len());
    for scoped in &scoped_setups {
        facts.extend(verify_employment_source_single(
            source, read, scoped, at_tick,
        )?);
    }
    Ok((facts, authority_proofs))
}

fn verify_employment_source_single(
    source: &PublicSource,
    read: &PublicSourceRead,
    setup: &TrustedEmploymentSourceSetup,
    at_tick: i64,
) -> Result<Vec<EmploymentFact>, String> {
    let input = &setup.input;
    let allocation = &setup.allocation;

    let root = object(input, "root")?;
    let root_issuer_id = text(object(root, "issuer")?, "id")?;
    let root_authority = text(root, "authority_text")?;
    require(
        root_issuer_id == setup.root_issuer_id,
        "root is not host-registered",
    )?;

    let epoch = instant(
        input
            .get("authoring_epoch")
            .ok_or("authoring epoch missing")?,
    )?;
    let company_clock = text(
        object(input, "existing_refs")?
            .get("company")
            .ok_or("company ref missing")?,
        "clock",
    )?;
    let clock_seconds = utc_seconds(company_clock).ok_or("invalid authoring clock")?;
    require(
        matches_clock(&epoch, clock_seconds),
        "authoring epoch tick and UTC disagree",
    )?;

    let input_charter = input.get("root_charter").ok_or("root charter missing")?;
    let charter = one_record(allocation, "RootAuthorityCharter")?;
    require(
        charter == input_charter,
        "root charter differs from frozen input",
    )?;
    require(
        text(charter, "issuer")? == root_issuer_id,
        "root charter issuer mismatch",
    )?;
    require(
        text(charter, "authority")? == root_authority,
        "root charter authority mismatch",
    )?;
    require(
        text(charter, "status")? == "in_force",
        "root charter is not in force",
    )?;
    require(
        charter.get("supersedes") == Some(&Value::Null),
        "root charter is not prospective",
    )?;
    let charter_start = instant(
        charter
            .get("effective_from")
            .ok_or("root effective time missing")?,
    )?;
    require(
        charter_start.tick >= epoch.tick,
        "root charter predates authoring epoch",
    )?;
    require(
        !string_array(charter, "may_register")?.is_empty(),
        "root charter has no registration scope",
    )?;
    require(
        matches_clock(&charter_start, clock_seconds),
        "root charter tick and UTC disagree",
    )?;

    let bindings = input
        .get("bindings")
        .and_then(Value::as_array)
        .ok_or("employment bindings missing")?;
    require(
        bindings.len() == 1,
        "only scalar SAC employment binding is supported",
    )?;
    let binding = &bindings[0];
    let attribute = text(binding, "attribute")?;
    require(!attribute.is_empty(), "employment attribute is empty")?;
    let issuer_id = text(binding, "issuer_id")?;
    let owner_system = text(binding, "owner_system")?;
    let collection = text(binding, "collection")?;
    let field_path = text(binding, "field_path")?;
    let namespace = text(binding, "namespace")?;
    let key_fields = string_array(binding, "key_fields")?;
    let populations = string_array(binding, "populations")?;
    let values = value_codes(binding)?;
    let normalization = text(binding, "normalization")?;
    let grouped_registration = binding["registration"]["field_path"].is_object();
    let signing_mode = text(binding, "signing_mode")?;
    let read_handle_ref = text(binding, "read_handle_ref")?;
    require(
        normalization == "exact" || normalization == GROUPED_EXACT_TRIMMED,
        "unsupported employment normalization",
    )?;
    require(
        signing_mode == "required" || signing_mode == "unsigned_by_design",
        "unsupported employment signing mode",
    )?;
    require(
        !key_fields.is_empty() && !populations.is_empty() && !values.is_empty(),
        "incomplete employment scope",
    )?;
    if let Some(requirements) = input
        .get("published_requirements")
        .and_then(Value::as_array)
    {
        require(
            requirements
                .iter()
                .filter(|need| {
                    need["attribute"] == attribute
                        && need["namespace"] == namespace
                        && need["population"]
                            .as_str()
                            .is_some_and(|pop| populations.iter().any(|item| item == pop))
                })
                .count()
                == 1,
            "employment binding does not uniquely satisfy a published requirement",
        )?;
    } else {
        require(
            grouped_registration,
            "published employment requirements missing",
        )?;
    }

    let issuers = input
        .get("issuers")
        .and_then(Value::as_array)
        .ok_or("employment issuers missing")?;
    let matching_issuers: Vec<_> = issuers
        .iter()
        .filter(|candidate| {
            candidate["function"] == "employment"
                && candidate["issuer"]["id"].as_str() == Some(issuer_id)
        })
        .collect();
    require(
        matching_issuers.len() == 1,
        "employment issuer is missing or ambiguous",
    )?;
    require(
        !matching_issuers[0]["issuer"]["business_name"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "employment issuer name missing",
    )?;
    require(
        string_array(charter, "may_register")?
            .iter()
            .any(|item| item == attribute),
        "root charter does not authorize this employment attribute",
    )?;

    let registration = one_record(allocation, "SourceAuthorityRegistration")?;
    let authored_registration = binding
        .get("registration")
        .ok_or("authored registration missing")?;
    require(
        registration == authored_registration,
        "registered source differs from frozen input",
    )?;
    require(
        text(registration, "issued_by")? == root_issuer_id,
        "registration issuer chain mismatch",
    )?;
    require(
        text(registration, "issuer")? == root_issuer_id,
        "registration envelope issuer mismatch",
    )?;
    require(
        text(registration, "registered_issuer")? == issuer_id,
        "registered employment issuer mismatch",
    )?;
    require(
        text(registration, "status")? == "in_force",
        "employment registration is not in force",
    )?;
    require(
        registration.get("supersedes") == Some(&Value::Null),
        "employment registration is not prospective",
    )?;
    require(
        text(registration, "owner_system")? == owner_system,
        "employment owner system mismatch",
    )?;
    require(
        text(registration, "collection")? == collection,
        "employment collection mismatch",
    )?;
    require(
        registered_field_path(registration, attribute)? == field_path,
        "employment field path mismatch",
    )?;
    require(
        text(registration, "namespace")? == namespace,
        "employment namespace mismatch",
    )?;
    require(
        text(registration, "normalization")? == normalization,
        "employment normalization mismatch",
    )?;
    require(
        text(registration, "signing_mode")? == signing_mode,
        "employment signing mode mismatch",
    )?;
    let registered_attributes = string_array(registration, "attributes_owned")?;
    if grouped_registration {
        require(
            registered_attributes
                .iter()
                .any(|registered| registered == attribute),
            "grouped registration does not own this attribute",
        )?;
    } else {
        require(
            registered_attributes == [attribute],
            "registration must own exactly this scalar attribute",
        )?;
    }
    require(
        string_array(registration, "key_fields")? == key_fields,
        "employment key fields mismatch",
    )?;
    let authored_fact = one_record(allocation, "EmploymentRecord")?;
    require(
        population_labels(
            registration["populations"]
                .as_array()
                .ok_or("employment registration populations missing")?,
            authored_fact,
        )? == populations,
        "employment populations mismatch",
    )?;
    require(
        value_codes_for(registration, attribute)? == values,
        "employment value vocabulary mismatch",
    )?;
    require(
        if grouped_registration {
            registration["values"][attribute] == binding["values"]
        } else {
            registration["values"] == binding["values"]
        },
        "employment value descriptions differ from registration",
    )?;
    if registration.get("projections").is_some() {
        require(
            string_array(registration, "projections")?.is_empty(),
            "employment registration has an unsupported projection",
        )?;
    }

    let registration_start = instant(
        registration
            .get("effective_from")
            .ok_or("registration start missing")?,
    )?;
    let registration_issued = instant(
        registration
            .get("issued_at")
            .ok_or("registration issue time missing")?,
    )?;
    let registration_effective = instant(
        registration
            .get("effective_at")
            .ok_or("registration effective time missing")?,
    )?;
    let registration_end = end_instant(registration, "ends_at")?;
    require(
        matches_clock(&registration_start, clock_seconds),
        "registration start tick and UTC disagree",
    )?;
    require(
        matches_clock(&registration_issued, clock_seconds),
        "registration issue tick and UTC disagree",
    )?;
    require(
        matches_clock(&registration_effective, clock_seconds),
        "registration effective tick and UTC disagree",
    )?;
    require(
        registration_end
            .as_ref()
            .is_none_or(|end| matches_clock(end, clock_seconds)),
        "registration end tick and UTC disagree",
    )?;
    require(
        registration_issued.tick >= charter_start.tick,
        "registration issued before charter",
    )?;
    require(
        registration_start.tick >= registration_issued.tick,
        "registration starts before issue",
    )?;
    require(
        registration_effective.tick >= registration_start.tick,
        "registration effective time precedes start",
    )?;
    require(
        registration_start.tick >= epoch.tick,
        "registration predates authoring epoch",
    )?;
    require(
        registration_end
            .as_ref()
            .is_none_or(|end| end.tick > registration_start.tick),
        "empty registration interval",
    )?;
    require(
        registration_start.tick <= at_tick,
        "employment registration not yet effective",
    )?;
    require(
        registration_end
            .as_ref()
            .is_none_or(|end| at_tick < end.tick),
        "employment registration expired",
    )?;

    validate_host_source_binding(
        source,
        read,
        input,
        binding,
        allocation,
        &HostSourceBindingContract {
            owner_system,
            collection,
            read_handle_ref,
        },
    )?;
    let registered_paths = if grouped_registration {
        let paths = object(registration, "field_path")?;
        paths
            .as_object()
            .ok_or("grouped registration paths missing")?
            .values()
            .map(|path| {
                path.as_str()
                    .ok_or_else(|| "invalid grouped field path".to_owned())
                    .and_then(pointer)
            })
            .collect::<Result<BTreeSet<_>, _>>()?
    } else {
        BTreeSet::from([pointer(field_path)?])
    };
    validate_issuer_registration(
        source,
        &setup.issuer_registration,
        issuer_id,
        text(registration, "record_id")?,
        namespace,
        &registered_paths,
        &key_fields,
    )?;
    let expected_authority = json!({
        "attribute":attribute,"issuer_id":issuer_id,"registration_id":text(registration, "record_id")?,
        "owner_system":owner_system,"collection":collection,"field_path":field_path,
        "namespace":namespace,"populations":registration["populations"],
        "values":binding["values"],"normalization":normalization,
        "signing_mode":signing_mode,"projections":binding["projections"]
    });
    let authority_entries = allocation["authority_map"]
        .as_array()
        .ok_or("authority map missing")?;
    require(
        authority_entries.len() == 1 && authority_entries[0] == expected_authority,
        "authority map differs from the exact registered binding",
    )?;
    let expected_dictionary = if grouped_registration {
        json!({
            "attribute":attribute,"owner_system":owner_system,"collection":collection,
            "field_path":field_path,"namespace":namespace,
            "registration_id":text(registration, "record_id")?,"key_fields":key_fields,
            "values":binding["values"]
        })
    } else {
        json!({
            "owner_system":owner_system,"collection":collection,"field_path":field_path,
            "namespace":namespace,"registration_id":text(registration, "record_id")?,
            "key_fields":key_fields,"values":binding["values"]
        })
    };
    let dictionary_entries = allocation["field_dictionary"]
        .as_array()
        .ok_or("field dictionary missing")?;
    require(
        dictionary_entries.len() == 1 && dictionary_entries[0] == expected_dictionary,
        "field dictionary differs from the exact registered binding",
    )?;

    validate_fact_input(input, binding, authored_fact)?;
    let record_id = text(authored_fact, "id")?;
    require(
        crate::drivers::valid_id(record_id) || valid_scoped_record_id(record_id),
        "invalid employment business record ID",
    )?;
    let read_rows = read
        .rows
        .iter()
        .filter(|row| row["id"].as_str() == Some(record_id));
    let matching_rows: Vec<_> = read_rows.collect();
    require(
        matching_rows.len() == 1,
        "employment record absent or duplicated in scoped read",
    )?;
    let row = matching_rows[0];
    require(
        row == authored_fact,
        "scoped employment read differs from frozen new record",
    )?;
    validate_source_payload_evidence(read, record_id, row)?;
    validate_employment_record(
        source,
        row,
        registration,
        issuer_id,
        attribute,
        field_path,
        namespace,
        &key_fields,
        &populations,
        &values,
        normalization,
        at_tick,
        clock_seconds,
        registration_start,
        registration_end,
        epoch,
    )?;

    let pointer = pointer(field_path)?;
    let signed = setup.signed_records.get(record_id);
    let origin = issuer_auth::verify_record(
        &setup.issuer_registration,
        source,
        &pointer,
        row,
        signed,
        signing_mode == "required",
    )
    .map_err(|_| "employment issuer origin is not verified")?;
    if signing_mode == "required" && origin.is_none() {
        return Err("required employment issuer signature missing".into());
    }

    let record_start = instant(
        row.get("effective_at")
            .ok_or("employment effective time missing")?,
    )?;
    let record_end = end_instant(row, "ends_at")?;
    let key = source_key_components(row, &key_fields)?;
    let value = row
        .pointer(&pointer)
        .and_then(Value::as_str)
        .ok_or("employment attribute missing")?;
    let value = normalize_value(normalization, value)?;
    Ok(vec![EmploymentFact {
        record_id: record_id.into(),
        issuer_id: issuer_id.into(),
        registration_id: text(registration, "record_id")?.into(),
        source: source.system_id.clone(),
        namespace: namespace.into(),
        key,
        population: row
            .get("population")
            .and_then(Value::as_str)
            .or_else(|| row.get("affiliation").and_then(Value::as_str))
            .ok_or("employment population missing")?
            .into(),
        attribute: attribute.into(),
        value,
        effective_at_tick: record_start.tick,
        ends_at_tick: record_end.map(|end| end.tick),
        issuer_origin: origin.map(|verified| verified.evidence()),
    }])
}

fn verify_frozen_bundle(setup: &TrustedEmploymentSourceSetup) -> Result<(), String> {
    exact_object_keys(
        &setup.allocation,
        &[
            "business_records",
            "host_source_bindings",
            "authority_map",
            "field_dictionary",
        ],
        "allocation bundle has unsupported fields",
    )?;
    require(
        crate::governance::digest(&setup.input) == setup.input_sha256,
        "frozen employment input digest mismatch",
    )?;
    let bundle = json!({
        "business_records": setup.allocation["business_records"],
        "host_source_bindings": setup.allocation["host_source_bindings"],
        "authority_map": setup.allocation["authority_map"],
        "field_dictionary": setup.allocation["field_dictionary"],
    });
    require(
        crate::governance::digest(&bundle) == setup.bundle_sha256,
        "frozen employment bundle digest mismatch",
    )
}

fn grouped_scalar_setups(
    setup: &TrustedEmploymentSourceSetup,
) -> Result<Vec<TrustedEmploymentSourceSetup>, String> {
    let input = &setup.input;
    let allocation = &setup.allocation;
    let bindings = input["bindings"]
        .as_array()
        .ok_or("grouped employment bindings missing")?;
    require(
        (2..=16).contains(&bindings.len()),
        "grouped employment binding count is unsupported",
    )?;
    let registration = one_record(allocation, "SourceAuthorityRegistration")?;
    let authored_row = one_record(allocation, "EmploymentRecord")?;
    let charter = one_record(allocation, "RootAuthorityCharter")?;

    let mut by_attribute = BTreeMap::new();
    let mut attributes = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut common: Option<GroupedBindingScope<'_>> = None;
    for binding in bindings {
        let attribute = text(binding, "attribute")?;
        require(
            attributes.insert(attribute.to_owned()),
            "grouped employment attribute is duplicated",
        )?;
        let field_path = text(binding, "field_path")?;
        let json_pointer = pointer(field_path)?;
        require(
            paths.insert(json_pointer.clone()),
            "grouped employment field path is duplicated",
        )?;
        let identity = GroupedBindingScope {
            issuer_id: text(binding, "issuer_id")?,
            owner_system: text(binding, "owner_system")?,
            collection: text(binding, "collection")?,
            namespace: text(binding, "namespace")?,
            normalization: text(binding, "normalization")?,
            signing_mode: text(binding, "signing_mode")?,
            read_handle_ref: text(binding, "read_handle_ref")?,
            key_fields: string_array(binding, "key_fields")?,
            populations: binding
                .get("populations")
                .cloned()
                .ok_or("grouped employment populations missing")?,
        };
        require(
            identity.normalization == GROUPED_EXACT_TRIMMED
                && value_codes(binding)?
                    .iter()
                    .all(|code| valid_lower_snake_code(code)),
            "grouped employment normalization or code vocabulary unsupported",
        )?;
        if let Some(expected) = &common {
            require(
                expected == &identity,
                "grouped employment bindings disagree on shared issuer scope",
            )?;
        } else {
            common = Some(identity);
        }
        let projection = binding
            .get("projections")
            .and_then(Value::as_array)
            .ok_or("grouped employment projections missing")?;
        require(
            projection.is_empty(),
            "grouped employment projections are unsupported",
        )?;
        by_attribute.insert(attribute.to_owned(), binding);
    }
    let common = common.ok_or("grouped employment scope missing")?;
    let path_map = object(registration, "field_path")?;
    let value_map = object(registration, "values")?;
    let expected_attributes = attributes.clone();
    require(
        string_set(registration, "attributes_owned")? == expected_attributes,
        "grouped registration attributes differ from bindings",
    )?;
    require(
        object_keys(path_map)? == expected_attributes
            && object_keys(value_map)? == expected_attributes,
        "grouped registration maps omit or add attributes",
    )?;
    require(
        string_set(charter, "may_register")? == expected_attributes,
        "grouped charter attributes differ from registration",
    )?;
    require(
        setup.issuer_registration.issuer_id == common.issuer_id
            && setup.issuer_registration.registration_id == text(registration, "record_id")?
            && setup.issuer_registration.key_fields == common.key_fields
            && string_array(registration, "key_fields")? == common.key_fields
            && registration["populations"] == common.populations,
        "grouped host issuer registration differs from business registration",
    )?;

    let mut path_segments = Vec::new();
    for attribute in &attributes {
        let binding = by_attribute[attribute];
        let field_path = text(binding, "field_path")?;
        let registered_path = text(path_map, attribute)?;
        require(
            pointer(registered_path)? == pointer(field_path)?,
            "grouped registration path differs from its binding",
        )?;
        let pointer_segments = json_pointer_segments(&pointer(field_path)?)?;
        path_segments.push(pointer_segments);
        require(
            value_map[attribute] == binding["values"],
            "grouped registration vocabulary differs from its binding",
        )?;
        let labels = population_labels(
            binding["populations"]
                .as_array()
                .ok_or("grouped employment population selectors missing")?,
            authored_row,
        )?;
        require(
            !labels.is_empty(),
            "grouped employment population scope is empty",
        )?;
        let dictionary = allocation["field_dictionary"]
            .as_array()
            .ok_or("grouped field dictionary missing")?;
        let matching_dictionary: Vec<_> = dictionary
            .iter()
            .filter(|entry| entry["attribute"] == attribute.as_str())
            .collect();
        let expected_dictionary = json!({
            "attribute":attribute,"owner_system":common.owner_system,"collection":common.collection,
            "field_path":field_path,"namespace":common.namespace,
            "registration_id":text(registration, "record_id")?,"key_fields":common.key_fields,
            "values":binding["values"]
        });
        require(
            matching_dictionary.len() == 1 && matching_dictionary[0] == &expected_dictionary,
            "grouped field dictionary differs from its exact derived binding",
        )?;
        let authority_map = allocation["authority_map"]
            .as_array()
            .ok_or("grouped authority map missing")?;
        let matching_authority: Vec<_> = authority_map
            .iter()
            .filter(|entry| entry["attribute"] == attribute.as_str())
            .collect();
        let expected_authority = json!({
            "attribute":attribute,"issuer_id":common.issuer_id,
            "registration_id":text(registration, "record_id")?,
            "owner_system":common.owner_system,"collection":common.collection,"field_path":field_path,
            "namespace":common.namespace,"populations":binding["populations"],
            "values":binding["values"],"normalization":common.normalization,
            "signing_mode":common.signing_mode,"projections":binding["projections"]
        });
        require(
            matching_authority.len() == 1 && matching_authority[0] == &expected_authority,
            "grouped authority map differs from its exact derived binding",
        )?;
    }
    for (index, left) in path_segments.iter().enumerate() {
        for right in path_segments.iter().skip(index + 1) {
            require(
                !is_path_prefix(left, right) && !is_path_prefix(right, left),
                "grouped employment field paths overlap",
            )?;
        }
    }
    require(
        paths == setup.issuer_registration.field_paths,
        "grouped host issuer field paths omit or add attributes",
    )?;
    let fields = allocation["field_dictionary"]
        .as_array()
        .ok_or("grouped field dictionary missing")?;
    let authority_map = allocation["authority_map"]
        .as_array()
        .ok_or("grouped authority map missing")?;
    require(
        fields.len() == attributes.len() && authority_map.len() == attributes.len(),
        "grouped derived maps contain omitted or extra attributes",
    )?;
    let host_bindings = allocation["host_source_bindings"]
        .as_array()
        .ok_or("grouped host source binding missing")?;
    require(
        host_bindings.len() == 1
            && string_set(&host_bindings[0], "attributes_owned")? == expected_attributes
            && text(&host_bindings[0], "registration_id")? == text(registration, "record_id")?,
        "grouped host source binding differs from registration",
    )?;
    validate_grouped_fact(input, authored_row)?;

    let mut result = Vec::with_capacity(bindings.len());
    for attribute in attributes {
        let binding = by_attribute[&attribute];
        let labels = population_labels(
            binding["populations"]
                .as_array()
                .ok_or("grouped population selectors missing")?,
            authored_row,
        )?;
        let mut scalar = setup.clone();
        scalar.input["bindings"] = json!([binding]);
        scalar.input["bindings"][0]["populations"] = json!(labels);
        scalar.input["bindings"][0]["registration"] = registration.clone();
        scalar.input["facts"] = json!([authored_row]);
        scalar.allocation["authority_map"] = json!([allocation["authority_map"]
            .as_array()
            .ok_or("grouped authority map missing")?
            .iter()
            .find(|entry| entry["attribute"] == attribute)
            .ok_or("grouped authority map attribute missing")?]);
        scalar.allocation["field_dictionary"] = json!([allocation["field_dictionary"]
            .as_array()
            .ok_or("grouped field dictionary missing")?
            .iter()
            .find(|entry| entry["attribute"] == attribute)
            .ok_or("grouped field dictionary attribute missing")?]);
        scalar.input_sha256 = crate::governance::digest(&scalar.input);
        scalar.bundle_sha256 = crate::governance::digest(&json!({
            "business_records":scalar.allocation["business_records"],
            "host_source_bindings":scalar.allocation["host_source_bindings"],
            "authority_map":scalar.allocation["authority_map"],
            "field_dictionary":scalar.allocation["field_dictionary"],
        }));
        result.push(scalar);
    }
    Ok(result)
}

fn validate_host_source_binding(
    source: &PublicSource,
    read: &PublicSourceRead,
    input: &Value,
    binding: &Value,
    allocation: &Value,
    contract: &HostSourceBindingContract<'_>,
) -> Result<(), String> {
    let owner_system = contract.owner_system;
    let collection = contract.collection;
    let read_handle_ref = contract.read_handle_ref;
    let existing_refs = object(input, "existing_refs")?;
    let authorities = existing_refs
        .get("authorities")
        .and_then(Value::as_array)
        .ok_or("existing authority descriptors missing")?;
    let matches: Vec<_> = authorities
        .iter()
        .filter(|entry| {
            entry["id"] == owner_system
                && entry["kind"] == source.profile
                && entry["path"] == source.path
                && entry["read_handle"] == source.read_handle
        })
        .collect();
    require(
        matches.len() == 1,
        "existing public authority descriptor mismatch",
    )?;
    let sources = existing_refs
        .get("operator_sources")
        .and_then(Value::as_array)
        .ok_or("existing operator source descriptors missing")?;
    let source_matches: Vec<_> = sources
        .iter()
        .filter(|entry| {
            entry["system_id"] == source.system_id
                && entry["partition"] == source.partition
                && entry["collection"] == source.collection
                && entry["path"] == source.path
                && entry["read_handle"] == source.read_handle
        })
        .collect();
    require(
        source_matches.len() == 1,
        "existing public source descriptor mismatch",
    )?;
    require(
        text(binding, "owner_system")? == owner_system,
        "author binding owner mismatch",
    )?;
    require(
        text(binding, "collection")? == collection,
        "author binding collection mismatch",
    )?;
    require(
        text(binding, "read_handle_ref")? == read_handle_ref,
        "author binding read handle mismatch",
    )?;
    let binding_source = one_array_record(&allocation["host_source_bindings"])?;
    let registration = object(binding, "registration")?;
    let expected_binding_source = json!({
        "system_id":source.system_id,"owner_system":owner_system,"partition":source.partition,
        "collection":collection,"path":source.path,"read_handle_ref":read_handle_ref,
        "registration_id":text(registration, "record_id")?,
        "issuer_id":text(binding, "issuer_id")?,"namespace":text(binding, "namespace")?,
        "attributes_owned":registration["attributes_owned"],
        "populations":registration["populations"],"signing_mode":text(binding, "signing_mode")?
    });
    require(
        binding_source == &expected_binding_source
            && source.system_id == owner_system
            && source.collection == collection
            && source.read_handle == read_handle_ref,
        "host source binding differs from the exact registered descriptor",
    )?;

    let refs = read
        .evidence
        .get("scope")
        .ok_or("scoped read evidence missing")?;
    for (name, expected) in [
        ("system", source.system_id.as_str()),
        ("partition", source.partition.as_str()),
        ("profile", source.profile.as_str()),
        ("path", source.path.as_str()),
        ("collection", source.collection.as_str()),
        ("read_handle", source.read_handle.as_str()),
    ] {
        require(
            text(refs, name)? == expected,
            "scoped read evidence mismatch",
        )?;
    }
    require(
        refs["business_date"]
            == source
                .business_date
                .as_deref()
                .map(Value::from)
                .unwrap_or(Value::Null),
        "scoped read business date mismatch",
    )?;
    require(
        read.evidence["readback_verified"] == true,
        "ordinary source readback not verified",
    )?;

    Ok(())
}

fn validate_issuer_registration(
    source: &PublicSource,
    registered: &IssuerRegistration,
    issuer_id: &str,
    registration_id: &str,
    namespace: &str,
    field_paths: &BTreeSet<String>,
    key_fields: &[String],
) -> Result<(), String> {
    require(
        registered.issuer_id == issuer_id,
        "host issuer registration mismatch",
    )?;
    require(
        registered.registration_id == registration_id,
        "host registration ID mismatch",
    )?;
    require(
        registered.system_id == source.system_id,
        "host issuer system mismatch",
    )?;
    require(
        registered.partition == source.partition,
        "host issuer partition mismatch",
    )?;
    require(
        registered.profile == source.profile,
        "host issuer profile mismatch",
    )?;
    require(registered.path == source.path, "host issuer path mismatch")?;
    require(
        registered.collection == source.collection,
        "host issuer collection mismatch",
    )?;
    require(
        registered.read_handle == source.read_handle,
        "host issuer handle mismatch",
    )?;
    require(
        registered.business_date == source.business_date,
        "host issuer business date mismatch",
    )?;
    require(
        registered.source == source.system_id,
        "host issuer source mismatch",
    )?;
    require(
        registered.namespace == namespace,
        "host issuer namespace mismatch",
    )?;
    require(
        registered.key_fields == key_fields,
        "host issuer key fields mismatch",
    )?;
    require(
        &registered.field_paths == field_paths,
        "host issuer field scope mismatch",
    )?;
    Ok(())
}

fn validate_source_payload_evidence(
    read: &PublicSourceRead,
    record_id: &str,
    row: &Value,
) -> Result<(), String> {
    let bindings = read
        .evidence
        .get("source_payload_bindings")
        .and_then(Value::as_array)
        .ok_or("lossless source payload bindings missing")?;
    require(
        bindings.len() == read.rows.len(),
        "lossless source payload binding count mismatch",
    )?;
    let id_digest = crate::governance::digest(&json!(record_id));
    let matched: Vec<_> = bindings
        .iter()
        .filter(|entry| entry["source_id_sha256"].as_str() == Some(&id_digest))
        .collect();
    require(
        matched.len() == 1,
        "source record ID is absent or ambiguous in readback bindings",
    )?;
    let transport_id = text(matched[0], "transport_id")?;
    require(
        crate::drivers::valid_id(transport_id)
            || (read.evidence["profile"] == "jdbc" && valid_scoped_record_id(transport_id)),
        "invalid source transport evidence ID",
    )?;
    require(
        text(matched[0], "payload_sha256")? == crate::governance::digest(row),
        "source payload digest differs from verified readback",
    )
}

fn validate_fact_input(
    input: &Value,
    binding: &Value,
    allocation_fact: &Value,
) -> Result<(), String> {
    let facts = input
        .get("facts")
        .and_then(Value::as_array)
        .ok_or("new employment facts missing")?;
    require(
        facts.len() == 1,
        "only one scalar employment fact is supported",
    )?;
    let fact = &facts[0];
    require(
        text(allocation_fact, "kind")? == "EmploymentRecord",
        "employment record kind mismatch",
    )?;
    require(
        text(allocation_fact, "issuer_id")? == text(binding, "issuer_id")?,
        "employment issuer mismatch",
    )?;
    require(
        text(allocation_fact, "registration_id")?
            == text(object(binding, "registration")?, "record_id")?,
        "employment registration mismatch",
    )?;
    require(
        text(allocation_fact, "source")? == text(binding, "owner_system")?,
        "employment source mismatch",
    )?;
    require(
        text(allocation_fact, "namespace")? == text(binding, "namespace")?,
        "employment namespace mismatch",
    )?;
    require(
        allocation_fact["key"] == fact["key"],
        "employment key differs from author input",
    )?;
    require(
        allocation_fact["attributes"][text(binding, "attribute")?]
            == fact["attributes"][text(binding, "attribute")?],
        "employment value differs from author input",
    )?;
    require(
        match (
            allocation_fact.get("population").and_then(Value::as_str),
            fact.get("population").and_then(Value::as_str),
        ) {
            (Some(left), Some(right)) => left == right,
            (None, None) => true,
            _ => false,
        },
        "employment population differs from author input",
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_employment_record(
    source: &PublicSource,
    row: &Value,
    registration: &Value,
    issuer_id: &str,
    attribute: &str,
    field_path: &str,
    namespace: &str,
    key_fields: &[String],
    populations: &[String],
    values: &BTreeSet<String>,
    normalization: &str,
    at_tick: i64,
    clock_seconds: i64,
    registration_start: Instant,
    registration_end: Option<Instant>,
    epoch: Instant,
) -> Result<(), String> {
    require(
        text(row, "kind")? == "EmploymentRecord",
        "unsupported employment record kind",
    )?;
    require(
        text(row, "issuer_id")? == issuer_id,
        "employment record issuer mismatch",
    )?;
    require(
        text(row, "registration_id")? == text(registration, "record_id")?,
        "employment record registration mismatch",
    )?;
    require(
        text(row, "source")? == source.system_id,
        "employment row owner mismatch",
    )?;
    require(
        text(row, "namespace")? == namespace,
        "employment row namespace mismatch",
    )?;
    let row_population = row
        .get("population")
        .and_then(Value::as_str)
        .or_else(|| row.get("affiliation").and_then(Value::as_str));
    require(
        row_population.is_some_and(|population| populations.iter().any(|item| item == population)),
        "employment population outside registration",
    )?;
    let record_id = text(row, "id")?;
    require(
        crate::drivers::valid_id(record_id) || valid_scoped_record_id(record_id),
        "invalid employment business record ID",
    )?;
    if let Some(separate_record_id) = row.get("record_id") {
        require(
            separate_record_id.as_str() == Some(record_id),
            "employment scoped ID differs from its row ID",
        )?;
    }
    let revision_id = text(row, "revision_id")?;
    require(
        crate::drivers::valid_id(revision_id) || valid_scoped_record_id(revision_id),
        "invalid employment revision ID",
    )?;
    let _key = source_key_components(row, key_fields)?;
    let attrs = row
        .get("attributes")
        .and_then(Value::as_object)
        .ok_or("employment attributes missing")?;
    if registration["field_path"].is_object() {
        let registered_paths = object(registration, "field_path")?;
        let expected: BTreeSet<_> = registered_paths
            .as_object()
            .ok_or("grouped registration paths missing")?
            .values()
            .filter_map(Value::as_str)
            .map(pointer)
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .filter_map(|path| {
                let segments = json_pointer_segments(path).ok()?;
                (segments.len() == 2 && segments[0] == "attributes").then(|| segments[1].clone())
            })
            .collect();
        require(
            attrs.keys().cloned().collect::<BTreeSet<_>>() == expected,
            "employment row has missing or unregistered mapped attributes",
        )?;
    } else {
        require(
            attrs.len() == 1 && attrs.contains_key(attribute),
            "employment row has unregistered attributes",
        )?;
    }
    let value = row
        .pointer(&pointer(field_path)?)
        .and_then(Value::as_str)
        .ok_or("employment field missing")?;
    require(
        values.contains(normalize_value(normalization, value)?.as_str()),
        "employment value outside registered vocabulary",
    )?;
    let issued = instant(
        row.get("issued_at")
            .ok_or("employment issue time missing")?,
    )?;
    let effective = instant(
        row.get("effective_at")
            .ok_or("employment effective time missing")?,
    )?;
    let ends = end_instant(row, "ends_at")?;
    require(
        matches_clock(&issued, clock_seconds),
        "employment issue tick and UTC disagree",
    )?;
    require(
        matches_clock(&effective, clock_seconds),
        "employment effective tick and UTC disagree",
    )?;
    require(
        ends.as_ref()
            .is_none_or(|end| matches_clock(end, clock_seconds)),
        "employment end tick and UTC disagree",
    )?;
    require(
        issued.tick >= epoch.tick,
        "employment record predates authoring epoch",
    )?;
    require(
        issued.tick >= registration_start.tick,
        "employment record issued before registration",
    )?;
    require(
        effective.tick >= issued.tick,
        "employment record effective before issue",
    )?;
    require(
        effective.tick <= at_tick,
        "employment record not yet effective",
    )?;
    require(
        ends.as_ref().is_none_or(|end| at_tick < end.tick),
        "employment record interval expired",
    )?;
    require(
        ends.as_ref().is_none_or(|end| {
            registration_end
                .as_ref()
                .is_none_or(|reg_end| end.tick <= reg_end.tick)
        }),
        "employment record exceeds registration interval",
    )?;
    if let Some(timestamp) = row.get("effective_timestamp").and_then(Value::as_str) {
        require(
            timestamp == effective.utc,
            "employment effective timestamp mismatch",
        )?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Instant {
    tick: i64,
    utc: String,
}

fn instant(value: &Value) -> Result<Instant, String> {
    let tick = value
        .get("tick")
        .and_then(Value::as_i64)
        .ok_or("invalid tick")?;
    let utc = value
        .get("utc")
        .and_then(Value::as_str)
        .ok_or("invalid UTC instant")?;
    require(
        tick >= 0 && utc_seconds(utc).is_some(),
        "invalid UTC instant",
    )?;
    Ok(Instant {
        tick,
        utc: utc.into(),
    })
}

fn end_instant(value: &Value, key: &str) -> Result<Option<Instant>, String> {
    let end = value.get(key).ok_or("validity end missing")?;
    if end.is_null() {
        Ok(None)
    } else {
        instant(end).map(Some)
    }
}

fn utc_seconds(text: &str) -> Option<i64> {
    if text.len() != 20
        || !text.is_ascii()
        || !text.ends_with('Z')
        || text.as_bytes().get(4) != Some(&b'-')
        || text.as_bytes().get(7) != Some(&b'-')
        || text.as_bytes().get(10) != Some(&b'T')
        || text.as_bytes().get(13) != Some(&b':')
        || text.as_bytes().get(16) != Some(&b':')
    {
        return None;
    }
    let part = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day, hour, minute, second) = (
        part(0..4)?,
        part(5..7)?,
        part(8..10)?,
        part(11..13)?,
        part(14..16)?,
        part(17..19)?,
    );
    if !(1..=12).contains(&month)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    let leap = year % 400 == 0 || (year % 4 == 0 && year % 100 != 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day < 1 || day > days_in_month {
        return None;
    }
    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146097 + day_of_era - 719468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

fn pointer(path: &str) -> Result<String, String> {
    if path.starts_with('/') && path.len() > 1 {
        json_pointer_segments(path)?;
        return Ok(path.into());
    }
    let parts: Vec<_> = path.split('.').collect();
    require(
        !parts.is_empty() && parts.iter().all(|part| !part.is_empty()),
        "invalid employment field path",
    )?;
    Ok(format!(
        "/{}",
        parts
            .into_iter()
            .map(|part| part.replace('~', "~0").replace('/', "~1"))
            .collect::<Vec<_>>()
            .join("/")
    ))
}

fn json_pointer_segments(path: &str) -> Result<Vec<String>, String> {
    require(
        path.starts_with('/') && path.len() > 1,
        "invalid JSON field pointer",
    )?;
    let mut result = Vec::new();
    for part in path[1..].split('/') {
        require(!part.is_empty(), "empty JSON field pointer segment")?;
        let mut decoded = String::new();
        let mut chars = part.chars();
        while let Some(ch) = chars.next() {
            if ch == '~' {
                match chars.next() {
                    Some('0') => decoded.push('~'),
                    Some('1') => decoded.push('/'),
                    _ => return Err("invalid JSON field pointer escape".into()),
                }
            } else {
                decoded.push(ch);
            }
        }
        result.push(decoded);
    }
    Ok(result)
}

fn is_path_prefix(left: &[String], right: &[String]) -> bool {
    left.len() < right.len() && right.starts_with(left)
}

fn population_labels(selectors: &[Value], row: &Value) -> Result<Vec<String>, String> {
    require(
        !selectors.is_empty(),
        "employment population scope is empty",
    )?;
    let mut labels = BTreeSet::new();
    for selector in selectors {
        let label = if let Some(label) = selector.as_str() {
            require(
                row["population"].as_str() == Some(label)
                    || row["affiliation"].as_str() == Some(label),
                "employment row does not match registered population",
            )?;
            label.to_owned()
        } else {
            exact_object_keys(
                selector,
                &["affiliation", "subjects"],
                "unsupported employment population selector",
            )?;
            let affiliation = text(selector, "affiliation")?;
            let subjects = selector["subjects"]
                .as_array()
                .ok_or("population subjects missing")?;
            require(
                !subjects.is_empty()
                    && subjects
                        .iter()
                        .all(|subject| subject.as_str().is_some_and(|s| !s.is_empty()))
                    && row["affiliation"].as_str() == Some(affiliation)
                    && subjects
                        .iter()
                        .any(|subject| subject.as_str() == row["person"].as_str()),
                "employment row does not match registered population selector",
            )?;
            affiliation.to_owned()
        };
        require(labels.insert(label), "duplicate employment population")?;
    }
    Ok(labels.into_iter().collect())
}

fn validate_grouped_fact(input: &Value, row: &Value) -> Result<(), String> {
    let facts = input
        .get("facts")
        .and_then(Value::as_array)
        .ok_or("grouped employment facts missing")?;
    require(
        facts.len() == 1,
        "grouped source requires one employment record",
    )?;
    let fact = &facts[0];
    require(
        text(fact, "record_type")? == "EmploymentRecord"
            && text(fact, "subject")? == text(row, "person")?
            && text(fact, "namespace")? == text(row, "namespace")?
            && fact["key"] == row["key"]
            && fact["affiliation"] == row["affiliation"]
            && fact["attributes"] == row["attributes"]
            && fact["interval"]["effective_at"] == row["effective_at"]
            && fact["interval"]["ends_at"] == row["ends_at"]
            && fact["sequence"] == row["sequence"],
        "grouped fact parameters differ from the frozen source row",
    )
}

fn value_codes(value: &Value) -> Result<BTreeSet<String>, String> {
    let values = value
        .get("values")
        .and_then(Value::as_array)
        .ok_or("scalar employment vocabulary required")?;
    let mut codes = BTreeSet::new();
    for item in values {
        exact_object_keys(
            item,
            &["code", "meaning"],
            "unsupported employment value field",
        )?;
        let code = text(item, "code")?;
        text(item, "meaning")?;
        require(
            !code.is_empty() && codes.insert(code.to_owned()),
            "invalid or duplicate employment value",
        )?;
    }
    require(!codes.is_empty(), "employment vocabulary is empty")?;
    Ok(codes)
}

fn value_codes_for(value: &Value, attribute: &str) -> Result<BTreeSet<String>, String> {
    if value["values"].is_object() {
        let values = value["values"]
            .get(attribute)
            .ok_or("registered attribute vocabulary missing")?;
        value_codes(&json!({"values":values}))
    } else {
        value_codes(value)
    }
}

fn registered_field_path<'a>(registration: &'a Value, attribute: &str) -> Result<&'a str, String> {
    match registration.get("field_path") {
        Some(Value::String(path)) => Ok(path),
        Some(Value::Object(paths)) => paths
            .get(attribute)
            .and_then(Value::as_str)
            .ok_or_else(|| "registered attribute path missing".to_owned()),
        _ => Err("registered attribute path missing".into()),
    }
}

fn normalize_value(normalization: &str, value: &str) -> Result<String, String> {
    let normalized = match normalization {
        "exact" => value,
        GROUPED_EXACT_TRIMMED => value.trim(),
        _ => return Err("unsupported employment normalization".into()),
    };
    require(
        !normalized.is_empty()
            && (normalization != GROUPED_EXACT_TRIMMED || valid_lower_snake_code(normalized)),
        "invalid normalized employment value",
    )?;
    Ok(normalized.to_owned())
}

fn valid_lower_snake_code(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_lowercase()
        && (bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
        && !value.contains("__")
}

fn one_record<'a>(allocation: &'a Value, kind: &str) -> Result<&'a Value, String> {
    let records = allocation
        .get("business_records")
        .and_then(Value::as_array)
        .ok_or("business records missing")?;
    let matched: Vec<_> = records
        .iter()
        .filter(|record| record["kind"] == kind)
        .collect();
    require(matched.len() == 1, "business record missing or ambiguous")?;
    Ok(matched[0])
}

fn one_array_record(records: &Value) -> Result<&Value, String> {
    let records = records.as_array().ok_or("host source bindings missing")?;
    require(
        records.len() == 1,
        "only one host source binding is supported",
    )?;
    Ok(&records[0])
}

fn object<'a>(value: &'a Value, key: &str) -> Result<&'a Value, String> {
    value
        .get(key)
        .filter(|item| item.is_object())
        .ok_or_else(|| format!("{key} object missing"))
}

fn exact_object_keys(value: &Value, keys: &[&str], reason: &str) -> Result<(), String> {
    let object = value.as_object().ok_or("expected object")?;
    let actual: BTreeSet<_> = object.keys().map(String::as_str).collect();
    let expected: BTreeSet<_> = keys.iter().copied().collect();
    require(actual == expected, reason)
}

fn object_keys(value: &Value) -> Result<BTreeSet<String>, String> {
    value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .ok_or_else(|| "expected object map".to_owned())
}

fn string_set(value: &Value, key: &str) -> Result<BTreeSet<String>, String> {
    let array = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{key} list missing"))?;
    let mut values = BTreeSet::new();
    for item in array {
        let text = item
            .as_str()
            .filter(|text| !text.is_empty())
            .ok_or_else(|| format!("invalid {key} member"))?;
        require(values.insert(text.to_owned()), "duplicate scope member")?;
    }
    Ok(values)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|item| !item.is_empty())
        .ok_or_else(|| format!("{key} text missing"))
}

pub(crate) fn source_key_components(
    row: &Value,
    key_fields: &[String],
) -> Result<Vec<String>, String> {
    require(
        !key_fields.is_empty(),
        "registered employment key fields missing",
    )?;
    match row.get("key") {
        Some(Value::Array(values)) if values.len() == key_fields.len() => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| "employment key member invalid".to_owned())
            })
            .collect(),
        Some(Value::String(value)) if key_fields.len() == 1 && !value.is_empty() => {
            Ok(vec![value.clone()])
        }
        Some(Value::String(value))
            if key_fields == ["namespace", "key"]
                && !value.is_empty()
                && row["namespace"]
                    .as_str()
                    .is_some_and(|namespace| !namespace.is_empty()) =>
        {
            Ok(vec![
                row["namespace"].as_str().unwrap().to_owned(),
                value.clone(),
            ])
        }
        _ => Err("employment key shape differs from registered fields".into()),
    }
}

fn string_array(value: &Value, key: &str) -> Result<Vec<String>, String> {
    let array = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{key} list missing"))?;
    let mut out = Vec::with_capacity(array.len());
    for item in array {
        out.push(
            item.as_str()
                .filter(|item| !item.is_empty())
                .ok_or_else(|| format!("invalid {key} member"))?
                .to_owned(),
        );
    }
    Ok(out)
}

fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(reason.into()) }
}

fn matches_clock(value: &Instant, clock_seconds: i64) -> bool {
    let Some(offset) = value.tick.checked_mul(60) else {
        return false;
    };
    let Some(expected) = clock_seconds.checked_add(offset) else {
        return false;
    };
    utc_seconds(&value.utc) == Some(expected)
}
