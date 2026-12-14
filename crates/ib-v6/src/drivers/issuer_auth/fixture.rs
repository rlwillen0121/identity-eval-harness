//! Issuer-side setup adapter for controlled fictional fixtures only.
//! Keep its runtime key in source setup; consumer verification has no key input.
use super::{
    DOMAIN, IssuerRegistration, SignedEmploymentRecord, key, require, sign_scoped_record,
    validate_payload,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::Value;

/// Signing adapter for genuine controlled fictional source setup, before reads.
/// The caller owns the fixture issuer key; no generator, consumer, file or global
/// key store is consulted. Never call this to bless rows during verification.
pub fn sign_fixture_record(
    issuer: &Ed25519KeyPair,
    registration: &IssuerRegistration,
    payload: &Value,
) -> Result<SignedEmploymentRecord, String> {
    require(
        issuer.public_key().as_ref() == key(registration)?,
        "fixture signer is not registered issuer",
    )?;
    validate_payload(registration, payload)?;
    let scope =
        serde_json::to_value(registration).map_err(|_| "invalid employment registration")?;
    let signed = sign_scoped_record(DOMAIN, &scope, payload, issuer)?;
    Ok(SignedEmploymentRecord {
        payload: signed.payload,
        signature_hex: signed.signature_hex,
    })
}
