//! Public Dev compact JWS (EdDSA / Ed25519) relying-party boundary.
//! This is a constrained adapter, not complete OIDC discovery or SAML XMLDSig.
use super::{AuthInput, Decision, FederationPolicy, Protocol};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    kid: String,
    typ: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcClaims {
    pub iss: String,
    pub tenant: String,
    pub app: String,
    pub aud: String,
    pub namespace: String,
    pub sub: String,
    pub exp: i64,
}
/// Trust anchors are configured outside the token. The kid is never used as a key URL.
#[derive(Clone)]
pub struct OidcRelyingParty {
    pub policy: FederationPolicy,
    pub public_keys: BTreeMap<String, Vec<u8>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestContext {
    pub now: i64,
    pub managed_device: bool,
    pub mfa: bool,
}
/// The cryptographic host boundary is independent of candidate trust policy.
pub fn verify_token_signature(token: &str, public_keys: &BTreeMap<String, Vec<u8>>) -> bool {
    if token.len() > 16384 {
        return false;
    }
    let parts: Vec<_> = token.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(parts[0]) else {
        return false;
    };
    let Ok(header) = serde_json::from_slice::<Header>(&bytes) else {
        return false;
    };
    if header.alg != "EdDSA" || header.typ != "JWT" {
        return false;
    }
    let Some(key) = public_keys.get(&header.kid) else {
        return false;
    };
    let Ok(signature) = URL_SAFE_NO_PAD.decode(parts[2]) else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, key)
        .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
        .is_ok()
}
impl OidcRelyingParty {
    pub fn verify_and_authenticate(&self, token: &str, ctx: &RequestContext) -> Decision {
        let invalid = || Decision {
            allowed: false,
            reason: "invalid_signed_token".into(),
        };
        if token.len() > 16384 {
            return invalid();
        }
        let parts: Vec<_> = token.split('.').collect();
        if parts.len() != 3 {
            return invalid();
        }
        let Ok(header_bytes) = URL_SAFE_NO_PAD.decode(parts[0]) else {
            return invalid();
        };
        let Ok(header) = serde_json::from_slice::<Header>(&header_bytes) else {
            return invalid();
        };
        if header.alg != "EdDSA" || header.typ != "JWT" {
            return invalid();
        }
        let Some(key) = self.public_keys.get(&header.kid) else {
            return invalid();
        };
        let Ok(signature) = URL_SAFE_NO_PAD.decode(parts[2]) else {
            return invalid();
        };
        let signed = format!("{}.{}", parts[0], parts[1]);
        if UnparsedPublicKey::new(&ED25519, key)
            .verify(signed.as_bytes(), &signature)
            .is_err()
        {
            return invalid();
        }
        let Ok(payload) = URL_SAFE_NO_PAD.decode(parts[1]) else {
            return invalid();
        };
        let Ok(claims) = serde_json::from_slice::<OidcClaims>(&payload) else {
            return invalid();
        };
        let input = AuthInput {
            protocol: Protocol::Oidc,
            issuer: claims.iss,
            tenant: claims.tenant,
            application: claims.app,
            audience: claims.aud,
            namespace: claims.namespace,
            claims: BTreeMap::from([("sub".into(), claims.sub)]),
            key: header.kid,
            signature_valid: true,
            now: ctx.now,
            not_before: 0,
            expires_at: claims.exp,
            managed_device: ctx.managed_device,
            mfa: ctx.mfa,
        };
        self.policy.authenticate(&input)
    }
}

/// Reproducible fixture signer. Its public, non-secret test seed is not a deployment key.
pub fn fixture_sign(
    claims: &OidcClaims,
    kid: &str,
    seed: &[u8; 32],
) -> Result<(String, Vec<u8>), String> {
    use ring::signature::{Ed25519KeyPair, KeyPair};
    let key = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| "invalid fixture seed")?;
    let header = serde_json::json!({"alg":"EdDSA","kid":kid,"typ":"JWT"});
    let encoded_header =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).map_err(|e| e.to_string())?);
    let encoded_payload =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).map_err(|e| e.to_string())?);
    let signed = format!("{encoded_header}.{encoded_payload}");
    let token = format!(
        "{signed}.{}",
        URL_SAFE_NO_PAD.encode(key.sign(signed.as_bytes()).as_ref())
    );
    Ok((token, key.public_key().as_ref().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::reference_resources;
    #[test]
    fn rfc8032_empty_message_vector_verifies() {
        let public =
            hex::decode("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
                .unwrap();
        let signature = hex::decode("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b").unwrap();
        assert!(
            UnparsedPublicKey::new(&ED25519, public)
                .verify(b"", &signature)
                .is_ok()
        );
    }
    #[test]
    fn verifies_signed_oidc_and_rejects_tampering_and_wrong_key() {
        let policy: FederationPolicy =
            serde_json::from_value(reference_resources()["oidc_policy"].clone()).unwrap();
        let claims = OidcClaims {
            iss: "idp".into(),
            tenant: "t1".into(),
            app: "app".into(),
            aud: "app".into(),
            namespace: "workforce".into(),
            sub: "alice".into(),
            exp: 50,
        };
        let (token, public) = fixture_sign(&claims, "new", &[7; 32]).unwrap();
        let mut rp = OidcRelyingParty {
            policy,
            public_keys: BTreeMap::from([("new".into(), public)]),
        };
        let context = RequestContext {
            now: 15,
            managed_device: true,
            mfa: true,
        };
        assert!(rp.verify_and_authenticate(&token, &context).allowed);
        let (altered, _) = fixture_sign(
            &OidcClaims {
                aud: "other".into(),
                ..claims.clone()
            },
            "new",
            &[8; 32],
        )
        .unwrap();
        assert_eq!(
            rp.verify_and_authenticate(&altered, &context).reason,
            "invalid_signed_token"
        );
        let (wrong_aud, _) = fixture_sign(
            &OidcClaims {
                aud: "other".into(),
                ..claims
            },
            "new",
            &[7; 32],
        )
        .unwrap();
        assert!(!rp.verify_and_authenticate(&wrong_aud, &context).allowed);
        rp.public_keys.clear();
        assert!(!rp.verify_and_authenticate(&token, &context).allowed);
    }
}
