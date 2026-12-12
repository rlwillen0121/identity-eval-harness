//! Offline route declaration binding only. This module performs no networking or admission.
use super::{
    CONDITIONAL_DESIGNER_VENDORS,
    endpoint_evidence::{ENDPOINT_AUDIT_PROTOTYPE, EndpointAuditRegistration},
};
use crate::protocol::digest;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use url::Url;

/// A declaration without a URL or credential; authenticate its digest outside this module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficialVendorDeclaration {
    pub schema: String,
    pub vendor: String,
    pub requested_model: String,
    pub served_model: String,
    pub route_sha256: String,
    pub source_sha256: String,
    pub binary_sha256: String,
    pub spec_sha256: String,
    pub registration_sha256: String,
}

/// Digest pins obtained independently from the proposed declaration and registration.
#[derive(Debug, Clone)]
pub struct TrustedOfficialPins {
    pub declaration_sha256: String,
    pub source_sha256: String,
    pub binary_sha256: String,
    pub spec_sha256: String,
    pub registration_sha256: String,
}

/// A local binding check. None of these fields authorizes an audit or verifies TLS on the wire.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OfficialEndpointBinding {
    pub schema: &'static str,
    pub declaration_sha256: String,
    pub route_sha256: String,
    pub tls_session_verified: bool,
    pub operator_attestation_authenticated: bool,
    pub artifact_bytes_verified: bool,
    pub provider_identity_verified: bool,
    pub server_isolation_verified: bool,
    pub clean_room_eligible: bool,
}

fn sha(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Compare an independently authenticated declaration and pins to the proposed private route.
/// The caller must verify declaration signatures, artifact bytes, TLS, account/data-use terms,
/// and clean-room isolation separately. Error messages never include the route or credentials.
/// xAI's explicitly documented API hosts are the only supported origin family in this prototype.
pub fn check_official_endpoint_binding(
    private_base_url: &str,
    declaration: &OfficialVendorDeclaration,
    registration: &EndpointAuditRegistration,
    pins: &TrustedOfficialPins,
) -> Result<OfficialEndpointBinding> {
    let url =
        Url::parse(private_base_url).map_err(|_| anyhow::anyhow!("invalid official endpoint"))?;
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.port_or_known_default() == Some(443)
            && matches!(url.host_str(), Some("api.x.ai" | "us.api.x.ai"))
            && matches!(url.path(), "/v1" | "/v1/"),
        "unapproved official endpoint"
    );
    let route_sha = digest(url.as_str().trim_end_matches('/'));
    let declaration_sha = digest(serde_json::to_vec(declaration)?);
    ensure!(
        declaration.schema == "identitybench.v6.audit-official-vendor-declaration.prototype.v1"
            && declaration.vendor == "xai"
            && !CONDITIONAL_DESIGNER_VENDORS.contains(&declaration.vendor.as_str())
            && registration.transport == ENDPOINT_AUDIT_PROTOTYPE
            && declaration.vendor == registration.vendor
            && declaration.requested_model == registration.requested_model
            && declaration.served_model == registration.served_model
            && !declaration.requested_model.is_empty()
            && !declaration.served_model.is_empty()
            && declaration.route_sha256 == route_sha
            && registration.fingerprint["route_sha256"] == route_sha
            && registration.fingerprint["model"] == declaration.requested_model
            && registration.fingerprint["expected_served_models"]
                == serde_json::json!([declaration.served_model])
            && registration.fingerprint["provider"] == "openai_compatible_endpoint"
            && registration.fingerprint["transport_class"] == "openai_compatible_endpoint"
            && registration.fingerprint["transport_mode"] == "chat_nonstreaming"
            && registration.fingerprint["effort"] == registration.effort
            && registration.fingerprint["max_adapter_retries"] == 0
            && registration.fingerprint["requested_output_tokens"]
                .as_u64()
                .is_some_and(|v| v > 0)
            && registration.fingerprint["per_call_timeout_s"]
                .as_u64()
                .is_some_and(|v| v > 0)
            && registration.fingerprint["ranked_admission"] == false,
        "official endpoint declaration does not bind registration"
    );
    let registration_sha = digest(serde_json::to_vec(registration)?);
    ensure!(
        [
            &pins.declaration_sha256,
            &pins.source_sha256,
            &pins.binary_sha256,
            &pins.spec_sha256,
            &pins.registration_sha256
        ]
        .into_iter()
        .all(|v| sha(v))
            && declaration_sha == pins.declaration_sha256
            && registration_sha == pins.registration_sha256
            && declaration.registration_sha256 == registration_sha
            && declaration.source_sha256 == pins.source_sha256
            && declaration.binary_sha256 == pins.binary_sha256
            && declaration.spec_sha256 == pins.spec_sha256,
        "official endpoint pin mismatch"
    );
    Ok(OfficialEndpointBinding {
        schema: "identitybench.v6.audit-official-endpoint-binding.prototype.v1",
        declaration_sha256: declaration_sha,
        route_sha256: route_sha,
        tls_session_verified: false,
        operator_attestation_authenticated: false,
        artifact_bytes_verified: false,
        provider_identity_verified: false,
        server_isolation_verified: false,
        clean_room_eligible: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn official_binding_is_exact_and_never_an_admission() {
        let (url, registration, declaration, pins) = fixture();
        let result =
            check_official_endpoint_binding(&url, &declaration, &registration, &pins).unwrap();
        assert!(
            !result.tls_session_verified
                && !result.operator_attestation_authenticated
                && !result.provider_identity_verified
                && !result.server_isolation_verified
                && !result.clean_room_eligible
        );
        let public = serde_json::to_string(&result).unwrap();
        assert!(!public.contains("api.x.ai"));
        for candidate in [
            "http://api.x.ai/v1",
            "https://api.x.ai.example/v1",
            "https://api.x.ai@evil.example/v1",
            "https://api.x.ai:444/v1",
            "https://api.x.ai/v1?token=fixture",
            "https://api.x.ai/v1#fixture",
            "https://api.x.ai/other",
        ] {
            let err =
                check_official_endpoint_binding(candidate, &declaration, &registration, &pins)
                    .unwrap_err()
                    .to_string();
            assert!(!err.contains(candidate));
        }
        let mut altered = registration.clone();
        altered.vendor = "openai".into();
        assert!(check_official_endpoint_binding(&url, &declaration, &altered, &pins).is_err());
        altered = registration.clone();
        altered.fingerprint["expected_served_models"] = json!(["wrong"]);
        assert!(check_official_endpoint_binding(&url, &declaration, &altered, &pins).is_err());
        let mut bad = declaration.clone();
        bad.source_sha256 = "e".repeat(64);
        assert!(check_official_endpoint_binding(&url, &bad, &registration, &pins).is_err());
        let mut changed = pins.clone();
        changed.binary_sha256 = "e".repeat(64);
        assert!(
            check_official_endpoint_binding(&url, &declaration, &registration, &changed).is_err()
        );
        let mut wrong = registration.clone();
        wrong.transport = "process_boundary".into();
        assert!(check_official_endpoint_binding(&url, &declaration, &wrong, &pins).is_err());
    }
}
