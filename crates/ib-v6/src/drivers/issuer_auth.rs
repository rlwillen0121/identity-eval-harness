//! Optional prospective issuer authentication for new fictional employment sources.
//!
//! Trust registration and detached signatures are host/source-setup inputs, never
//! claims accepted from an employment row. Existing unsigned fixtures are unchanged.
use crate::{companies::PublicSource, protocol::digest};
use ring::signature::{ED25519, Ed25519KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

// v2 deliberately does not accept signatures from the initial local-sort prototype.
const DOMAIN: &str = "identitybench.v6.employment-source-origin.v2";
const ENCODING: &str = "ib-core.pyjson.jcs_dumps.python-number-text.v1";
const MAX_BYTES: usize = 1_048_576;

/// Installed by the host before reading the source. Never derive this from a row.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssuerRegistration {
    pub issuer_id: String,
    pub registration_id: String,
    pub system_id: String,
    pub partition: String,
    pub profile: String,
    pub path: String,
    pub collection: String,
    pub read_handle: String,
    pub business_date: Option<String>,
    pub source: String,
    pub namespace: String,
    /// Source-level key fields used to validate scalar versus composite key shape.
    pub key_fields: Vec<String>,
    /// JSON pointers into the original native record, not projected field names.
    pub field_paths: BTreeSet<String>,
    pub public_key_hex: String,
}

/// Detached source-origin envelope, supplied separately from candidate/source rows.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedEmploymentRecord {
    pub payload: Value,
    pub signature_hex: String,
}

/// Generic detached source signature for a separately enrolled business issuer.
/// Its scope and domain are chosen by the independent owner, never by an employment row.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedSourcePayload {
    pub payload: Value,
    pub signature_hex: String,
}

/// Cryptographic proof over one exact registration scope and a complete readback row.
#[derive(Clone, Debug)]
pub struct VerifiedSourcePayload {
    evidence: Value,
}
impl VerifiedSourcePayload {
    pub fn evidence(&self) -> Value {
        self.evidence.clone()
    }
}

/// Constructible only after verification; serializable evidence is not authority.
#[derive(Clone, Debug)]
pub struct VerifiedEmploymentOrigin {
    evidence: Value,
}
impl VerifiedEmploymentOrigin {
    pub fn evidence(&self) -> Value {
        self.evidence.clone()
    }
}

fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(reason.into()) }
}
fn key(registration: &IssuerRegistration) -> Result<Vec<u8>, String> {
    require(
        [
            &registration.issuer_id,
            &registration.registration_id,
            &registration.system_id,
            &registration.partition,
            &registration.profile,
            &registration.path,
            &registration.collection,
            &registration.read_handle,
            &registration.source,
            &registration.namespace,
        ]
        .iter()
        .all(|s| !s.is_empty()),
        "incomplete employment issuer registration",
    )?;
    require(
        !registration.key_fields.is_empty()
            && registration
                .key_fields
                .iter()
                .all(|field| !field.is_empty())
            && registration
                .key_fields
                .iter()
                .collect::<BTreeSet<_>>()
                .len()
                == registration.key_fields.len(),
        "invalid registered employment key fields",
    )?;
    require(
        !registration.field_paths.is_empty()
            && registration
                .field_paths
                .iter()
                .all(|p| p.starts_with('/') && p.len() > 1),
        "invalid registered field scope",
    )?;
    require(
        registration.public_key_hex.len() == 64,
        "invalid issuer public key length",
    )?;
    let bytes =
        hex::decode(&registration.public_key_hex).map_err(|_| "invalid issuer public key")?;
    require(bytes.len() == 32, "invalid issuer public key length")?;
    Ok(bytes)
}

// Reuse the repository's exact canonical encoder. Its UTF-16 object-key order
// and Python number text are intentional (not full RFC 8785 numeric semantics).
// Bound depth and serialized bytes before invoking its recursive encoder.
fn canonical(value: &Value, depth: usize) -> Result<Vec<u8>, String> {
    fn depth_check(value: &Value, depth: usize) -> Result<(), String> {
        require(depth <= 64, "employment payload nesting limit")?;
        match value {
            Value::Object(map) => {
                for value in map.values() {
                    depth_check(value, depth + 1)?;
                }
            }
            Value::Array(items) => {
                for value in items {
                    depth_check(value, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    struct BoundedBytes(usize);
    impl std::io::Write for BoundedBytes {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > MAX_BYTES.saturating_sub(self.0) {
                return Err(std::io::Error::other("employment payload byte limit"));
            }
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    depth_check(value, depth)?;
    serde_json::to_writer(BoundedBytes(0), value).map_err(|_| "employment payload byte limit")?;
    let bytes = ib_core::pyjson::jcs_dumps(value).map_err(|e| e.to_string())?;
    require(bytes.len() <= MAX_BYTES, "employment payload byte limit")?;
    Ok(bytes)
}

/// Reproducible signed bytes bind the complete host registration and original row.
/// This uses the repository's length-prefix/domain convention and ring Ed25519,
/// with a separate employment domain; seal/admission encoders and keys are unused.
pub fn canonical_record(
    registration: &IssuerRegistration,
    payload: &Value,
) -> Result<Vec<u8>, String> {
    key(registration)?;
    let registration = serde_json::to_value(registration).map_err(|e| e.to_string())?;
    canonical_scoped_record(DOMAIN, &registration, payload)
}

/// Canonical, domain-separated signed bytes for a source-specific host registration.
/// Business owners may use a different domain and scope type from employment provenance.
pub fn canonical_scoped_record(
    domain: &'static str,
    registration_scope: &Value,
    payload: &Value,
) -> Result<Vec<u8>, String> {
    require(
        domain.starts_with("identitybench.v6.") && domain.len() <= 128,
        "invalid source signature domain",
    )?;
    require(
        registration_scope.is_object() && payload.is_object(),
        "source signature scope and payload must be objects",
    )?;
    let mut bytes = Vec::new();
    for field in [
        domain.as_bytes().to_vec(),
        ENCODING.as_bytes().to_vec(),
        canonical(registration_scope, 0)?,
        canonical(payload, 0)?,
    ] {
        bytes.extend_from_slice(&(field.len() as u32).to_be_bytes());
        bytes.extend(field);
    }
    Ok(bytes)
}

/// Sign a source record during protected fixture/issuer setup. Consumer verification never
/// invokes this helper or accepts an issuer key from a row.
pub fn sign_scoped_record(
    domain: &'static str,
    registration_scope: &Value,
    payload: &Value,
    issuer: &Ed25519KeyPair,
) -> Result<SignedSourcePayload, String> {
    let bytes = canonical_scoped_record(domain, registration_scope, payload)?;
    Ok(SignedSourcePayload {
        payload: payload.clone(),
        signature_hex: hex::encode(issuer.sign(&bytes).as_ref()),
    })
}

/// Verify a detached source signature against the exact host registration and normal
/// connector readback. A signed payload that differs from the readback is always rejected.
pub fn verify_scoped_record(
    domain: &'static str,
    registration_scope: &Value,
    public_key_hex: &str,
    signed: &SignedSourcePayload,
    raw_readback: &Value,
) -> Result<VerifiedSourcePayload, String> {
    require(
        public_key_hex.len() == 64,
        "invalid source issuer public key length",
    )?;
    let public_key = hex::decode(public_key_hex).map_err(|_| "invalid source issuer public key")?;
    require(
        public_key.len() == 32,
        "invalid source issuer public key length",
    )?;
    let signed_payload = canonical(&signed.payload, 0)?;
    let readback_payload = canonical(raw_readback, 0)?;
    require(
        signed_payload == readback_payload,
        "signed source payload differs from original readback",
    )?;
    let signed_bytes = canonical_scoped_record(domain, registration_scope, &signed.payload)?;
    require(
        signed.signature_hex.len() == 128,
        "invalid source issuer signature length",
    )?;
    let signature = hex::decode(&signed.signature_hex)
        .map_err(|_| "invalid source issuer signature encoding")?;
    UnparsedPublicKey::new(&ED25519, &public_key)
        .verify(&signed_bytes, &signature)
        .map_err(|_| "source issuer signature verification failed")?;
    Ok(VerifiedSourcePayload {
        evidence: json!({
            "schema":domain,"canonical_encoding":ENCODING,"verified":true,
            "registration_scope_sha256":digest(canonical(registration_scope, 0)?),
            "original_payload_sha256":digest(readback_payload),
            "signed_bytes_sha256":digest(&signed_bytes),
            "issuer_public_key_sha256":digest(&public_key)
        }),
    })
}

fn validate_payload(registration: &IssuerRegistration, row: &Value) -> Result<(), String> {
    require(row.is_object(), "employment payload must be an object")?;
    for (name, expected) in [
        ("issuer_id", &registration.issuer_id),
        ("registration_id", &registration.registration_id),
        ("source", &registration.source),
        ("namespace", &registration.namespace),
    ] {
        require(
            row[name].as_str() == Some(expected.as_str()),
            "employment issuer scope mismatch",
        )?;
    }
    require(
        ["id", "revision_id"]
            .iter()
            .all(|name| row[*name].as_str().is_some_and(|s| !s.is_empty())),
        "missing employment record identity",
    )?;
    key_components(registration, row)?;
    let time = |value: &Value| {
        value["tick"].as_i64().is_some() && value["utc"].as_str().is_some_and(|s| !s.is_empty())
    };
    require(
        time(&row["issued_at"]) && time(&row["effective_at"]),
        "missing employment record time",
    )?;
    require(
        row["sequence"].as_u64().is_some(),
        "invalid employment record sequence",
    )?;
    Ok(())
}

fn key_components(registration: &IssuerRegistration, row: &Value) -> Result<Vec<String>, String> {
    match &row["key"] {
        Value::String(key) if registration.key_fields.len() == 1 && !key.is_empty() => {
            Ok(vec![key.clone()])
        }
        Value::String(key)
            if registration.key_fields == ["namespace", "key"]
                && !key.is_empty()
                && row["namespace"]
                    .as_str()
                    .is_some_and(|value| !value.is_empty()) =>
        {
            Ok(vec![
                row["namespace"].as_str().unwrap().to_owned(),
                key.clone(),
            ])
        }
        Value::Array(items) if items.len() == registration.key_fields.len() => items
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| "invalid employment business key component".to_owned())
            })
            .collect(),
        _ => Err("employment business key shape differs from registration".into()),
    }
}

/// Verify actual raw connector readback before projecting/consuming a field.
/// An absent envelope in optional mode returns None, never verified evidence.
/// A present but invalid envelope is rejected in both modes.
pub fn verify_record(
    registration: &IssuerRegistration,
    source: &PublicSource,
    field_path: &str,
    raw_readback: &Value,
    envelope: Option<&SignedEmploymentRecord>,
    required: bool,
) -> Result<Option<VerifiedEmploymentOrigin>, String> {
    let public_key = key(registration)?;
    require(
        source.system_id == registration.system_id
            && source.partition == registration.partition
            && source.profile == registration.profile
            && source.path == registration.path
            && source.collection == registration.collection
            && source.read_handle == registration.read_handle
            && source.business_date == registration.business_date,
        "employment source descriptor mismatch",
    )?;
    require(
        registration.field_paths.contains(field_path),
        "employment field outside issuer scope",
    )?;
    let Some(envelope) = envelope else {
        require(!required, "employment issuer signature required")?;
        return Ok(None);
    };
    validate_payload(registration, raw_readback)?;
    require(
        raw_readback
            .pointer(field_path)
            .is_some_and(|v| !v.is_null()),
        "missing signed employment field",
    )?;
    let scope =
        serde_json::to_value(registration).map_err(|_| "invalid employment registration")?;
    let signed_source_payload = SignedSourcePayload {
        payload: envelope.payload.clone(),
        signature_hex: envelope.signature_hex.clone(),
    };
    let cryptographic_proof = verify_scoped_record(
        DOMAIN,
        &scope,
        &registration.public_key_hex,
        &signed_source_payload,
        raw_readback,
    )?
    .evidence();
    let signed = canonical_record(registration, &envelope.payload)?;
    Ok(Some(VerifiedEmploymentOrigin {
        evidence: json!({
            "schema":DOMAIN,"canonical_encoding":ENCODING,"verified":true,"issuer_id":registration.issuer_id,
            "registration_id":registration.registration_id,"system_id":source.system_id,
            "partition":source.partition,"profile":source.profile,"path":source.path,
            "collection":source.collection,"read_handle":source.read_handle,"source":registration.source,"namespace":registration.namespace,
            "business_date":source.business_date,
            "field_path":field_path,"record_id":raw_readback["id"],"key":raw_readback["key"],
            "key_fields":registration.key_fields,"key_components":key_components(registration, raw_readback)?,
            "issued_at":raw_readback["issued_at"],"effective_at":raw_readback["effective_at"],
            "revision_id":raw_readback["revision_id"],"sequence":raw_readback["sequence"],
            "original_payload_sha256":cryptographic_proof["original_payload_sha256"],
            "signed_bytes_sha256":digest(&signed),"issuer_public_key_sha256":digest(&public_key),
            "cryptographic_proof":cryptographic_proof,
            "fidelity":"fictional controlled source issuer signature; no production issuer claim"
        }),
    }))
}

/// Separate fictional source-setup adapter. Verification never calls this module.
pub mod fixture;
pub use fixture::sign_fixture_record;

#[cfg(test)]
mod tests;
