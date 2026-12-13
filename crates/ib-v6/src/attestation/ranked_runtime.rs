//! Seal-authority attestation of an independently reviewed alternate runtime.
//! Signatures authenticate the issuer's review claim, not reviewer judgment.
use super::{
    VerifiedSeal, fields, payload_sha256, read_operator_key, require_digests, verify_signature,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

const DOMAIN: &str = "identitybench-v6/ranked-runtime-compatibility/v1";
pub const REVIEW_SCOPE: &str = "transport_only_independently_reviewed";
pub const SECURITY_MAINTENANCE_SCOPE: &str = "security_maintenance_independently_reviewed";

fn reviewed_scope(scope: &str) -> bool {
    matches!(scope, REVIEW_SCOPE | SECURITY_MAINTENANCE_SCOPE)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RankedRuntimePayload {
    pub seal_payload_sha256: String,
    pub baseline_driver_sha256: String,
    pub candidate_runtime_sha256: String,
    pub candidate_source_manifest_sha256: String,
    pub transport: String,
    pub review_scope: String,
    pub evidence_sha256: String,
}
/// A bounded, sorted inventory of source paths and content digests, without source contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceManifest {
    pub files: Vec<SourceFile>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFile {
    pub path: String,
    pub sha256: String,
}
/// Commitments to independently reviewed source, build and behavior evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeReview {
    pub seal_payload_sha256: String,
    pub baseline_driver_sha256: String,
    pub baseline_source_manifest_sha256: String,
    pub candidate_runtime_sha256: String,
    pub candidate_source_manifest_sha256: String,
    pub verdict: String,
    pub source_review_sha256: String,
    pub build_review_sha256: String,
    pub behavior_review_sha256: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRankedRuntime {
    pub payload: RankedRuntimePayload,
    pub candidate_source_manifest: SourceManifest,
    pub review: RuntimeReview,
    pub signature_hex: String,
}
impl SourceManifest {
    pub fn validate(&self) -> Result<(), String> {
        if self.files.is_empty() || self.files.len() > 4096 {
            return Err("invalid source manifest size".into());
        }
        let mut previous = "";
        for file in &self.files {
            let path = file.path.as_str();
            if path.len() > 256
                || path <= previous
                || !path
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'_' | b'-' | b'.'))
                || path
                    .split('/')
                    .any(|part| part.is_empty() || (part.starts_with('.') && part != ".cargo"))
            {
                return Err("invalid source manifest path".into());
            }
            require_digests(&[&file.sha256])?;
            previous = path;
        }
        Ok(())
    }
}
pub fn manifest_sha256(manifest: &SourceManifest) -> Result<String, String> {
    manifest.validate()?;
    Ok(payload_sha256(
        &serde_json::to_vec(manifest).map_err(|_| "invalid source manifest")?,
    ))
}
pub fn review_sha256(review: &RuntimeReview) -> Result<String, String> {
    require_digests(&[
        &review.seal_payload_sha256,
        &review.baseline_driver_sha256,
        &review.baseline_source_manifest_sha256,
        &review.candidate_runtime_sha256,
        &review.candidate_source_manifest_sha256,
        &review.source_review_sha256,
        &review.build_review_sha256,
        &review.behavior_review_sha256,
    ])?;
    if !reviewed_scope(&review.verdict) {
        return Err("invalid review verdict".into());
    }
    Ok(payload_sha256(
        &serde_json::to_vec(review).map_err(|_| "invalid review")?,
    ))
}
impl RankedRuntimePayload {
    pub fn validate(&self) -> Result<(), String> {
        require_digests(&[
            &self.seal_payload_sha256,
            &self.baseline_driver_sha256,
            &self.candidate_runtime_sha256,
            &self.candidate_source_manifest_sha256,
            &self.evidence_sha256,
        ])?;
        if !reviewed_scope(&self.review_scope)
            || !matches!(
                self.transport.as_str(),
                "openai_compatible_endpoint" | "cursor_cli" | "agy_cli" | "copilot_cli"
            )
        {
            return Err("invalid ranked runtime scope or transport".into());
        }
        Ok(())
    }
}
pub fn canonical_ranked_runtime(payload: &RankedRuntimePayload) -> Result<Vec<u8>, String> {
    payload.validate()?;
    Ok(fields(
        DOMAIN,
        &[
            &payload.seal_payload_sha256,
            &payload.baseline_driver_sha256,
            &payload.candidate_runtime_sha256,
            &payload.candidate_source_manifest_sha256,
            &payload.transport,
            &payload.review_scope,
            &payload.evidence_sha256,
        ],
    ))
}
fn verify_evidence(
    payload: &RankedRuntimePayload,
    manifest: &SourceManifest,
    review: &RuntimeReview,
    candidate_runtime_sha256: &str,
) -> Result<(), String> {
    if manifest_sha256(manifest)? != payload.candidate_source_manifest_sha256
        || review.verdict != payload.review_scope
        || review_sha256(review)? != payload.evidence_sha256
        || review.seal_payload_sha256 != payload.seal_payload_sha256
        || review.baseline_driver_sha256 != payload.baseline_driver_sha256
        || review.candidate_runtime_sha256 != payload.candidate_runtime_sha256
        || review.candidate_source_manifest_sha256 != payload.candidate_source_manifest_sha256
        || candidate_runtime_sha256 != payload.candidate_runtime_sha256
    {
        return Err("ranked runtime evidence does not match signed claim".into());
    }
    Ok(())
}
/// Signing is an explicit seal-authority operation, not proof of review.
pub fn sign_ranked_runtime(
    payload: RankedRuntimePayload,
    candidate_source_manifest: SourceManifest,
    review: RuntimeReview,
    candidate_runtime_sha256: &str,
    seal_private_path: &Path,
) -> Result<SignedRankedRuntime, String> {
    let bytes = canonical_ranked_runtime(&payload)?;
    verify_evidence(
        &payload,
        &candidate_source_manifest,
        &review,
        candidate_runtime_sha256,
    )?;
    let key = read_operator_key(seal_private_path)?;
    Ok(SignedRankedRuntime {
        payload,
        candidate_source_manifest,
        review,
        signature_hex: hex::encode(key.sign(&bytes).as_ref()),
    })
}
#[derive(Clone, Debug, Serialize)]
pub struct VerifiedRankedRuntime {
    payload_sha256: String,
    seal_payload_sha256: String,
    signature_valid: bool,
    publication_eligible: bool,
}
/// Baseline digests must be derived independently from authenticated seal custody.
pub fn verify_ranked_runtime(
    certificate: &SignedRankedRuntime,
    seal: &VerifiedSeal,
    baseline_driver_sha256: &str,
    baseline_source_manifest_sha256: &str,
    candidate_runtime_sha256: &str,
    transport: &str,
) -> Result<VerifiedRankedRuntime, String> {
    require_digests(&[
        baseline_driver_sha256,
        baseline_source_manifest_sha256,
        candidate_runtime_sha256,
    ])?;
    let bytes = canonical_ranked_runtime(&certificate.payload)?;
    let p = &certificate.payload;
    verify_evidence(
        p,
        &certificate.candidate_source_manifest,
        &certificate.review,
        candidate_runtime_sha256,
    )?;
    if p.seal_payload_sha256 != seal.payload_sha256()
        || p.baseline_driver_sha256 != baseline_driver_sha256
        || certificate.review.baseline_source_manifest_sha256 != baseline_source_manifest_sha256
        || p.transport != transport
    {
        return Err("ranked runtime certificate does not match trusted inputs".into());
    }
    verify_signature(&seal.authority_key, &bytes, &certificate.signature_hex)?;
    Ok(VerifiedRankedRuntime {
        payload_sha256: payload_sha256(&bytes),
        seal_payload_sha256: p.seal_payload_sha256.clone(),
        signature_valid: true,
        publication_eligible: false,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn d(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }
    #[test]
    fn structured_evidence_and_authority_are_bound() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("key");
        let other = dir.path().join("other");
        for (p, b) in [(&key, 1), (&other, 2)] {
            std::fs::write(p, [b; 32]).unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let seal = VerifiedSeal {
            payload_sha256: d(3),
            tier: "v6_lite".into(),
            scoring_revision: "v6".into(),
            sealed_pack_sha256: d(4),
            spec_sha256: d(5),
            signature_valid: true,
            publication_eligible: false,
            authority_key: super::super::operator_public_key(&key).unwrap(),
        };
        let manifest = SourceManifest {
            files: vec![SourceFile {
                path: "crates/main.rs".into(),
                sha256: d(6),
            }],
        };
        let review = RuntimeReview {
            seal_payload_sha256: d(3),
            baseline_driver_sha256: d(7),
            baseline_source_manifest_sha256: d(8),
            candidate_runtime_sha256: d(9),
            candidate_source_manifest_sha256: manifest_sha256(&manifest).unwrap(),
            verdict: REVIEW_SCOPE.into(),
            source_review_sha256: d(10),
            build_review_sha256: d(11),
            behavior_review_sha256: d(12),
        };
        let payload = RankedRuntimePayload {
            seal_payload_sha256: d(3),
            baseline_driver_sha256: d(7),
            candidate_runtime_sha256: d(9),
            candidate_source_manifest_sha256: manifest_sha256(&manifest).unwrap(),
            transport: "cursor_cli".into(),
            review_scope: REVIEW_SCOPE.into(),
            evidence_sha256: review_sha256(&review).unwrap(),
        };
        let sign = |p, m, r, binary: &str, k: &Path| sign_ranked_runtime(p, m, r, binary, k);
        let signed = sign(
            payload.clone(),
            manifest.clone(),
            review.clone(),
            &d(9),
            &key,
        )
        .unwrap();
        let check =
            |c: &SignedRankedRuntime, base: &str, source: &str, binary: &str, transport: &str| {
                verify_ranked_runtime(c, &seal, base, source, binary, transport)
            };
        assert!(check(&signed, &d(7), &d(8), &d(9), "cursor_cli").is_ok());
        assert!(check(&signed, &d(1), &d(8), &d(9), "cursor_cli").is_err());
        assert!(check(&signed, &d(7), &d(1), &d(9), "cursor_cli").is_err());
        assert!(check(&signed, &d(7), &d(8), &d(1), "cursor_cli").is_err());
        assert!(check(&signed, &d(7), &d(8), &d(9), "openai_compatible_endpoint").is_err());
        assert!(
            sign(
                payload.clone(),
                manifest.clone(),
                review.clone(),
                &d(1),
                &key
            )
            .is_err()
        );
        // A maintenance review binds the same sealed inputs with a distinct signed scope.
        let mut maintenance = review.clone();
        maintenance.verdict = "security_maintenance_independently_reviewed".into();
        let mut claim = payload.clone();
        claim.review_scope = maintenance.verdict.clone();
        claim.evidence_sha256 = review_sha256(&maintenance).unwrap();
        let certified = sign(
            claim.clone(),
            manifest.clone(),
            maintenance.clone(),
            &d(9),
            &key,
        )
        .unwrap();
        assert!(check(&certified, &d(7), &d(8), &d(9), "cursor_cli").is_ok());
        assert!(check(&certified, &d(7), &d(8), &d(1), "cursor_cli").is_err());
        assert!(check(&certified, &d(7), &d(8), &d(9), "agy_cli").is_err());
        let mut relabeled = certified.clone();
        relabeled.payload.review_scope = REVIEW_SCOPE.into();
        assert!(check(&relabeled, &d(7), &d(8), &d(9), "cursor_cli").is_err());
        // Even with a correct review digest, the scope and verdict must agree.
        claim.evidence_sha256 = payload.evidence_sha256.clone();
        assert!(sign(claim.clone(), manifest.clone(), review.clone(), &d(9), &key).is_err());
        claim.review_scope = "unreviewed".into();
        assert!(claim.validate().is_err());
        maintenance.verdict = "unreviewed".into();
        assert!(review_sha256(&maintenance).is_err());
        let wrong_key = sign(
            payload.clone(),
            manifest.clone(),
            review.clone(),
            &d(9),
            &other,
        )
        .unwrap();
        assert!(check(&wrong_key, &d(7), &d(8), &d(9), "cursor_cli").is_err());
        let mut altered = signed.clone();
        altered.review.behavior_review_sha256 = d(13);
        assert!(check(&altered, &d(7), &d(8), &d(9), "cursor_cli").is_err());
        altered = signed.clone();
        altered.candidate_source_manifest.files[0].sha256 = d(13);
        assert!(check(&altered, &d(7), &d(8), &d(9), "cursor_cli").is_err());
        altered = signed;
        altered.payload.seal_payload_sha256 = d(13);
        assert!(check(&altered, &d(7), &d(8), &d(9), "cursor_cli").is_err());
        let mut bad = manifest;
        bad.files[0].path = "../secret".into();
        assert!(sign(payload, bad, review, &d(9), &key).is_err());
    }
}
