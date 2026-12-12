//! Public, prospectively enrolled Orchard and Lattice business facts.
//!
//! Each collection is read through its own ordinary scoped connector binding. The
//! frozen source design selects the facts; a versioned local host enrollment pins
//! the fictional issuers and read scopes; detached signatures bind every source
//! row to its registration and exact connector readback.

use crate::{
    companies::{DevCompany, PublicSource, public_sources},
    drivers::{
        PublicSourceRead,
        issuer_auth::{self, SignedSourcePayload},
    },
    governance::{EmploymentAuthorityOutcome, EmploymentFact},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const DOMAIN: &str = "identitybench.v6.orchard-lattice-business-source-origin.v1";
const TRANSPORT_FIELD: &str = "__ib_v6_business_source_origin_v1";
const SOURCE_DESIGN_SHA256: &str =
    "a19adaa568c8dcaa117373176f0da8758e95c366cbe80a3b5a8d69bab1170b24";
const SOURCE_ORIGIN: &str =
    include_str!("../../../../examples/v6/dev/orchard-lattice-business-source-origin.json");
const SOURCE_ORIGIN_SHA256: &str =
    "35ff631cdbcbadf85d7f9d53a7a37ed3305b4577d03c155d2601874b4dc74715";
const SOURCE_REVISION: &str = "orchard-lattice-business-source/1";
pub const PUBLIC_SCOPE_REGISTRY_RESOURCE: &str = "business/source-scopes";

#[derive(Clone, Debug)]
pub struct WorkbenchSourceBinding {
    pub id: String,
    pub source: PublicSource,
    pub business_source: bool,
}

/// Compose independently verified scoped-source catalogs at the workbench edge.
/// Each subsystem owns its own publication and authentication rules; this hook only
/// validates unique binding IDs and that aliases match the declared host scope.
pub fn chain_workbench_source_bindings(
    company: &DevCompany,
    base: Vec<WorkbenchSourceBinding>,
    extensions: impl IntoIterator<Item = Result<Vec<WorkbenchSourceBinding>, String>>,
) -> Result<Vec<WorkbenchSourceBinding>, String> {
    let mut bindings = base;
    for extension in extensions {
        bindings.extend(extension?);
    }
    let mut ids = BTreeSet::new();
    for binding in &bindings {
        let safe_token = |value: &str| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        };
        let safe_collection = |value: &str| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_./[]".contains(&byte))
                && !value.starts_with('/')
                && !value.ends_with('/')
                && !value.contains("//")
                && !value
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
        };
        let source = &binding.source;
        require(
            safe_token(&binding.id),
            "invalid workbench source binding ID",
        )?;
        require(
            ids.insert(binding.id.as_str()),
            "workbench source binding ID collision",
        )?;
        require(
            safe_token(&source.system_id)
                && safe_token(&source.partition)
                && safe_collection(&source.collection)
                && safe_token(&source.read_handle)
                && source.path.starts_with('/')
                && !source.path.starts_with("//")
                && !source.path.contains(['?', '#', '%', '\\', '\r', '\n'])
                && !source
                    .path
                    .split('/')
                    .any(|part| part == "." || part == "..")
                && (source.profile == "jdbc"
                    || crate::drivers::profile_from_name(&source.profile).is_ok()),
            "invalid workbench source scope",
        )?;
        if binding.id != source.system_id {
            let authority = company.topology["authorities"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|authority| authority["id"] == binding.id)
                .ok_or("workbench source alias has no declared host scope")?;
            require(
                authority["kind"] == source.profile
                    && authority["path"] == source.path
                    && authority["read_handle"] == source.read_handle
                    && authority["partition"] == source.partition
                    && authority["collection"] == source.collection
                    && authority["owner_system"] == source.system_id,
                "workbench source alias differs from its declared host scope",
            )?;
        }
    }
    Ok(bindings)
}

/// Chain read hooks from independent source subsystems. At most one subsystem may
/// claim a binding, so a later extension cannot silently shadow an earlier one.
pub fn chain_workbench_source_reads(
    extensions: impl IntoIterator<Item = Result<Option<PublicSourceRead>, String>>,
) -> Result<Option<PublicSourceRead>, String> {
    let mut found = None;
    for extension in extensions {
        if let Some(read) = extension? {
            require(
                found.is_none(),
                "multiple scoped-source readers claimed one binding",
            )?;
            found = Some(read);
        }
    }
    Ok(found)
}

#[derive(Clone, Debug)]
struct TransportOrigin {
    transport_id: String,
    source_id: String,
    payload: Value,
    wire_row: Value,
}

fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(reason.into()) }
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing business source field {key}"))
}

fn origin_asset() -> Result<Value, String> {
    require(
        sha256(SOURCE_ORIGIN.as_bytes()) == SOURCE_ORIGIN_SHA256,
        "Orchard/Lattice source-origin asset digest mismatch",
    )?;
    let asset: Value = serde_json::from_str(SOURCE_ORIGIN)
        .map_err(|_| "Orchard/Lattice source-origin asset is invalid")?;
    require(
        asset["schema"] == "identitybench.v6.orchard-lattice-business-source-origin.v1",
        "unsupported Orchard/Lattice source-origin schema",
    )?;
    require(
        asset["source_design_sha256"] == SOURCE_DESIGN_SHA256
            && asset["source_revision"] == SOURCE_REVISION,
        "Orchard/Lattice source design or revision mismatch",
    )?;
    Ok(asset)
}

fn company_asset<'a>(company: &DevCompany, asset: &'a Value) -> Result<&'a Value, String> {
    require(
        matches!(company.id.as_str(), "orchard" | "lattice"),
        "company has no Orchard/Lattice business publication",
    )?;
    let block = asset["companies"]
        .get(&company.id)
        .ok_or("business source company missing")?;
    require(
        block["company"] == company.id && block["source_revision"] == SOURCE_REVISION,
        "business source company or revision mismatch",
    )?;
    let publication = &company.topology["business_source_publication"];
    require(
        publication["schema"] == "identitybench.v6.orchard-lattice-business-source-publication.v1"
            && publication["revision"] == SOURCE_REVISION
            && publication["source_design_sha256"] == SOURCE_DESIGN_SHA256
            && publication["source_origin_asset_sha256"] == SOURCE_ORIGIN_SHA256
            && publication["root_issuer_id"] == block["issuer_id"],
        "company business source publication does not match the pinned asset",
    )?;
    let scopes = block["host_root_registration"]["scopes"]
        .as_array()
        .ok_or("business host scopes missing")?;
    require(
        publication["scopes"] == Value::Array(scopes.clone()),
        "company business source scopes differ from host enrollment",
    )?;
    require(
        block["host_root_registration"]["source_design_sha256"] == SOURCE_DESIGN_SHA256
            && block["host_root_registration"]["source_revision"] == SOURCE_REVISION
            && block["host_root_registration"]["issuer_id"] == block["issuer_id"],
        "business root enrollment is not pinned to the frozen design",
    )?;

    let authorities = company.topology["authorities"]
        .as_array()
        .ok_or("company authority inventory missing")?;
    let workforce = authorities
        .iter()
        .filter(|a| a["id"] == "workforce")
        .collect::<Vec<_>>();
    require(
        workforce.len() == 1,
        "published Workforce descriptor missing or ambiguous",
    )?;
    let workforce_scope = scopes
        .iter()
        .find(|scope| scope["collection"] == "workforce")
        .ok_or("Workforce source scope missing")?;
    require(
        workforce_scope["source_alias"] == "workforce"
            && workforce_scope["owner_system"] == "workforce"
            && workforce[0]["kind"] == workforce_scope["profile"]
            && workforce[0]["path"] == workforce_scope["path"]
            && workforce[0]["read_handle"] == workforce_scope["read_handle_ref"],
        "published Workforce source descriptor changed",
    )?;
    let mut aliases = BTreeSet::new();
    for scope in scopes
        .iter()
        .filter(|scope| scope["collection"] != "workforce")
    {
        let alias = text(scope, "source_alias")?;
        require(
            aliases.insert(alias.to_owned()),
            "business source alias is not unique",
        )?;
        let entry = authorities
            .iter()
            .filter(|a| a["id"] == alias)
            .collect::<Vec<_>>();
        require(
            entry.len() == 1,
            "versioned business collection descriptor missing or ambiguous",
        )?;
        let descriptor = entry[0];
        require(
            descriptor["kind"] == scope["profile"]
                && descriptor["path"] == scope["path"]
                && descriptor["read_handle"] == scope["read_handle_ref"]
                && descriptor["partition"] == scope["partition"]
                && descriptor["collection"] == scope["collection"]
                && descriptor["owner_system"] == scope["owner_system"]
                && descriptor["source_registration_id"].is_string(),
            "versioned business collection descriptor differs from its frozen scope",
        )?;
    }
    Ok(block)
}

/// Whether this public company publishes the pinned, host-enrolled business source that
/// `read_public_employment_with_assignment` authenticates. Operator-owned source packs
/// never inherit it.
pub fn assignment_source_published(company: &DevCompany) -> bool {
    company.operator_sources.is_none()
        && origin_asset().is_ok_and(|asset| company_asset(company, &asset).is_ok())
}

fn scope(block: &Value, company: &DevCompany, binding_id: &str) -> Result<Value, String> {
    let scopes = block["host_root_registration"]["scopes"]
        .as_array()
        .ok_or("business host scopes missing")?;
    let matches = scopes
        .iter()
        .filter(|s| s["source_alias"] == binding_id)
        .collect::<Vec<_>>();
    require(
        matches.len() == 1,
        "business source scope missing or ambiguous",
    )?;
    let result = matches[0].clone();
    require(
        result["company"] == company.id
            && result["source_design_record_sha256"] == SOURCE_DESIGN_SHA256
            && result["owner_system"] == "workforce",
        "business source scope is not an authored workforce collection",
    )?;
    Ok(result)
}

/// Return every ordinary Dev source plus the exact versioned collection bindings.
/// The general replay inventory stays unchanged; these additions are workbench-only.
pub fn workbench_sources(company: &DevCompany) -> Result<Vec<WorkbenchSourceBinding>, String> {
    let mut bindings: Vec<_> = public_sources(company)
        .into_iter()
        .map(|source| WorkbenchSourceBinding {
            id: source.system_id.clone(),
            source,
            business_source: false,
        })
        .collect();
    if company.operator_sources.is_some() || !matches!(company.id.as_str(), "orchard" | "lattice") {
        return chain_workbench_source_bindings(company, bindings, std::iter::empty());
    }
    let asset = origin_asset()?;
    let block = company_asset(company, &asset)?;
    let scopes = block["host_root_registration"]["scopes"]
        .as_array()
        .ok_or("business host scopes missing")?;
    let workforce_scope = scope(block, company, "workforce")?;
    let workforce = bindings
        .iter_mut()
        .find(|binding| binding.id == "workforce")
        .ok_or("ordinary Workforce source missing")?;
    check_source_scope(&workforce.source, &workforce_scope)?;
    let workforce_rows = block["collections"]["workforce"]
        .as_array()
        .ok_or("authored employment collection missing")?;
    for envelope in workforce_rows {
        let row = envelope
            .get("record")
            .cloned()
            .ok_or("authored employment record missing")?;
        let id = text(&row, "id")?;
        require(
            !workforce
                .source
                .rows
                .iter()
                .any(|existing| existing["id"] == id),
            "authored employment ID collides with published Workforce data",
        )?;
        workforce.source.rows.push(row);
    }
    workforce.business_source = true;

    let mut scoped_extensions = Vec::new();
    for source_scope in scopes.iter().filter(|s| s["collection"] != "workforce") {
        let binding_id = text(source_scope, "source_alias")?.to_owned();
        let collection = text(source_scope, "collection")?;
        let records = block["collections"]
            .get(collection)
            .and_then(Value::as_array)
            .ok_or("published business collection missing")?;
        let rows = records
            .iter()
            .map(|envelope| {
                envelope
                    .get("record")
                    .cloned()
                    .ok_or("published business record missing")
            })
            .collect::<Result<Vec<_>, _>>()?;
        scoped_extensions.push(WorkbenchSourceBinding {
            id: binding_id,
            source: PublicSource {
                system_id: text(source_scope, "owner_system")?.into(),
                partition: text(source_scope, "partition")?.into(),
                profile: text(source_scope, "profile")?.into(),
                path: text(source_scope, "path")?.into(),
                collection: collection.into(),
                rows,
                read_handle: text(source_scope, "read_handle_ref")?.into(),
                business_date: None,
            },
            business_source: true,
        });
    }
    chain_workbench_source_bindings(company, bindings, std::iter::once(Ok(scoped_extensions)))
}

/// Build a compact candidate-visible source contract while keeping the signed host
/// topology untouched. Common scope facts are declared once and each source schema
/// points to its exact registry entry.
pub(crate) fn public_scope_presentation(
    company: &DevCompany,
) -> Result<Option<(Value, Value)>, String> {
    if company.operator_sources.is_some() || !matches!(company.id.as_str(), "orchard" | "lattice") {
        return Ok(None);
    }
    let asset = origin_asset()?;
    company_asset(company, &asset)?;
    let publication = &company.topology["business_source_publication"];
    let scopes = publication["scopes"]
        .as_array()
        .ok_or("business publication scopes missing")?;
    let authorities = company.topology["authorities"]
        .as_array()
        .ok_or("business source authorities missing")?;
    if scopes.is_empty() {
        return Err("business source scope registry is empty".into());
    }

    let first_scope = scopes[0]
        .as_object()
        .ok_or("business source scope is not an object")?;
    let mut scope_defaults = serde_json::Map::new();
    for (key, value) in first_scope {
        if scopes.iter().all(|scope| scope.get(key) == Some(value)) {
            scope_defaults.insert(key.clone(), value.clone());
        }
    }
    let mut scope_identity_map = serde_json::Map::new();
    for (field, target) in [
        ("company", "registry.company"),
        ("issuer_id", "identity_ref.root_issuer_id"),
        ("root_issuer_id", "identity_ref.root_issuer_id"),
        (
            "source_design_record_sha256",
            "identity_ref.source_design_sha256",
        ),
    ] {
        let expected = match field {
            "company" => json!(company.id),
            "issuer_id" | "root_issuer_id" => publication["root_issuer_id"].clone(),
            "source_design_record_sha256" => publication["source_design_sha256"].clone(),
            _ => Value::Null,
        };
        if scope_defaults.get(field) == Some(&expected) {
            scope_defaults.remove(field);
            scope_identity_map.insert(field.into(), json!(target));
        }
    }
    let mut scope_dictionary = BTreeMap::<String, String>::new();
    let mut scope_entries = Vec::with_capacity(scopes.len());
    let mut authority_texts = BTreeMap::<String, String>::new();
    for scope in scopes {
        let alias = text(scope, "source_alias")?;
        let matches: Vec<_> = authorities
            .iter()
            .filter(|authority| authority["id"] == alias)
            .collect();
        require(
            matches.len() == 1,
            "business source alias has no unique host authority",
        )?;
        let authority = matches[0];
        require(
            authority["kind"] == scope["profile"]
                && authority["path"] == scope["path"]
                && authority["read_handle"] == scope["read_handle_ref"]
                && (authority.get("partition").is_none()
                    || authority["partition"] == scope["partition"])
                && (authority.get("collection").is_none()
                    || authority["collection"] == scope["collection"])
                && (authority.get("owner_system").is_none()
                    || authority["owner_system"] == scope["owner_system"]),
            "business source authority differs from its registered scope",
        )?;
        let authority_text = text(authority, "authority")?.to_owned();
        let authority_ref = match authority_texts
            .iter()
            .find(|(_, value)| **value == authority_text)
        {
            Some((reference, _)) => reference.clone(),
            None => {
                let reference = format!("a{}", authority_texts.len() + 1);
                authority_texts.insert(reference.clone(), authority_text);
                reference
            }
        };
        let mut entry = scope
            .as_object()
            .ok_or("business source scope is not an object")?
            .clone();
        for key in scope_defaults.keys().chain(scope_identity_map.keys()) {
            entry.remove(key);
        }
        let basis = entry
            .remove("basis")
            .and_then(|value| value.as_str().map(str::to_owned));
        if let Some(basis) = basis {
            let reference = match scope_dictionary.iter().find(|(_, value)| **value == basis) {
                Some((reference, _)) => reference.clone(),
                None => {
                    let reference = format!("b{}", scope_dictionary.len() + 1);
                    scope_dictionary.insert(reference.clone(), basis);
                    reference
                }
            };
            entry.insert("basis".into(), json!(reference));
        }
        entry.insert("authority".into(), json!(authority_ref));
        if let Some(source_registration_id) = authority.get("source_registration_id") {
            entry.insert(
                "source_registration_id".into(),
                source_registration_id.clone(),
            );
        }
        scope_entries.push(Value::Object(entry));
    }

    let scope_ref = |index: usize| format!("{PUBLIC_SCOPE_REGISTRY_RESOURCE}#/scopes/{index}");
    let mut compact_topology = company.topology.clone();
    let mut compact_publication = publication.clone();
    compact_publication
        .as_object_mut()
        .ok_or("business source publication is not an object")?
        .remove("scopes");
    compact_publication["scope_registry_ref"] = json!(PUBLIC_SCOPE_REGISTRY_RESOURCE);
    compact_topology["business_source_publication"] = compact_publication;

    let mut compact_authorities = Vec::new();
    for authority in authorities {
        if let Some(index) = scopes
            .iter()
            .position(|scope| scope["source_alias"] == authority["id"])
        {
            compact_authorities.push(json!({
                "id":authority["id"],
                "scope_ref":scope_ref(index)
            }));
        } else {
            compact_authorities.push(authority.clone());
        }
    }
    compact_topology["authorities"] = json!(compact_authorities);

    let registry = json!({
        "schema":"identitybench.v6.public-business-source-scope-registry.v1",
        "company":company.id,
        "publication_ref":"company/topology#/business_source_publication",
        "defaults":scope_defaults,
        "identity_ref":"company/topology#/business_source_publication",
        "identity_fields":scope_identity_map,
        "basis_text":scope_dictionary,
        "authority_text":authority_texts,
        "authority_map":{"kind":"profile","path":"path",
            "read_handle":"read_handle_ref","partition":"partition",
            "collection":"collection","owner_system":"owner_system"},
        "usage":"Query each alias collection normally; scopes inherit defaults and identity fields. Basis and authority point into text maps.",
        "scopes":scope_entries
    });
    Ok(Some((compact_topology, registry)))
}

fn check_source_scope(source: &PublicSource, scope: &Value) -> Result<(), String> {
    require(
        source.system_id == scope["owner_system"]
            && source.partition == scope["partition"]
            && source.profile == scope["profile"]
            && source.path == scope["path"]
            && source.collection == scope["collection"]
            && source.read_handle == scope["read_handle_ref"],
        "ordinary source binding does not match the frozen business read scope",
    )
}

fn signed_scope(
    company: &DevCompany,
    source_scope: &Value,
    envelope: &Value,
) -> Result<Value, String> {
    Ok(json!({
        "company":company.id,
        "source_design_sha256":SOURCE_DESIGN_SHA256,
        "source_revision":SOURCE_REVISION,
        "source_scope":source_scope,
        "record_type":text(envelope,"record_type")?,
        "registration_id":text(envelope,"registration_id")?,
        "issuer_id":text(envelope,"issuer_id")?
    }))
}

fn verify_root_authority_asset(company: &DevCompany, block: &Value) -> Result<Vec<Value>, String> {
    let root_registration = &block["host_root_registration"];
    let root_public_key = text(root_registration, "public_key_hex")?;
    let scopes = root_registration["scopes"]
        .as_array()
        .ok_or("business host scopes missing")?;
    let mut proofs = Vec::new();
    for collection in ["authority_charters", "source_registrations"] {
        let source_scope = scopes
            .iter()
            .find(|scope| scope["collection"] == collection)
            .ok_or("root authority collection scope missing")?;
        let records = block["collections"]
            .get(collection)
            .and_then(Value::as_array)
            .ok_or("root authority source records missing")?;
        require(
            !records.is_empty(),
            "root authority source records are empty",
        )?;
        for envelope in records {
            require(
                matches!(
                    envelope["record_type"].as_str(),
                    Some(
                        "root_authority_charter"
                            | "source_registration"
                            | "host_issuer_key_registration"
                    )
                ),
                "non-root record appeared in the root authority collection",
            )?;
            let expected_scope = signed_scope(company, source_scope, envelope)?;
            require(
                envelope["detached_signature"]["scope"] == expected_scope,
                "root authority signature scope mismatch",
            )?;
            require(
                envelope["issuer_id"] == block["issuer_id"],
                "root authority record issuer mismatch",
            )?;
            let record = &envelope["record"];
            let signed = SignedSourcePayload {
                payload: record.clone(),
                signature_hex: text(&envelope["detached_signature"], "signature_hex")?.into(),
            };
            let proof = issuer_auth::verify_scoped_record(
                DOMAIN,
                &expected_scope,
                root_public_key,
                &signed,
                record,
            )?;
            proofs.push(json!({"record_id":record.get("id").or_else(||record.get("record_id")).or_else(||record.get("revision_id")),"record_type":envelope["record_type"],"proof":proof.evidence()}));
        }
    }
    require(
        proofs.len() == 5,
        "pinned root authority signature set is incomplete",
    )?;
    Ok(proofs)
}

fn transport(source: &PublicSource) -> Result<(PublicSource, Vec<TransportOrigin>), String> {
    let mut wire = source.clone();
    let mut origins = Vec::new();
    let mut transport_ids = BTreeSet::new();
    for row in &source.rows {
        require(row.is_object(), "business source row is not an object")?;
        require(
            !row.as_object()
                .is_some_and(|object| object.contains_key(TRANSPORT_FIELD)),
            "business source row uses reserved transport field",
        )?;
        let source_id = text(row, "id")?;
        if crate::drivers::valid_id(source_id) {
            continue;
        }
        let transport_id = format!(
            "ib-bsrc-{}",
            crate::governance::digest(&json!({
                "system":source.system_id,"partition":source.partition,"path":source.path,
                "collection":source.collection,"read_handle":source.read_handle,"source_id":source_id,"payload":row
            }))
        );
        require(
            crate::drivers::valid_id(&transport_id) && transport_ids.insert(transport_id.clone()),
            "business source transport ID collision",
        )?;
        let envelope =
            json!({"id":transport_id,(TRANSPORT_FIELD):{"source_id":source_id,"payload":row}});
        origins.push(TransportOrigin {
            transport_id,
            source_id: source_id.into(),
            payload: row.clone(),
            wire_row: envelope,
        });
    }
    // Keep ordinary rows in place while replacing only the path-bearing authored IDs.
    let mut origin_iter = origins.iter();
    for (index, row) in source.rows.iter().enumerate() {
        if !crate::drivers::valid_id(text(row, "id")?) {
            let origin = origin_iter
                .next()
                .ok_or("business source transport origin missing")?;
            wire.rows[index] = origin.wire_row.clone();
        }
    }
    Ok((wire, origins))
}

fn restore(
    read_rows: &[Value],
    origins: &[TransportOrigin],
    source_len: usize,
) -> Result<Vec<Value>, String> {
    require(
        read_rows.len() == source_len,
        "business source readback row count mismatch",
    )?;
    let by_id: BTreeMap<_, _> = origins
        .iter()
        .map(|origin| (origin.transport_id.as_str(), origin))
        .collect();
    let mut seen = BTreeSet::new();
    let mut rows = Vec::with_capacity(read_rows.len());
    for row in read_rows {
        let id = text(row, "id")?;
        if let Some(origin) = by_id.get(id) {
            require(
                seen.insert(id.to_owned()) && row == &origin.wire_row,
                "business source transport readback differs from its source row",
            )?;
            let envelope = &row[TRANSPORT_FIELD];
            require(
                envelope.as_object().is_some_and(|m| m.len() == 2)
                    && envelope["source_id"] == origin.source_id
                    && envelope["payload"] == origin.payload,
                "business source transport envelope mismatch",
            )?;
            rows.push(origin.payload.clone());
        } else {
            rows.push(row.clone());
        }
    }
    require(
        seen.len() == origins.len(),
        "business source transport row missing",
    )?;
    Ok(rows)
}

fn verify_collection(
    company: &DevCompany,
    block: &Value,
    binding: &WorkbenchSourceBinding,
    rows: &[Value],
    source_scope: &Value,
) -> Result<Value, String> {
    let collection = text(source_scope, "collection")?;
    let published = block["collections"]
        .get(collection)
        .and_then(Value::as_array)
        .ok_or("business source collection missing")?;
    let root_registration = &block["host_root_registration"];
    let root_public_key = text(root_registration, "public_key_hex")?;
    let source_reg_scope = block["host_root_registration"]["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["collection"] == "source_registrations")
        .ok_or("source registration collection scope missing")?;
    let registration_envelopes = block["collections"]["source_registrations"]
        .as_array()
        .ok_or("source registrations missing")?;
    require(
        collection == "workforce" || rows.len() == published.len(),
        "business collection read contains unregistered rows",
    )?;
    let root_authority_proofs = verify_root_authority_asset(company, block)?;
    let key_registration = registration_envelopes
        .iter()
        .find(|item| item["record_type"] == "host_issuer_key_registration")
        .ok_or("host source issuer key registration missing")?;
    let key_registration_scope = signed_scope(company, source_reg_scope, key_registration)?;
    require(
        key_registration["detached_signature"]["scope"] == key_registration_scope,
        "source issuer key registration scope mismatch",
    )?;
    let key_registration_payload = key_registration["record"].clone();
    let key_signed = SignedSourcePayload {
        payload: key_registration_payload.clone(),
        signature_hex: text(&key_registration["detached_signature"], "signature_hex")?.into(),
    };
    let key_proof = issuer_auth::verify_scoped_record(
        DOMAIN,
        &key_registration_scope,
        root_public_key,
        &key_signed,
        &key_registration_payload,
    )?;
    require(
        key_registration_payload["issuer_id"] == block["issuer_id"]
            && key_registration_payload["registered_issuer"] == block["issuer_id"]
            && key_registration_payload["source_design_sha256"] == SOURCE_DESIGN_SHA256
            && key_registration_payload["source_revision"] == SOURCE_REVISION
            && key_registration_payload["public_key_hex"] == block["source_issuer_public_key_hex"],
        "host source issuer enrollment differs from the pinned publication",
    )?;
    let source_public_key = text(&key_registration_payload, "public_key_hex")?;

    let mut verified = Vec::new();
    let mut root_count = 0usize;
    let mut issuer_count = 0usize;
    for item in published {
        let record = item
            .get("record")
            .ok_or("business source record body missing")?;
        let record_id = text(record, "id")?;
        let actual = rows
            .iter()
            .filter(|row| row["id"] == record_id)
            .collect::<Vec<_>>();
        require(
            actual.len() == 1 && actual[0] == record,
            "ordinary source readback differs from the enrolled business record",
        )?;
        let expected_scope = signed_scope(company, source_scope, item)?;
        require(
            item["detached_signature"]["scope"] == expected_scope,
            "business source detached signature is scoped to another collection",
        )?;
        let registration_id = text(item, "registration_id")?;
        let issuer_id = text(item, "issuer_id")?;
        let is_root_record = matches!(
            item["record_type"].as_str(),
            Some("root_authority_charter" | "source_registration" | "host_issuer_key_registration")
        );
        let key = if is_root_record {
            root_count += 1;
            root_public_key
        } else {
            issuer_count += 1;
            source_public_key
        };
        require(
            issuer_id == text(block, "issuer_id")? && !registration_id.is_empty(),
            "business record issuer or registration mismatch",
        )?;
        let signed = SignedSourcePayload {
            payload: record.clone(),
            signature_hex: text(&item["detached_signature"], "signature_hex")?.into(),
        };
        let proof =
            issuer_auth::verify_scoped_record(DOMAIN, &expected_scope, key, &signed, actual[0])?;
        verified.push(json!({"record_id":record_id,"record_type":item["record_type"],"issuer_id":issuer_id,"registration_id":registration_id,"proof":proof.evidence()}));
    }

    // The company's published registrations must themselves be present, signed by the root,
    // and must own each fact in its actual physical collection.
    let registrations = registration_envelopes
        .iter()
        .filter(|item| item["record_type"] == "source_registration")
        .collect::<Vec<_>>();
    require(
        registrations.len() == 3,
        "business source registration set is incomplete",
    )?;
    for item in registrations {
        let registration = &item["record"];
        require(
            registration["issuer"] == block["issuer_id"]
                && registration["issued_by"] == block["issuer_id"]
                && registration["registered_issuer"] == block["issuer_id"]
                && registration["status"] == "in_force"
                && registration["signing_mode"] == "required"
                && registration["owner_system"] == "workforce",
            "business source registration does not match its registered owner",
        )?;
    }
    let result = json!({
        "schema":"identitybench.v6.business-source-authentication.v1",
        "company":company.id,"source_revision":SOURCE_REVISION,
        "source_design_sha256":SOURCE_DESIGN_SHA256,"source_origin_asset_sha256":SOURCE_ORIGIN_SHA256,
        "local_synthetic_host_enrollment":true,"host_root_issuer_id":block["issuer_id"],
        "source_issuer_public_key_sha256":crate::governance::digest(&json!(source_public_key)),
        "source_issuer_enrollment_proof":key_proof.evidence(),
        "collection_scope":source_scope,"binding_id":binding.id,
        "root_authority_records_verified_from_pinned_asset":root_authority_proofs.len(),
        "root_authority_signature_source":"pinned public fixture asset",
        "root_signed_records_verified":root_count,"source_signed_records_verified":issuer_count,
        "verified_record_ids":verified,"readback_verified":true
    });
    require(
        binding.source.system_id == source_scope["owner_system"]
            && binding.source.partition == source_scope["partition"]
            && binding.source.path == source_scope["path"]
            && binding.source.profile == source_scope["profile"]
            && binding.source.collection == source_scope["collection"]
            && binding.source.read_handle == source_scope["read_handle_ref"],
        "imported source binding differs from its authenticated collection scope",
    )?;
    Ok(result)
}

/// Read a published business binding through its ordinary driver and attach cryptographic
/// source evidence. Non-business Dev bindings return `Ok(None)` for the normal reader path.
pub fn read_business_source(
    executable: &Path,
    company: &DevCompany,
    binding_id: &str,
) -> Result<Option<PublicSourceRead>, String> {
    if company.operator_sources.is_some() {
        return Ok(None);
    }
    let bindings = workbench_sources(company)?;
    let Some(binding) = bindings
        .into_iter()
        .find(|binding| binding.id == binding_id)
    else {
        return Ok(None);
    };
    if !binding.business_source {
        return Ok(None);
    }
    let asset = origin_asset()?;
    let block = company_asset(company, &asset)?;
    let source_scope = scope(block, company, binding_id)?;
    check_source_scope(&binding.source, &source_scope)?;
    let (wire_source, origins) = transport(&binding.source)?;
    let mut read = crate::drivers::read_public_source_observed(executable, &wire_source)
        .map_err(|error| error.to_string())?;
    let expected_read_scope = json!({
        "system":binding.source.system_id,"partition":binding.source.partition,
        "profile":binding.source.profile,"path":binding.source.path,
        "collection":binding.source.collection,"read_handle":binding.source.read_handle,
        "business_date":binding.source.business_date
    });
    require(
        read.evidence["readback_verified"] == true && read.evidence["scope"] == expected_read_scope,
        "ordinary driver read evidence differs from the authenticated business scope",
    )?;
    read.rows = restore(&read.rows, &origins, binding.source.rows.len())?;
    let auth = verify_collection(company, block, &binding, &read.rows, &source_scope)?;
    read.evidence["business_source_authentication"] = auth;
    read.evidence["source_payload_bindings"] = json!(
        origins
            .iter()
            .map(|origin| json!({
                "transport_id":origin.transport_id,
                "source_id_sha256":crate::governance::digest(&json!(origin.source_id)),
                "payload_sha256":crate::governance::digest(&origin.payload)
            }))
            .collect::<Vec<_>>()
    );
    Ok(Some(read))
}

fn source_records(
    block: &Value,
    collection: &str,
    record_type: &str,
) -> Result<Vec<Value>, String> {
    block["collections"]
        .get(collection)
        .and_then(Value::as_array)
        .ok_or("business source collection missing")?
        .iter()
        .filter(|envelope| envelope["record_type"] == record_type)
        .map(|envelope| {
            envelope
                .get("record")
                .cloned()
                .ok_or_else(|| "business source record body missing".into())
        })
        .collect()
}

fn source_record_is_verified(read: &PublicSourceRead, id: &str) -> bool {
    read.evidence["readback_verified"] == true
        && read.evidence["business_source_authentication"]["readback_verified"] == true
        && read.evidence["business_source_authentication"]["verified_record_ids"]
            .as_array()
            .is_some_and(|records| records.iter().any(|record| record["record_id"] == id))
}

fn active_at(record: &Value, tick: i64) -> Result<bool, String> {
    let start = record["effective_at"]["tick"]
        .as_i64()
        .ok_or("business source record has no effective tick")?;
    let end = if record["ends_at"].is_null() {
        None
    } else {
        Some(
            record["ends_at"]["tick"]
                .as_i64()
                .ok_or("business source record has an invalid end tick")?,
        )
    };
    Ok(start <= tick && end.is_none_or(|end| tick < end))
}

fn registered_at(record: &Value, tick: i64) -> Result<bool, String> {
    if record["status"] != "in_force" {
        return Ok(false);
    }
    let start = record["effective_from"]["tick"]
        .as_i64()
        .or_else(|| record["effective_at"]["tick"].as_i64())
        .ok_or("source registration has no effective tick")?;
    let end = if record["ends_at"].is_null() {
        None
    } else {
        Some(
            record["ends_at"]["tick"]
                .as_i64()
                .ok_or("source registration has an invalid end tick")?,
        )
    };
    Ok(start <= tick && end.is_none_or(|end| tick < end))
}

fn has_code(values: &Value, expected: &str) -> bool {
    values
        .as_array()
        .is_some_and(|values| values.iter().any(|value| value["code"] == expected))
}

/// Read and authenticate the published Orchard/Lattice workforce fact together with every
/// typed source collection needed by the signed sponsor conditions. The returned fact is
/// deliberately identical in shape to the trusted employment-reader fact consumed by the
/// shared business-workload executor.
pub fn read_public_employment_with_assignment(
    executable: &Path,
    company: &DevCompany,
    request_tick: i64,
    sponsor_active_attributes: &Value,
) -> Result<EmploymentAuthorityOutcome, String> {
    require(
        company.operator_sources.is_none(),
        "operator-owned source packs do not inherit public employment enrollment",
    )?;
    let asset = origin_asset()?;
    let block = company_asset(company, &asset)?;
    let scopes = block["host_root_registration"]["scopes"]
        .as_array()
        .ok_or("business host scopes missing")?;
    require(
        scopes.len() == 5,
        "Orchard/Lattice business source scope set is incomplete",
    )?;

    // Every enrolled collection is read through its ordinary scoped driver. The read
    // helper verifies the published rows, signed scope and actual readback before the
    // business semantics below are considered.
    let mut reads = BTreeMap::new();
    for source_scope in scopes {
        let collection = text(source_scope, "collection")?.to_owned();
        let binding_id = text(source_scope, "source_alias")?;
        let read = read_business_source(executable, company, binding_id)?
            .ok_or("published business source binding is unavailable")?;
        let auth = &read.evidence["business_source_authentication"];
        require(
            auth["company"] == company.id
                && auth["collection_scope"] == source_scope.clone()
                && auth["readback_verified"] == true,
            "ordinary source readback does not match its enrolled business scope",
        )?;
        require(
            reads.insert(collection, read).is_none(),
            "business source collection was read more than once",
        )?;
    }
    require(
        reads.len() == scopes.len(),
        "business source collection read set is incomplete",
    )?;

    let mut workforce_read = reads
        .remove("workforce")
        .ok_or("registered Workforce source could not be read")?;
    let registration_read = reads
        .get("source_registrations")
        .ok_or("root-signed source registrations could not be read")?;
    let charter_read = reads
        .get("authority_charters")
        .ok_or("root authority charter could not be read")?;
    let root_charters = source_records(block, "authority_charters", "root_authority_charter")?;
    require(
        root_charters.len() == 1
            && charter_read.rows.iter().any(|row| row == &root_charters[0])
            && source_record_is_verified(charter_read, text(&root_charters[0], "id")?),
        "host root charter did not pass its scoped signed readback",
    )?;
    let root_charter = &root_charters[0];

    let source_registrations =
        source_records(block, "source_registrations", "source_registration")?;
    require(
        source_registrations.len() == 3
            && source_registrations.iter().all(|record| {
                registration_read.rows.iter().any(|row| row == record)
                    && source_record_is_verified(
                        registration_read,
                        record["id"].as_str().unwrap_or_default(),
                    )
            }),
        "root-signed source registration readback is incomplete",
    )?;

    let mut conditions = BTreeMap::new();
    for condition in sponsor_active_attributes
        .as_array()
        .ok_or("signed sponsor conditions are not an array")?
    {
        let condition = condition
            .as_str()
            .ok_or("signed sponsor condition is not text")?;
        let expression = condition
            .strip_prefix("hr.employment.")
            .ok_or("signed sponsor condition has an unsupported namespace")?;
        let (attribute, expected) = expression
            .split_once('=')
            .ok_or("signed sponsor condition has no exact expected value")?;
        require(
            !attribute.is_empty() && !expected.is_empty() && !expected.contains('='),
            "signed sponsor condition has an invalid attribute or value",
        )?;
        require(
            conditions
                .insert(attribute.to_owned(), expected.to_owned())
                .is_none(),
            "signed sponsor conditions repeat an attribute",
        )?;
    }
    require(
        conditions.get("employment_status").map(String::as_str) == Some("active"),
        "signed sponsor conditions do not require active employment",
    )?;
    let expected_assignments: Vec<_> = conditions
        .iter()
        .filter(|(attribute, _)| attribute.as_str() != "employment_status")
        .map(|(attribute, expected)| (attribute.clone(), expected.clone()))
        .collect();
    require(
        !expected_assignments.is_empty(),
        "signed sponsor conditions do not require a typed business assignment",
    )?;

    let workforce_rows = source_records(block, "workforce", "employment_record")?;
    let workforce_registration: Vec<_> = source_registrations
        .iter()
        .filter(|registration| {
            registration["function"] == "employment"
                && registration["collection"] == "workforce"
                && registration["attributes_owned"]
                    .as_array()
                    .is_some_and(|owned| owned.iter().any(|attr| attr == "employment_status"))
        })
        .collect();
    require(
        workforce_registration.len() == 1,
        "employment source registration is missing or ambiguous",
    )?;
    let employment_registration = workforce_registration[0];
    require(
        employment_registration["registered_issuer"] == block["issuer_id"]
            && employment_registration["owner_system"] == "workforce"
            && employment_registration["namespace"].is_string()
            && employment_registration["field_paths"]["employment_status"].is_string()
            && root_charter["issuer"] == block["issuer_id"]
            && root_charter["may_register"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item == "employment_status")),
        "employment source registration differs from the signed root charter",
    )?;
    let workforce_registration_id = text(employment_registration, "id")?;
    let employment_rows: Vec<_> = workforce_rows
        .iter()
        .filter(|record| {
            record["registration_id"] == workforce_registration_id
                && record["issuer_id"] == block["issuer_id"]
                && source_record_is_verified(
                    &workforce_read,
                    record["id"].as_str().unwrap_or_default(),
                )
        })
        .collect();
    require(
        employment_rows.len() == 1,
        "signed source contains no unique registered employment record",
    )?;
    let employment = employment_rows[0];
    let employment_status_path = employment_registration["field_paths"]["employment_status"]
        .as_str()
        .ok_or("employment status path is invalid")?;
    let employment_status = conditions
        .get("employment_status")
        .ok_or("signed sponsor conditions omit employment status")?;
    require(
        employment["namespace"] == employment_registration["namespace"]
            && employment_registration["key_fields"] == json!(["Employee_ID"])
            && employment["Employee_ID"] == employment["key"][0]
            && employment["affiliation"] == "employee"
            && employment[employment_status_path] == *employment_status
            && has_code(
                &employment_registration["values"]["employment_status"],
                employment_status,
            )
            && has_code(
                &employment_registration["values"]["affiliation"],
                "employee",
            )
            && root_charter["may_register"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item == "affiliation"))
            && registered_at(employment_registration, request_tick)?
            && active_at(employment, request_tick)?,
        "signed Workforce record does not establish the required active employee fact",
    )?;

    let mut assignment_proofs = Vec::new();
    for (attribute, expected_value) in expected_assignments {
        let assignment_registrations: Vec<_> = source_registrations
            .iter()
            .filter(|registration| {
                registration["function"] == attribute
                    && registration["attributes_owned"]
                        .as_array()
                        .is_some_and(|owned| owned.iter().any(|owned| owned == &attribute))
            })
            .collect();
        require(
            assignment_registrations.len() == 1,
            "typed assignment source registration is missing or ambiguous",
        )?;
        let assignment_registration = assignment_registrations[0];
        let assignment_collection = text(assignment_registration, "collection")?;
        let assignment_read = reads
            .get(assignment_collection)
            .ok_or("typed assignment collection did not have an ordinary readback")?;
        let assignment_records =
            source_records(block, assignment_collection, "business_assignment")?;
        let domain_ref = text(assignment_registration, "value_domain_ref")?;
        let assignment_registration_id = text(assignment_registration, "id")?;
        require(
            assignment_registration["registered_issuer"] == block["issuer_id"]
                && assignment_registration["owner_system"] == "workforce"
                && assignment_registration["namespace"] == employment["namespace"]
                && assignment_registration["key_fields"] == json!(["Employee_ID"])
                && registered_at(assignment_registration, request_tick)?
                && root_charter["may_register"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item == &attribute)),
            "typed assignment registration differs from the signed workforce charter",
        )?;
        let active_assignments: Vec<_> = assignment_records
            .iter()
            .filter(|record| {
                record["registration_id"] == assignment_registration_id
                    && record["issuer_id"] == block["issuer_id"]
                    && record["attribute"] == attribute
                    && record["subject"]["namespace"] == employment["namespace"]
                    && record["subject"]["key"] == employment["key"]
                    && record["value"] == expected_value
                    && assignment_read.rows.iter().any(|row| row == *record)
                    && source_record_is_verified(
                        assignment_read,
                        record["id"].as_str().unwrap_or_default(),
                    )
                    && active_at(record, request_tick).unwrap_or(false)
            })
            .collect();
        require(
            active_assignments.len() == 1,
            "signed typed assignment does not match the sponsor's source condition",
        )?;

        let domain_collection = domain_ref
            .strip_prefix("workforce/")
            .and_then(|suffix| suffix.split('/').next())
            .ok_or("assignment value domain reference is outside the workforce source")?;
        let domain_registration_attribute = format!("{domain_collection}.code");
        let domain_registrations: Vec<_> = source_registrations
            .iter()
            .filter(|registration| {
                registration["collection"] == domain_collection
                    && registration["attributes_owned"]
                        .as_array()
                        .is_some_and(|owned| {
                            owned
                                .iter()
                                .any(|attribute| attribute == &domain_registration_attribute)
                        })
            })
            .collect();
        require(
            domain_registrations.len() == 1,
            "assignment value domain registration is missing or ambiguous",
        )?;
        let domain_registration = domain_registrations[0];
        let domain_read = reads
            .get(domain_collection)
            .ok_or("assignment value domain did not have an ordinary readback")?;
        let domain_records = source_records(block, domain_collection, "business_value_domain")?;
        require(
            domain_registration["registered_issuer"] == block["issuer_id"]
                && domain_registration["owner_system"] == "workforce"
                && registered_at(domain_registration, request_tick)?
                && root_charter["may_register"]
                    .as_array()
                    .is_some_and(|items| {
                        items
                            .iter()
                            .any(|item| item == &domain_registration_attribute)
                    }),
            "assignment value domain registration differs from the signed workforce charter",
        )?;
        let matching_domains: Vec<_> = domain_records
            .iter()
            .filter(|record| {
                record["domain_ref"] == domain_ref
                    && record["code"] == expected_value
                    && record["closed"] == true
                    && record["issuer_id"] == block["issuer_id"]
                    && record["registration_id"] == domain_registration["id"]
                    && domain_read.rows.iter().any(|row| row == *record)
                    && source_record_is_verified(
                        domain_read,
                        record["id"].as_str().unwrap_or_default(),
                    )
                    && active_at(record, request_tick).unwrap_or(false)
            })
            .collect();
        require(
            matching_domains.len() == 1,
            "typed assignment value is absent from its signed closed domain",
        )?;
        assignment_proofs.push(json!({
            "attribute":attribute,"required_value":expected_value,
            "assignment_registration":assignment_registration,
            "assignment_record":active_assignments[0],
            "value_domain_registration":domain_registration,
            "value_domain_record":matching_domains[0],
            "assignment_readback":assignment_read.evidence,
            "domain_readback":domain_read.evidence,
            "scope_derived_from_signed_registration_and_domain":true
        }));
    }

    let effective_at_tick = employment["effective_at"]["tick"]
        .as_i64()
        .ok_or("employment source fact has no effective tick")?;
    let ends_at_tick = if employment["ends_at"].is_null() {
        None
    } else {
        Some(
            employment["ends_at"]["tick"]
                .as_i64()
                .ok_or("employment source fact has an invalid end tick")?,
        )
    };
    let fact_proof = json!({
        "verified":true,"source_revision":SOURCE_REVISION,
        "source_design_sha256":SOURCE_DESIGN_SHA256,
        "source_origin_asset_sha256":SOURCE_ORIGIN_SHA256,
        "employment_source_authentication":workforce_read.evidence["business_source_authentication"],
        "typed_assignment_proofs":assignment_proofs
    });
    let mut read_evidence: Vec<_> = reads
        .iter()
        .map(|(collection, read)| {
            json!({
                "collection":collection,
                "binding_id":read.evidence["business_source_authentication"]["binding_id"],
                "readback_verified":read.evidence["readback_verified"],
                "business_source_authentication":read.evidence["business_source_authentication"]
            })
        })
        .collect();
    read_evidence.push(json!({
        "collection":"workforce",
        "binding_id":workforce_read.evidence["business_source_authentication"]["binding_id"],
        "readback_verified":workforce_read.evidence["readback_verified"],
        "business_source_authentication":workforce_read.evidence["business_source_authentication"]
    }));
    workforce_read.evidence["business_source_collection_readbacks"] = json!(read_evidence);
    workforce_read.evidence["typed_assignment_verification"] =
        fact_proof["typed_assignment_proofs"].clone();

    let fact = EmploymentFact {
        record_id: text(employment, "id")?.into(),
        issuer_id: text(employment, "issuer_id")?.into(),
        registration_id: text(employment, "registration_id")?.into(),
        source: text(employment, "source")?.into(),
        namespace: text(employment, "namespace")?.into(),
        key: employment["key"]
            .as_array()
            .ok_or("employment source key is not an array")?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "employment source key is not text".into())
            })
            .collect::<Result<Vec<_>, String>>()?,
        population: text(employment, "affiliation")?.into(),
        attribute: "employment_status".into(),
        value: employment[employment_status_path]
            .as_str()
            .ok_or("employment source status is not text")?
            .into(),
        effective_at_tick,
        ends_at_tick,
        issuer_origin: Some(fact_proof),
    };
    workforce_read.evidence["canonical_employment_projection"] = json!({
        "employment_status_path":employment_status_path,
        "effective_at_tick_path":"effective_at.tick",
        "ends_at_path":"ends_at"
    });
    Ok(EmploymentAuthorityOutcome {
        source_read: workforce_read,
        facts: vec![fact],
        unestablished_reasons: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companies::load_dev_companies;
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };

    #[test]
    fn orchard_and_lattice_publish_only_the_frozen_collection_scopes() {
        let companies = load_dev_companies().unwrap();
        for company_id in ["orchard", "lattice"] {
            let company = companies
                .iter()
                .find(|company| company.id == company_id)
                .unwrap();
            let bindings = workbench_sources(company).unwrap();
            let scopes = company.topology["business_source_publication"]["scopes"]
                .as_array()
                .unwrap();
            assert_eq!(scopes.len(), 5);
            assert_eq!(
                bindings
                    .iter()
                    .filter(|binding| binding.business_source)
                    .count(),
                5
            );
            assert_eq!(
                bindings
                    .iter()
                    .filter(|binding| binding.id == "workforce")
                    .count(),
                1
            );
            let expected = if company_id == "orchard" {
                [
                    "authority_charters",
                    "source_registrations",
                    "store_assignments",
                    "store_domain",
                    "workforce",
                ]
            } else {
                [
                    "authority_charters",
                    "source_registrations",
                    "tenant_assignments",
                    "tenant_domain",
                    "workforce",
                ]
            };
            let actual: BTreeSet<_> = bindings
                .iter()
                .filter(|binding| binding.business_source)
                .map(|binding| binding.source.collection.as_str())
                .collect();
            assert_eq!(actual, expected.into_iter().collect());
            assert!(
                bindings
                    .iter()
                    .filter(|binding| binding.business_source)
                    .all(|binding| binding.source.system_id == "workforce"
                        && binding.source.read_handle == "hr-reader")
            );
        }
    }

    #[test]
    fn compact_scope_registry_resolves_every_public_source_contract() {
        use crate::{dev::PublicWorkbench, workbench::Backend};

        let companies = load_dev_companies().unwrap();
        for company_id in ["orchard", "lattice"] {
            let company = companies
                .iter()
                .find(|company| company.id == company_id)
                .unwrap();
            let scopes = company.topology["business_source_publication"]["scopes"]
                .as_array()
                .unwrap();
            let (topology, registry) = public_scope_presentation(company).unwrap().unwrap();
            assert_eq!(
                topology["business_source_publication"]["scope_registry_ref"],
                PUBLIC_SCOPE_REGISTRY_RESOURCE
            );
            assert!(topology["business_source_publication"]["scopes"].is_null());
            assert_eq!(registry["scopes"].as_array().unwrap().len(), scopes.len());

            for (index, scope) in scopes.iter().enumerate() {
                let compact = &registry["scopes"][index];
                assert_eq!(compact["source_alias"], scope["source_alias"]);
                assert_eq!(compact["collection"], scope["collection"]);
                for (field, value) in registry["defaults"].as_object().unwrap() {
                    assert_eq!(&scope[field], value, "{company_id} {field}");
                }
                for (field, reference) in registry["identity_fields"].as_object().unwrap() {
                    let value = match reference.as_str().unwrap() {
                        "registry.company" => &registry["company"],
                        "identity_ref.root_issuer_id" => {
                            &company.topology["business_source_publication"]["root_issuer_id"]
                        }
                        "identity_ref.source_design_sha256" => {
                            &company.topology["business_source_publication"]["source_design_sha256"]
                        }
                        unknown => panic!("unknown compact scope identity reference: {unknown}"),
                    };
                    assert_eq!(&scope[field], value, "{company_id} {field}");
                }
                let basis_ref = compact["basis"].as_str().unwrap();
                assert_eq!(registry["basis_text"][basis_ref], scope["basis"]);
                let source_authority = company.topology["authorities"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|authority| authority["id"] == scope["source_alias"])
                    .unwrap();
                let authority_ref = compact["authority"].as_str().unwrap();
                assert_eq!(
                    registry["authority_text"][authority_ref],
                    source_authority["authority"]
                );
                if let Some(registration_id) = source_authority.get("source_registration_id") {
                    assert_eq!(&compact["source_registration_id"], registration_id);
                }
            }

            let discovery = PublicWorkbench::new(Path::new("unused"), company).discovery();
            assert!(discovery.iter().any(|resource| {
                resource.id == PUBLIC_SCOPE_REGISTRY_RESOURCE && resource.body == registry
            }));
            for binding in workbench_sources(company)
                .unwrap()
                .into_iter()
                .filter(|binding| binding.business_source && binding.id != "workforce")
            {
                assert!(
                    discovery
                        .iter()
                        .all(|resource| resource.id != format!("systems/{}", binding.id)),
                    "{} was listed both as an individual schema and in the canonical scope registry",
                    binding.id
                );
            }
        }
    }

    #[test]
    fn operator_owned_orchard_lattice_sources_do_not_inherit_public_enrollment() {
        let companies = load_dev_companies().unwrap();
        for company_id in ["orchard", "lattice"] {
            let company = companies
                .iter()
                .find(|company| company.id == company_id)
                .unwrap();
            let public_bindings = workbench_sources(company).unwrap();
            assert_eq!(
                public_bindings
                    .iter()
                    .filter(|binding| binding.business_source)
                    .count(),
                5
            );

            // Keep the exact company topology and scope while opting into an
            // operator-owned source pack. Its rows remain authoritative.
            let mut operator_company = company.clone();
            let operator_sources = public_sources(company);
            operator_company.operator_sources = Some(operator_sources.clone());
            let operator_bindings = workbench_sources(&operator_company).unwrap();
            assert_eq!(operator_bindings.len(), operator_sources.len());
            assert!(
                operator_bindings
                    .iter()
                    .all(|binding| !binding.business_source)
            );
            assert_eq!(
                operator_bindings
                    .iter()
                    .find(|binding| binding.id == "workforce")
                    .unwrap()
                    .source
                    .rows,
                operator_sources
                    .iter()
                    .find(|source| source.system_id == "workforce")
                    .unwrap()
                    .rows
            );
            let alias = if company_id == "orchard" {
                "orchard-workforce-store-assignments"
            } else {
                "lattice-workforce-tenant-assignments"
            };
            assert!(
                read_business_source(Path::new("unused"), &operator_company, alias)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn detached_source_signatures_fail_when_a_collection_scope_changes() {
        let asset = origin_asset().unwrap();
        let company = &asset["companies"]["orchard"];
        let item = &company["collections"]["store_assignments"][0];
        let source_scope = company["host_root_registration"]["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|scope| scope["collection"] == "store_assignments")
            .unwrap();
        let authored_scope = item["detached_signature"]["scope"].clone();
        assert_eq!(authored_scope["source_scope"], *source_scope);
        let mut wrong_scope = authored_scope.clone();
        wrong_scope["source_scope"]["collection"] = json!("tenant_assignments");
        let signed = SignedSourcePayload {
            payload: item["record"].clone(),
            signature_hex: text(&item["detached_signature"], "signature_hex")
                .unwrap()
                .into(),
        };
        let owner_key = text(company, "source_issuer_public_key_hex").unwrap();
        assert!(
            issuer_auth::verify_scoped_record(
                DOMAIN,
                &wrong_scope,
                owner_key,
                &signed,
                &item["record"]
            )
            .is_err()
        );
    }

    #[test]
    fn every_published_business_record_verifies_under_its_own_collection() {
        let companies = load_dev_companies().unwrap();
        let asset = origin_asset().unwrap();
        for company_id in ["orchard", "lattice"] {
            let company = companies
                .iter()
                .find(|company| company.id == company_id)
                .unwrap();
            let block = company_asset(company, &asset).unwrap();
            for binding in workbench_sources(company)
                .unwrap()
                .into_iter()
                .filter(|binding| binding.business_source)
            {
                let source_scope = scope(block, company, &binding.id).unwrap();
                let evidence = verify_collection(
                    company,
                    block,
                    &binding,
                    &binding.source.rows,
                    &source_scope,
                )
                .unwrap();
                assert_eq!(
                    evidence["root_authority_records_verified_from_pinned_asset"],
                    5
                );
                assert_eq!(evidence["readback_verified"], true);
                assert_eq!(evidence["collection_scope"], source_scope);
                if binding.source.collection == "workforce"
                    || binding.source.collection.ends_with("assignments")
                    || binding.source.collection.ends_with("domain")
                {
                    assert_eq!(
                        evidence["source_signed_records_verified"], 1,
                        "{}",
                        binding.id
                    );
                }
            }
        }
    }

    #[test]
    fn workbench_extensions_reject_collisions_and_reader_ambiguity() {
        let company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "orchard")
            .unwrap();
        let bindings = workbench_sources(&company).unwrap();
        let workforce = bindings
            .iter()
            .find(|binding| binding.id == "workforce")
            .unwrap()
            .clone();
        assert!(
            chain_workbench_source_bindings(
                &company,
                vec![workforce.clone()],
                [Ok(vec![workforce.clone()])],
            )
            .is_err()
        );
        let example_read = PublicSourceRead {
            rows: vec![],
            evidence: json!({"verified":true}),
        };
        assert!(
            chain_workbench_source_reads([Ok(Some(example_read.clone())), Ok(Some(example_read)),])
                .is_err()
        );
        assert!(
            chain_workbench_source_reads([
                Ok(None),
                Ok(Some(PublicSourceRead {
                    rows: vec![],
                    evidence: json!({"verified":true})
                })),
            ])
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn scoped_collection_paths_allow_registered_nested_resource_names_safely() {
        let company = load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == "orchard")
            .unwrap();
        let mut binding = workbench_sources(&company)
            .unwrap()
            .into_iter()
            .find(|binding| binding.id == "workforce")
            .unwrap();
        binding.source.collection = "company/agent-catalog.lifecycle_events[]".into();
        assert!(
            chain_workbench_source_bindings(&company, vec![binding.clone()], std::iter::empty(),)
                .is_ok()
        );
        for invalid in [
            "../events",
            "company//events",
            "company/../events",
            "company/events?all=true",
        ] {
            binding.source.collection = invalid.into();
            assert!(
                chain_workbench_source_bindings(
                    &company,
                    vec![binding.clone()],
                    std::iter::empty(),
                )
                .is_err(),
                "accepted unsafe collection {invalid}"
            );
        }
    }

    #[test]
    fn ordinary_public_source_readback_verifier_binds_payload_and_read_scope() {
        let pair = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let signer = Ed25519KeyPair::from_pkcs8(pair.as_ref()).unwrap();
        let scope = json!({"company":"orchard","partition":"orchard-workforce","collection":"store_assignments"});
        let payload = json!({"id":"source-row-1","value":"orchard-east-hub"});
        let signed = issuer_auth::sign_scoped_record(DOMAIN, &scope, &payload, &signer).unwrap();
        assert!(
            issuer_auth::verify_scoped_record(
                DOMAIN,
                &scope,
                &hex::encode(signer.public_key().as_ref()),
                &signed,
                &payload
            )
            .is_ok()
        );
        assert!(
            issuer_auth::verify_scoped_record(
                DOMAIN,
                &scope,
                &hex::encode(signer.public_key().as_ref()),
                &signed,
                &json!({"id":"source-row-1","value":"attacker-value"})
            )
            .is_err()
        );
    }
}
