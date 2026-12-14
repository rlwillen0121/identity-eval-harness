//! Offline authenticated endpoint declaration and artifact-preimage verification.
use crate::audit::endpoint_evidence::EndpointAuditRegistration;
use crate::audit::official_endpoint::{
    OfficialEndpointBinding, OfficialVendorDeclaration, TrustedOfficialPins,
    check_official_endpoint_binding,
};
use crate::protocol::digest;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

/// Operator-authorized scope for one independent endpoint audit session. Statements are
/// operator attestations, not independently observed provider or account properties.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AuditEndpointAuthorization {
    pub schema: String,
    pub vendor: String,
    pub requested_model: String,
    pub served_model: String,
    pub fingerprint: serde_json::Value,
    pub corpus: String,
    pub company: String,
    pub company_sha256: String,
    pub conditional_pins: crate::audit::ConditionalPins,
    pub probe_pin_sha256: String,
    pub custody_record_sha256: Option<String>,
    pub operator_authorizes_account_use: bool,
    pub operator_attests_custody_and_isolation: bool,
    pub direct_official_route_without_fallback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedAuditEndpointAuthorization {
    pub payload: AuditEndpointAuthorization,
    pub operator_public_key_hex: String,
    pub signature_hex: String,
}

fn audit_authorization_bytes(payload: &AuditEndpointAuthorization) -> Result<Vec<u8>> {
    let digest = digest(serde_json::to_vec(payload)?);
    Ok(crate::attestation::fields(
        "identitybench-v6/audit-endpoint-authorization/v1",
        &[&digest],
    ))
}

/// Sign only on an explicit operator command. Secret key material stays in the protected file.
pub fn sign_audit_endpoint_authorization(
    payload: AuditEndpointAuthorization,
    key_path: &std::path::Path,
) -> Result<SignedAuditEndpointAuthorization> {
    use ring::signature::KeyPair;
    let key = crate::attestation::read_operator_key(key_path).map_err(anyhow::Error::msg)?;
    let signature_hex = hex::encode(key.sign(&audit_authorization_bytes(&payload)?).as_ref());
    Ok(SignedAuditEndpointAuthorization {
        payload,
        operator_public_key_hex: hex::encode(key.public_key().as_ref()),
        signature_hex,
    })
}

/// The public key is independently pinned by the caller at admission. Later replay binds
/// the signed authorization and its public key to the registry's admission digest.
pub fn verify_audit_endpoint_authorization(
    signed: &SignedAuditEndpointAuthorization,
    trusted_key: &[u8; 32],
) -> Result<()> {
    ensure!(
        signed.payload.schema == "identitybench.v6.audit-endpoint-authorization.v1"
            && signed.payload.vendor == "xai"
            && signed.payload.conditional_pins.protocol == "conditional-v3"
            && signed.payload.operator_authorizes_account_use
            && signed.payload.operator_attests_custody_and_isolation
            && signed.payload.direct_official_route_without_fallback
            && signed.operator_public_key_hex == hex::encode(trusted_key),
        "audit endpoint authorization scope invalid"
    );
    crate::attestation::verify_signature(
        trusted_key,
        &audit_authorization_bytes(&signed.payload)?,
        &signed.signature_hex,
    )
    .map_err(|_| anyhow::anyhow!("audit endpoint authorization signature invalid"))
}

/// Separate authorization for an allowlisted Synthetic audit model.
/// Every account and data-handling statement is an operator attestation, not provider proof.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SyntheticAuditEndpointAuthorization {
    pub schema: String,
    pub vendor: String,
    pub inference_host: String,
    pub route: String,
    pub credential_env: String,
    pub requested_model: String,
    pub served_model: String,
    pub effort: String,
    pub fingerprint: serde_json::Value,
    pub corpus: String,
    pub company: String,
    pub company_sha256: String,
    pub conditional_pins: crate::audit::ConditionalPins,
    pub probe_pin_sha256: String,
    pub custody_record_sha256: Option<String>,
    pub account_scope: String,
    pub context_scope: String,
    pub operator_attests_current_included_account: bool,
    pub operator_attests_current_terms_allow_audit: bool,
    pub operator_attests_public_context_scope_and_data_handling: bool,
    pub operator_attests_no_fallbacks_retries_or_tools: bool,
    pub third_party_xai_receipts_permitted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedSyntheticAuditEndpointAuthorization {
    pub payload: SyntheticAuditEndpointAuthorization,
    pub operator_public_key_hex: String,
    pub signature_hex: String,
}

fn synthetic_audit_authorization_bytes(
    payload: &SyntheticAuditEndpointAuthorization,
) -> Result<Vec<u8>> {
    let digest = digest(serde_json::to_vec(payload)?);
    Ok(crate::attestation::fields(
        "identitybench-v6/audit-synthetic-endpoint-authorization/v1",
        &[&digest],
    ))
}

pub fn sign_synthetic_audit_endpoint_authorization(
    payload: SyntheticAuditEndpointAuthorization,
    key_path: &std::path::Path,
) -> Result<SignedSyntheticAuditEndpointAuthorization> {
    use ring::signature::KeyPair;
    validate_synthetic_audit_endpoint_authorization(&payload)?;
    let key = crate::attestation::read_operator_key(key_path).map_err(anyhow::Error::msg)?;
    let signature_hex = hex::encode(
        key.sign(&synthetic_audit_authorization_bytes(&payload)?)
            .as_ref(),
    );
    Ok(SignedSyntheticAuditEndpointAuthorization {
        payload,
        operator_public_key_hex: hex::encode(key.public_key().as_ref()),
        signature_hex,
    })
}

pub fn validate_synthetic_audit_endpoint_authorization(
    payload: &SyntheticAuditEndpointAuthorization,
) -> Result<()> {
    use crate::protocol::{SYNTHETIC_OFFICIAL_BASE, synthetic_audit_fingerprint};
    let model = synthetic_audit_fingerprint(&payload.fingerprint)
        .context("invalid Synthetic audit endpoint fingerprint")?;
    let valid_sha = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let pins = &payload.conditional_pins;
    ensure!(
        payload.schema == "identitybench.v6.audit-synthetic-endpoint-authorization.v1"
            && payload.vendor == model.vendor
            && payload.inference_host == "synthetic"
            && payload.route == SYNTHETIC_OFFICIAL_BASE
            && payload.credential_env == "SYNTHETIC_API_KEY"
            && payload.fingerprint["model"] == payload.requested_model
            && payload.served_model == model.served_model
            && payload.effort == "high"
            && (!model.public_dev_only
                || (payload.corpus == crate::audit::DEV_CORPUS
                    && payload.custody_record_sha256.is_none()))
            && !payload.corpus.is_empty()
            && !payload.company.is_empty()
            && valid_sha(&payload.company_sha256)
            && valid_sha(&payload.probe_pin_sha256)
            && (payload.corpus == crate::audit::DEV_CORPUS || valid_sha(&payload.corpus))
            && payload.company.chars().all(|c| !c.is_control())
            && payload
                .custody_record_sha256
                .as_deref()
                .is_none_or(valid_sha)
            && pins.protocol == "conditional-v3"
            && [
                &pins.vocabulary_sha256,
                &pins.reference_sha256,
                &pins.source_sha256,
                &pins.binary_sha256,
                &pins.spec_sha256,
                &pins.system_sha256,
            ]
            .iter()
            .all(|sha| valid_sha(sha))
            && payload.account_scope == "current_included_account"
            && payload.context_scope == "public_v6_audit_material_only"
            && payload.operator_attests_current_included_account
            && payload.operator_attests_current_terms_allow_audit
            && payload.operator_attests_public_context_scope_and_data_handling
            && payload.operator_attests_no_fallbacks_retries_or_tools
            && !payload.third_party_xai_receipts_permitted
            && payload.fingerprint["provider"] == "openai_compatible_endpoint"
            && payload.fingerprint["ranked_admission"] == false
            && payload.fingerprint["status"] == "endpoint_transport_unadmitted"
            && payload.fingerprint["transport_class"] == "openai_compatible_endpoint"
            && payload.fingerprint["output_parameter"] == "max_completion_tokens"
            && payload.fingerprint["requested_output_tokens"]
                .as_u64()
                .is_some_and(|tokens| tokens > 0)
            && payload.fingerprint["max_adapter_retries"] == 0
            && payload.fingerprint["transport_mode"] == "chat_nonstreaming"
            && payload.fingerprint["provider_response_body_receipt"] == true
            && payload.fingerprint["response_headers_recorded"] == false
            && payload.fingerprint.get("tools").is_none()
            && payload.fingerprint.get("provider_routing").is_none(),
        "Synthetic audit endpoint authorization scope invalid"
    );
    Ok(())
}

pub fn verify_synthetic_audit_endpoint_authorization(
    signed: &SignedSyntheticAuditEndpointAuthorization,
    trusted_key: &[u8; 32],
) -> Result<()> {
    validate_synthetic_audit_endpoint_authorization(&signed.payload)?;
    ensure!(
        signed.operator_public_key_hex == hex::encode(trusted_key),
        "Synthetic audit endpoint authorization public key mismatch"
    );
    crate::attestation::verify_signature(
        trusted_key,
        &synthetic_audit_authorization_bytes(&signed.payload)?,
        &signed.signature_hex,
    )
    .map_err(|_| anyhow::anyhow!("Synthetic audit endpoint authorization signature invalid"))
}

/// An Ed25519 signature over the domain-separated canonical declaration digest.
/// This type deliberately contains no key: the verifier must supply a trusted key separately.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficialDeclarationSignature {
    pub signature_hex: String,
}

/// Retained byte inputs. `source_pin_preimage` is exactly the data hashed by the
/// existing source pin. For the synthetic rehearsal it is a composite digest string,
/// not the underlying source files; this check does not inspect those files.
#[derive(Clone, Copy)]
pub struct OfficialArtifactBytes<'a> {
    pub source_pin_preimage: &'a [u8],
    pub executable: &'a [u8],
    pub spec: &'a [u8],
    /// Must equal the existing serde_json canonical registration encoding byte-for-byte.
    pub registration: &'a [u8],
}

/// Bytes to sign with the independently held operator key. This is not a release
/// admission or an assertion that the declared route really reaches the provider.
pub fn official_declaration_signing_bytes(
    declaration: &OfficialVendorDeclaration,
) -> Result<Vec<u8>> {
    let declaration_sha = digest(serde_json::to_vec(declaration)?);
    Ok(crate::attestation::fields(
        "identitybench-v6/audit-official-endpoint-declaration/v1",
        &[&declaration_sha],
    ))
}

/// The supplied preimage can itself be a composite of digests; the verifier does not
/// read the files named by it or determine that the signer is authorized.
#[derive(Debug, Clone, Serialize)]
pub struct AuthenticatedOfficialEndpointEvidence {
    pub binding: OfficialEndpointBinding,
    pub source_pin_preimage_verified: bool,
    pub source_files_verified: bool,
    pub account_terms_verified: bool,
}

/// Authenticate the declaration with an independently supplied trusted public key and
/// compare retained bytes to the existing pins. Key enrollment and authorization are
/// the caller's responsibility: a signature alone cannot establish their trust.
/// No claim is made about provider identity, account terms, TLS, source-file contents,
/// isolation, timing, or clean-room eligibility.
pub fn verify_authenticated_official_endpoint(
    private_base_url: &str,
    declaration: &OfficialVendorDeclaration,
    registration: &EndpointAuditRegistration,
    pins: &TrustedOfficialPins,
    trusted_public_key: &[u8; 32],
    signature: &OfficialDeclarationSignature,
    bytes: &OfficialArtifactBytes<'_>,
) -> Result<AuthenticatedOfficialEndpointEvidence> {
    let mut binding =
        check_official_endpoint_binding(private_base_url, declaration, registration, pins)?;
    crate::attestation::verify_signature(
        trusted_public_key,
        &official_declaration_signing_bytes(declaration)?,
        &signature.signature_hex,
    )
    .map_err(|_| anyhow::anyhow!("official endpoint signature verification failed"))?;
    ensure!(
        digest(bytes.source_pin_preimage) == pins.source_sha256
            && digest(bytes.executable) == pins.binary_sha256
            && digest(bytes.spec) == pins.spec_sha256
            && bytes.registration == serde_json::to_vec(registration)?
            && digest(bytes.registration) == pins.registration_sha256,
        "official endpoint artifact bytes differ from pins"
    );
    binding.operator_attestation_authenticated = true;
    binding.artifact_bytes_verified = true;
    Ok(AuthenticatedOfficialEndpointEvidence {
        binding,
        source_pin_preimage_verified: true,
        source_files_verified: false,
        account_terms_verified: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::endpoint_evidence::ENDPOINT_AUDIT_PROTOTYPE;
    use serde_json::json;

    fn fixture() -> (
        String,
        EndpointAuditRegistration,
        OfficialVendorDeclaration,
        TrustedOfficialPins,
    ) {
        let url = "https://api.x.ai/v1".to_owned();
        let route = digest(&url);
        let registration = EndpointAuditRegistration {
            transport: ENDPOINT_AUDIT_PROTOTYPE.into(),
            session_id: "a".repeat(64),
            vendor: "xai".into(),
            requested_model: "fixture-request".into(),
            served_model: "fixture-served".into(),
            effort: "transport_default".into(),
            fingerprint: json!({"route_sha256":route,"provider":"openai_compatible_endpoint","transport_class":"openai_compatible_endpoint","transport_mode":"chat_nonstreaming","effort":"transport_default","max_adapter_retries":0,"requested_output_tokens":128,"per_call_timeout_s":30, "model":"fixture-request", "expected_served_models":["fixture-served"], "ranked_admission":false}),
        };
        let registration_sha256 = digest(serde_json::to_vec(&registration).unwrap());
        let declaration = OfficialVendorDeclaration {
            schema: "identitybench.v6.audit-official-vendor-declaration.prototype.v1".into(),
            vendor: "xai".into(),
            requested_model: registration.requested_model.clone(),
            served_model: registration.served_model.clone(),
            route_sha256: route,
            source_sha256: "b".repeat(64),
            binary_sha256: "c".repeat(64),
            spec_sha256: "d".repeat(64),
            registration_sha256: registration_sha256.clone(),
        };
        let pins = TrustedOfficialPins {
            declaration_sha256: digest(serde_json::to_vec(&declaration).unwrap()),
            source_sha256: declaration.source_sha256.clone(),
            binary_sha256: declaration.binary_sha256.clone(),
            spec_sha256: declaration.spec_sha256.clone(),
            registration_sha256,
        };
        (url, registration, declaration, pins)
    }

    #[test]
    fn authenticated_declaration_rejects_tampering_untrusted_key_and_wrong_scope() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let (url, registration, mut declaration, mut pins) = fixture();
        let source = b"manifest-or-composite-source-preimage";
        let executable = b"executable";
        let spec = b"spec";
        let registration_bytes = serde_json::to_vec(&registration).unwrap();
        declaration.source_sha256 = digest(source);
        declaration.binary_sha256 = digest(executable);
        declaration.spec_sha256 = digest(spec);
        pins.source_sha256 = declaration.source_sha256.clone();
        pins.binary_sha256 = declaration.binary_sha256.clone();
        pins.spec_sha256 = declaration.spec_sha256.clone();
        pins.declaration_sha256 = digest(serde_json::to_vec(&declaration).unwrap());
        let trusted = Ed25519KeyPair::from_seed_unchecked(&[1; 32]).unwrap();
        let other = Ed25519KeyPair::from_seed_unchecked(&[2; 32]).unwrap();
        let key: [u8; 32] = trusted.public_key().as_ref().try_into().unwrap();
        let message = official_declaration_signing_bytes(&declaration).unwrap();
        let signature = OfficialDeclarationSignature {
            signature_hex: hex::encode(trusted.sign(&message).as_ref()),
        };
        let bytes = OfficialArtifactBytes {
            source_pin_preimage: source,
            executable,
            spec,
            registration: &registration_bytes,
        };
        let verify = |sig: &OfficialDeclarationSignature, supplied: &OfficialArtifactBytes<'_>| {
            verify_authenticated_official_endpoint(
                &url,
                &declaration,
                &registration,
                &pins,
                &key,
                sig,
                supplied,
            )
        };
        let evidence = verify(&signature, &bytes).unwrap();
        assert!(
            evidence.source_pin_preimage_verified
                && !evidence.source_files_verified
                && !evidence.account_terms_verified
        );
        let result = evidence.binding;
        assert!(result.operator_attestation_authenticated && result.artifact_bytes_verified);
        assert!(
            !result.tls_session_verified
                && !result.provider_identity_verified
                && !result.server_isolation_verified
                && !result.clean_room_eligible
        );
        for altered in [
            OfficialArtifactBytes {
                source_pin_preimage: b"changed",
                ..bytes
            },
            OfficialArtifactBytes {
                executable: b"changed",
                ..bytes
            },
            OfficialArtifactBytes {
                spec: b"changed",
                ..bytes
            },
            OfficialArtifactBytes {
                registration: b"{}",
                ..bytes
            },
        ] {
            assert!(verify(&signature, &altered).is_err());
        }
        let self_signed = OfficialDeclarationSignature {
            signature_hex: hex::encode(other.sign(&message).as_ref()),
        };
        assert!(verify(&self_signed, &bytes).is_err());
        let wrong_scope = crate::attestation::fields(
            "identitybench-v6/run-admission/v1",
            &[&pins.declaration_sha256],
        );
        let wrong_scope = OfficialDeclarationSignature {
            signature_hex: hex::encode(trusted.sign(&wrong_scope).as_ref()),
        };
        assert!(verify(&wrong_scope, &bytes).is_err());
        let mut altered = declaration.clone();
        altered.served_model = "another-model".into();
        assert!(
            verify_authenticated_official_endpoint(
                &url,
                &altered,
                &registration,
                &pins,
                &key,
                &signature,
                &bytes
            )
            .is_err()
        );
        // A substituted declaration and matching caller-supplied pins still require
        // a fresh signature by the independently supplied key.
        let mut substituted = declaration.clone();
        substituted.spec_sha256 = digest(b"other spec");
        let mut substituted_pins = pins.clone();
        substituted_pins.spec_sha256 = substituted.spec_sha256.clone();
        substituted_pins.declaration_sha256 = digest(serde_json::to_vec(&substituted).unwrap());
        let substituted_bytes = OfficialArtifactBytes {
            spec: b"other spec",
            ..bytes
        };
        assert!(
            verify_authenticated_official_endpoint(
                &url,
                &substituted,
                &registration,
                &substituted_pins,
                &key,
                &signature,
                &substituted_bytes
            )
            .is_err()
        );
        let noncanonical = serde_json::to_vec_pretty(&registration).unwrap();
        assert!(
            verify(
                &signature,
                &OfficialArtifactBytes {
                    registration: &noncanonical,
                    ..bytes
                }
            )
            .is_err()
        );
    }
}
