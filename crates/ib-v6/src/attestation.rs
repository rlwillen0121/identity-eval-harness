//! Offline operator signatures for seed-free seals and run admission receipts.
//! Signatures authenticate claims; they do not prove gate execution, precommit
//! timing, beacon authenticity, replay correctness, or publication eligibility.
pub mod ranked_runtime;

use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

const SEAL_DOMAIN: &str = "identitybench-v6/operator-seal/v1";
const RUN_DOMAIN: &str = "identitybench-v6/run-admission/v1";
const ENTRY_DOMAIN: &str = "identitybench-v6/ranked-entry/v1";

/// Aggregate counts only; private episode IDs and seed material are excluded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageCounts {
    pub companies: u32,
    pub posture_counts: [u32; 3],
    pub active_domain_counts: [u32; 8],
    /// Number of companies with 0..=8 active domains. Ranked scope requires
    /// all companies in bucket 3; this is an operator claim, not replay proof.
    pub active_domain_cardinality_counts: [u32; 9],
    pub industry_pattern_cells: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealPayload {
    pub tier: String,
    pub scoring_revision: String,
    pub beacon_id: String,
    pub beacon_sha256: String,
    pub precommit_sha256: String,
    pub precommit_receipt_sha256: String,
    pub plan_sha256: String,
    pub pack_commitment_sha256: String,
    pub materialization_sha256: String,
    pub episode_sha256: String,
    pub oracle_sha256: String,
    pub spec_sha256: String,
    pub schema_sha256: String,
    pub public_kernel_revision: String,
    pub generator_revision: String,
    pub replay_revision: String,
    pub reference_tool_revision: String,
    pub coverage_sha256: String,
    pub counts: CoverageCounts,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunAdmissionPayload {
    pub tier: String,
    pub scoring_revision: String,
    /// Digest of the exact canonical signed seal payload.
    pub seal_payload_sha256: String,
    pub run_fingerprint_sha256: String,
    pub binary_sha256: String,
    pub prompt_stack_sha256: String,
    pub schema_abi_sha256: String,
    pub compaction_sha256: String,
    pub meter_sha256: String,
    pub model_revision: String,
    pub effort: String,
    pub sampling_sha256: String,
    pub transport_sha256: String,
    pub probe_receipt_sha256: String,
    pub admission_receipt_sha256: String,
    pub reservation_ledger_sha256: String,
}
/// A completed ranked tier entry: the manifest digest over its registration records, tier
/// ledger and every slot payload, tied to the admission and the registration anchor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryCommitmentPayload {
    pub tier: String,
    pub scoring_revision: String,
    pub seal_payload_sha256: String,
    pub admission_payload_sha256: String,
    pub anchor_sha256: String,
    pub entry_bundle_sha256: String,
    /// `process_boundary`, `scripted_dry_run` or the unit-test `test_fixture`.
    pub transport_class: String,
    pub slots: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedEntry {
    pub payload: EntryCommitmentPayload,
    pub signature_hex: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedSeal {
    pub payload: SealPayload,
    pub signature_hex: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRunAdmission {
    pub payload: RunAdmissionPayload,
    pub signature_hex: String,
}
pub(crate) fn digest_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
pub(crate) fn token_valid(value: &str) -> bool {
    !value.is_empty()
        && !value.contains("://")
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b':' | b'/'))
}
fn validate_tier(tier: &str) -> Result<u32, String> {
    match tier {
        "v6_lite" => Ok(24),
        "v6_deep" => Ok(72),
        _ => Err("invalid ranked tier".into()),
    }
}
fn require_digests(values: &[&str]) -> Result<(), String> {
    if values.iter().all(|v| digest_valid(v)) {
        Ok(())
    } else {
        Err("invalid digest".into())
    }
}
fn require_tokens(values: &[&str]) -> Result<(), String> {
    if values.iter().all(|v| token_valid(v)) {
        Ok(())
    } else {
        Err("invalid identifier".into())
    }
}
impl SealPayload {
    pub fn validate(&self) -> Result<(), String> {
        let n = validate_tier(&self.tier)?;
        require_tokens(&[
            &self.scoring_revision,
            &self.beacon_id,
            &self.public_kernel_revision,
            &self.generator_revision,
            &self.replay_revision,
            &self.reference_tool_revision,
        ])?;
        require_digests(&[
            &self.beacon_sha256,
            &self.precommit_sha256,
            &self.precommit_receipt_sha256,
            &self.plan_sha256,
            &self.pack_commitment_sha256,
            &self.materialization_sha256,
            &self.episode_sha256,
            &self.oracle_sha256,
            &self.spec_sha256,
            &self.schema_sha256,
            &self.coverage_sha256,
        ])?;
        let sum: u64 = self
            .counts
            .active_domain_counts
            .iter()
            .map(|x| u64::from(*x))
            .sum();
        let mut expected_cardinalities = [0; 9];
        expected_cardinalities[3] = n;
        if self.counts.companies != n
            || self.counts.active_domain_cardinality_counts != expected_cardinalities
            || self.counts.industry_pattern_cells != 24
            || self.counts.posture_counts != [n / 3; 3]
            || self.counts.active_domain_counts.contains(&0)
            || self.counts.active_domain_counts.iter().any(|x| *x > n)
            // Aggregate seals cannot widen the three-domain ranked contract.
            // Exact per-company cardinality is checked by the inventory gate.
            || sum != 3 * u64::from(n)
        {
            return Err("invalid aggregate coverage counts".into());
        }
        Ok(())
    }
}
impl RunAdmissionPayload {
    pub fn validate(&self) -> Result<(), String> {
        validate_tier(&self.tier)?;
        require_tokens(&[&self.scoring_revision, &self.model_revision, &self.effort])?;
        require_digests(&[
            &self.seal_payload_sha256,
            &self.run_fingerprint_sha256,
            &self.binary_sha256,
            &self.prompt_stack_sha256,
            &self.schema_abi_sha256,
            &self.compaction_sha256,
            &self.meter_sha256,
            &self.sampling_sha256,
            &self.transport_sha256,
            &self.probe_receipt_sha256,
            &self.admission_receipt_sha256,
            &self.reservation_ledger_sha256,
        ])
    }
}
// Length-prefixing avoids ambiguous encodings; a fixed field order and domain
// string make the signed bytes reproducible across JSON serializers.
fn field(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    out.extend_from_slice(value.as_bytes());
}
pub(crate) fn fields(domain: &str, values: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    field(&mut out, domain);
    for value in values {
        field(&mut out, value);
    }
    out
}
pub fn canonical_seal(payload: &SealPayload) -> Result<Vec<u8>, String> {
    payload.validate()?;
    let mut out = fields(
        SEAL_DOMAIN,
        &[
            &payload.tier,
            &payload.scoring_revision,
            &payload.beacon_id,
            &payload.beacon_sha256,
            &payload.precommit_sha256,
            &payload.precommit_receipt_sha256,
            &payload.plan_sha256,
            &payload.pack_commitment_sha256,
            &payload.materialization_sha256,
            &payload.episode_sha256,
            &payload.oracle_sha256,
            &payload.spec_sha256,
            &payload.schema_sha256,
            &payload.public_kernel_revision,
            &payload.generator_revision,
            &payload.replay_revision,
            &payload.reference_tool_revision,
            &payload.coverage_sha256,
        ],
    );
    for n in [payload.counts.companies]
        .into_iter()
        .chain(payload.counts.posture_counts)
        .chain(payload.counts.active_domain_counts)
        .chain(payload.counts.active_domain_cardinality_counts)
        .chain([payload.counts.industry_pattern_cells])
    {
        out.extend_from_slice(&n.to_be_bytes());
    }
    Ok(out)
}
impl EntryCommitmentPayload {
    pub fn validate(&self) -> Result<(), String> {
        let n = validate_tier(&self.tier)?;
        require_tokens(&[&self.scoring_revision])?;
        require_digests(&[
            &self.seal_payload_sha256,
            &self.admission_payload_sha256,
            &self.anchor_sha256,
            &self.entry_bundle_sha256,
        ])?;
        if !crate::preflight::ADMISSION_CLASSES.contains(&self.transport_class.as_str())
            || self.slots != n
        {
            return Err("invalid entry class or slot count".into());
        }
        Ok(())
    }
}
pub fn canonical_entry(payload: &EntryCommitmentPayload) -> Result<Vec<u8>, String> {
    payload.validate()?;
    let mut out = fields(
        ENTRY_DOMAIN,
        &[
            &payload.tier,
            &payload.scoring_revision,
            &payload.seal_payload_sha256,
            &payload.admission_payload_sha256,
            &payload.anchor_sha256,
            &payload.entry_bundle_sha256,
            &payload.transport_class,
        ],
    );
    out.extend_from_slice(&payload.slots.to_be_bytes());
    Ok(out)
}
pub fn canonical_run_admission(payload: &RunAdmissionPayload) -> Result<Vec<u8>, String> {
    payload.validate()?;
    Ok(fields(
        RUN_DOMAIN,
        &[
            &payload.tier,
            &payload.scoring_revision,
            &payload.seal_payload_sha256,
            &payload.run_fingerprint_sha256,
            &payload.binary_sha256,
            &payload.prompt_stack_sha256,
            &payload.schema_abi_sha256,
            &payload.compaction_sha256,
            &payload.meter_sha256,
            &payload.model_revision,
            &payload.effort,
            &payload.sampling_sha256,
            &payload.transport_sha256,
            &payload.probe_receipt_sha256,
            &payload.admission_receipt_sha256,
            &payload.reservation_ledger_sha256,
        ],
    ))
}
pub fn payload_sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
/// Identity of a tier's sealed ranked pack: SHA-256 of the exact materialized
/// pack bytes, lowercase hex. A seal carries it as `materialization_sha256`, and
/// a run is admitted only against a pack file that reproduces it.
pub fn sealed_pack_digest(pack_bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(pack_bytes))
}

/// A caller must independently obtain these values from its trusted precommit,
/// beacon, and expected exact seal, not from the envelope being checked.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealExpectations {
    pub tier: String,
    pub scoring_revision: String,
    pub payload_sha256: String,
    pub precommit_sha256: String,
    pub beacon_sha256: String,
}
/// Constructible only by successful verification in this module. It establishes
/// cryptographic identity, not independent verification of the signed claims.
#[derive(Clone, Debug, Serialize)]
pub struct VerifiedSeal {
    payload_sha256: String,
    tier: String,
    scoring_revision: String,
    sealed_pack_sha256: String,
    spec_sha256: String,
    signature_valid: bool,
    publication_eligible: bool,
    #[serde(skip)]
    authority_key: [u8; 32],
}
impl VerifiedSeal {
    /// The signed digest of the specification the tier was sealed under.
    pub fn spec_sha256(&self) -> &str {
        &self.spec_sha256
    }
    pub fn payload_sha256(&self) -> &str {
        &self.payload_sha256
    }
    pub fn tier(&self) -> &str {
        &self.tier
    }
    pub fn scoring_revision(&self) -> &str {
        &self.scoring_revision
    }
    /// The signed `materialization_sha256`; compare with [`sealed_pack_digest`].
    pub fn sealed_pack_digest(&self) -> &str {
        &self.sealed_pack_sha256
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct VerifiedRunAdmission {
    payload_sha256: String,
    seal_payload_sha256: String,
    signature_valid: bool,
    publication_eligible: bool,
    // What a ranked slot binds to; not part of the printed verification result.
    #[serde(skip)]
    tier: String,
    #[serde(skip)]
    run_fingerprint_sha256: String,
}
impl VerifiedRunAdmission {
    pub fn payload_sha256(&self) -> &str {
        &self.payload_sha256
    }
    pub fn seal_payload_sha256(&self) -> &str {
        &self.seal_payload_sha256
    }
    pub fn run_fingerprint_sha256(&self) -> &str {
        &self.run_fingerprint_sha256
    }
    /// The tie a ranked slot carries to this admission.
    pub fn ranked_binding(&self) -> RankedBinding {
        RankedBinding {
            tier: self.tier.clone(),
            admission_payload_sha256: self.payload_sha256.clone(),
            seal_payload_sha256: self.seal_payload_sha256.clone(),
            run_fingerprint_sha256: self.run_fingerprint_sha256.clone(),
        }
    }
}
/// A ranked slot's tie to a verified run admission. It has private fields, no constructor
/// and no deserializer: the only source is [`VerifiedRunAdmission::ranked_binding`], so a
/// slot cannot call itself ranked without a signature this module checked. Like the
/// admission, it authenticates a claim and makes nothing publication eligible.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RankedBinding {
    tier: String,
    admission_payload_sha256: String,
    seal_payload_sha256: String,
    run_fingerprint_sha256: String,
}
impl RankedBinding {
    pub fn tier(&self) -> &str {
        &self.tier
    }
    pub fn admission_payload_sha256(&self) -> &str {
        &self.admission_payload_sha256
    }
    pub fn seal_payload_sha256(&self) -> &str {
        &self.seal_payload_sha256
    }
    pub fn run_fingerprint_sha256(&self) -> &str {
        &self.run_fingerprint_sha256
    }
}
pub(crate) fn verify_signature(
    key: &[u8; 32],
    bytes: &[u8],
    signature_hex: &str,
) -> Result<(), String> {
    if signature_hex.len() != 128
        || !signature_hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid signature encoding".into());
    }
    let signature = hex::decode(signature_hex).map_err(|_| "invalid signature encoding")?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(bytes, &signature)
        .map_err(|_| "signature verification failed".into())
}
pub fn verify_seal(
    seal: &SignedSeal,
    pinned_public_key: &[u8; 32],
    expected: &SealExpectations,
) -> Result<VerifiedSeal, String> {
    require_digests(&[
        &expected.payload_sha256,
        &expected.precommit_sha256,
        &expected.beacon_sha256,
    ])?;
    let bytes = canonical_seal(&seal.payload)?;
    let digest = payload_sha256(&bytes);
    if seal.payload.tier != expected.tier
        || seal.payload.scoring_revision != expected.scoring_revision
        || digest != expected.payload_sha256
        || seal.payload.precommit_sha256 != expected.precommit_sha256
        || seal.payload.beacon_sha256 != expected.beacon_sha256
    {
        return Err("seal does not match externally pinned expectations".into());
    }
    verify_signature(pinned_public_key, &bytes, &seal.signature_hex)?;
    Ok(VerifiedSeal {
        payload_sha256: digest,
        tier: seal.payload.tier.clone(),
        scoring_revision: seal.payload.scoring_revision.clone(),
        sealed_pack_sha256: seal.payload.materialization_sha256.clone(),
        authority_key: *pinned_public_key,
        spec_sha256: seal.payload.spec_sha256.clone(),
        signature_valid: true,
        publication_eligible: false,
    })
}
/// The verified seal and independently expected run fingerprint prevent
/// cross-tier, cross-revision and cross-run substitution.
pub fn verify_run_admission(
    admission: &SignedRunAdmission,
    pinned_public_key: &[u8; 32],
    seal: &VerifiedSeal,
    expected_run_fingerprint_sha256: &str,
) -> Result<VerifiedRunAdmission, String> {
    if !digest_valid(expected_run_fingerprint_sha256) {
        return Err("invalid expected run fingerprint".into());
    }
    let bytes = canonical_run_admission(&admission.payload)?;
    if admission.payload.tier != seal.tier
        || admission.payload.scoring_revision != seal.scoring_revision
        || admission.payload.seal_payload_sha256 != seal.payload_sha256
        || admission.payload.run_fingerprint_sha256 != expected_run_fingerprint_sha256
    {
        return Err("admission does not match verified seal or expected run".into());
    }
    verify_signature(pinned_public_key, &bytes, &admission.signature_hex)?;
    Ok(VerifiedRunAdmission {
        payload_sha256: payload_sha256(&bytes),
        seal_payload_sha256: seal.payload_sha256.clone(),
        signature_valid: true,
        publication_eligible: false,
        tier: seal.tier.clone(),
        run_fingerprint_sha256: expected_run_fingerprint_sha256.to_owned(),
    })
}
/// Constructible only by [`verify_entry`]. Authenticates the operator's claim over the entry
/// bundle; it makes nothing publication eligible.
#[derive(Clone, Debug, Serialize)]
pub struct VerifiedEntry {
    payload_sha256: String,
    transport_class: String,
    signature_valid: bool,
    publication_eligible: bool,
}
impl VerifiedEntry {
    pub fn payload_sha256(&self) -> &str {
        &self.payload_sha256
    }
    pub fn transport_class(&self) -> &str {
        &self.transport_class
    }
}
/// The admission, anchor and recomputed bundle digest are obtained independently by the
/// caller; the entry must name exactly those.
pub fn verify_entry(
    entry: &SignedEntry,
    pinned_public_key: &[u8; 32],
    admission: &VerifiedRunAdmission,
    expected_anchor_sha256: &str,
    expected_entry_bundle_sha256: &str,
) -> Result<VerifiedEntry, String> {
    let bytes = canonical_entry(&entry.payload)?;
    if entry.payload.tier != admission.tier
        || entry.payload.seal_payload_sha256 != admission.seal_payload_sha256
        || entry.payload.admission_payload_sha256 != admission.payload_sha256
        || entry.payload.anchor_sha256 != expected_anchor_sha256
        || entry.payload.entry_bundle_sha256 != expected_entry_bundle_sha256
    {
        return Err("entry does not match verified admission, anchor or bundle".into());
    }
    verify_signature(pinned_public_key, &bytes, &entry.signature_hex)?;
    Ok(VerifiedEntry {
        payload_sha256: payload_sha256(&bytes),
        transport_class: entry.payload.transport_class.clone(),
        signature_valid: true,
        publication_eligible: false,
    })
}
pub fn sign_entry(
    payload: EntryCommitmentPayload,
    operator_private_path: &Path,
) -> Result<SignedEntry, String> {
    let bytes = canonical_entry(&payload)?;
    let key = read_operator_key(operator_private_path)?;
    Ok(SignedEntry {
        payload,
        signature_hex: hex::encode(key.sign(&bytes).as_ref()),
    })
}
/// A 32-byte raw Ed25519 seed in an owner-only regular file. Never returns the
/// path, key contents or OS error in diagnostics. The caller supplies the file.
#[cfg(unix)]
pub(crate) fn read_operator_key(path: &Path) -> Result<Ed25519KeyPair, String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let err = || "operator key file unavailable or insecure".to_string();
    let before = fs::symlink_metadata(path).map_err(|_| err())?;
    if !before.file_type().is_file()
        || before.permissions().mode() & 0o077 != 0
        || before.len() != 32
    {
        return Err(err());
    }
    let mut file = File::open(path).map_err(|_| err())?;
    let after = file.metadata().map_err(|_| err())?;
    if !after.file_type().is_file()
        || after.permissions().mode() & 0o077 != 0
        || after.len() != 32
        || before.dev() != after.dev()
        || before.ino() != after.ino()
    {
        return Err(err());
    }
    let mut seed = [0u8; 32];
    if file.read_exact(&mut seed).is_err() {
        seed.fill(0);
        return Err(err());
    }
    let key =
        Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| "invalid operator key".to_string());
    seed.fill(0);
    key
}
#[cfg(not(unix))]
pub(crate) fn read_operator_key(_path: &Path) -> Result<Ed25519KeyPair, String> {
    Err("operator key file protection unsupported on this platform".into())
}
pub fn sign_seal(payload: SealPayload, operator_private_path: &Path) -> Result<SignedSeal, String> {
    let bytes = canonical_seal(&payload)?;
    let key = read_operator_key(operator_private_path)?;
    Ok(SignedSeal {
        payload,
        signature_hex: hex::encode(key.sign(&bytes).as_ref()),
    })
}
pub fn sign_run_admission(
    payload: RunAdmissionPayload,
    operator_private_path: &Path,
) -> Result<SignedRunAdmission, String> {
    let bytes = canonical_run_admission(&payload)?;
    let key = read_operator_key(operator_private_path)?;
    Ok(SignedRunAdmission {
        payload,
        signature_hex: hex::encode(key.sign(&bytes).as_ref()),
    })
}
/// Derive a public pin from a private seed file without exposing the seed.
pub fn operator_public_key(operator_private_path: &Path) -> Result<[u8; 32], String> {
    let key = read_operator_key(operator_private_path)?;
    key.public_key()
        .as_ref()
        .try_into()
        .map_err(|_| "invalid operator public key".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn digest(i: u8) -> String {
        format!("{i:02x}").repeat(32)
    }
    fn seal() -> SealPayload {
        SealPayload {
            tier: "v6_lite".into(),
            scoring_revision: "v6-draft7".into(),
            beacon_id: "fixture-round-1".into(),
            beacon_sha256: digest(1),
            precommit_sha256: digest(2),
            precommit_receipt_sha256: digest(3),
            plan_sha256: digest(4),
            pack_commitment_sha256: digest(5),
            materialization_sha256: digest(6),
            episode_sha256: digest(7),
            oracle_sha256: digest(8),
            spec_sha256: digest(9),
            schema_sha256: digest(10),
            public_kernel_revision: "fixture-kernel".into(),
            generator_revision: "fixture-generator".into(),
            replay_revision: "fixture-replay".into(),
            reference_tool_revision: "fixture-reference".into(),
            coverage_sha256: digest(11),
            counts: CoverageCounts {
                companies: 24,
                posture_counts: [8; 3],
                active_domain_counts: [9; 8],
                active_domain_cardinality_counts: [0, 0, 0, 24, 0, 0, 0, 0, 0],
                industry_pattern_cells: 24,
            },
        }
    }
    #[test]
    fn seal_counts_require_three_domains_per_ranked_company() {
        for (tier, n) in [("v6_lite", 24), ("v6_deep", 72)] {
            let mut payload = seal();
            payload.tier = tier.into();
            payload.counts.companies = n;
            payload.counts.posture_counts = [n / 3; 3];
            payload.counts.active_domain_counts = [n * 3 / 8; 8];
            payload.counts.active_domain_cardinality_counts[3] = n;
            assert!(canonical_seal(&payload).is_ok());
            let valid = payload.clone();
            // A compensating two/four mix still totals 3N but is out of scope.
            payload.counts.active_domain_cardinality_counts[2] = 1;
            payload.counts.active_domain_cardinality_counts[3] = n - 2;
            payload.counts.active_domain_cardinality_counts[4] = 1;
            assert!(canonical_seal(&payload).is_err());
            payload = valid;
            // A single extra active-domain assignment fails, as does an all-four tier.
            payload.counts.active_domain_counts[0] += 1;
            assert!(payload.validate().is_err());
            assert!(canonical_seal(&payload).is_err());
            payload.counts.active_domain_counts = [n / 2; 8];
            assert!(canonical_seal(&payload).is_err());
        }
    }
    #[test]
    fn seal_requires_explicit_cardinality_claim_and_binds_it() {
        let payload = seal();
        let mut value = serde_json::to_value(&payload).unwrap();
        value["counts"]
            .as_object_mut()
            .unwrap()
            .remove("active_domain_cardinality_counts");
        assert!(serde_json::from_value::<SealPayload>(value).is_err());
        let canonical = canonical_seal(&payload).unwrap();
        // This literal representation is part of the canonical signed payload.
        let histogram: Vec<u8> = payload
            .counts
            .active_domain_cardinality_counts
            .iter()
            .flat_map(|count| count.to_be_bytes())
            .collect();
        assert_eq!(
            &canonical[canonical.len() - 40..canonical.len() - 4],
            histogram.as_slice()
        );
    }
    fn admission(seal_digest: String) -> RunAdmissionPayload {
        RunAdmissionPayload {
            tier: "v6_lite".into(),
            scoring_revision: "v6-draft7".into(),
            seal_payload_sha256: seal_digest,
            run_fingerprint_sha256: digest(12),
            binary_sha256: digest(13),
            prompt_stack_sha256: digest(14),
            schema_abi_sha256: digest(15),
            compaction_sha256: digest(16),
            meter_sha256: digest(17),
            model_revision: "fixture-model".into(),
            effort: "medium".into(),
            sampling_sha256: digest(18),
            transport_sha256: digest(19),
            probe_receipt_sha256: digest(20),
            admission_receipt_sha256: digest(21),
            reservation_ledger_sha256: digest(22),
        }
    }
    #[cfg(unix)]
    #[test]
    fn synthetic_sign_verify_tamper_and_replay() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic-seed");
        fs::write(&path, [42u8; 32]).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let public = operator_public_key(&path).unwrap();
        let payload = seal();
        let canonical = canonical_seal(&payload).unwrap();
        assert_eq!(
            payload_sha256(&canonical),
            "de3a7b9689857b770f1b52eb9f341ccfe9cecda0aea211809f8df391c9bbfc78"
        );
        let expected = SealExpectations {
            tier: payload.tier.clone(),
            scoring_revision: payload.scoring_revision.clone(),
            payload_sha256: payload_sha256(&canonical),
            precommit_sha256: payload.precommit_sha256.clone(),
            beacon_sha256: payload.beacon_sha256.clone(),
        };
        let signed = sign_seal(payload, &path).unwrap();
        let verified = verify_seal(&signed, &public, &expected).unwrap();
        assert!(!verified.publication_eligible);
        // The pack a run is admitted against must reproduce the signed digest.
        assert_eq!(verified.sealed_pack_digest(), digest(6));
        assert_eq!(
            sealed_pack_digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_ne!(sealed_pack_digest(b"abc"), sealed_pack_digest(b"abc\n"));
        let run = admission(verified.payload_sha256().into());
        let signed_run = sign_run_admission(run, &path).unwrap();
        let admitted = verify_run_admission(&signed_run, &public, &verified, &digest(12)).unwrap();
        assert!(verify_run_admission(&signed_run, &public, &verified, &digest(23)).is_err());
        // The printed verification result is unchanged. The binding is what a ranked slot
        // carries, and it exists only for an admission that verified.
        assert_eq!(
            serde_json::to_string(&admitted).unwrap(),
            format!(
                r#"{{"payload_sha256":"{}","seal_payload_sha256":"{}","signature_valid":true,"publication_eligible":false}}"#,
                admitted.payload_sha256(),
                verified.payload_sha256()
            )
        );
        let binding = admitted.ranked_binding();
        assert_eq!(binding.tier(), "v6_lite");
        assert_eq!(binding.run_fingerprint_sha256(), digest(12));
        assert_eq!(binding.seal_payload_sha256(), verified.payload_sha256());
        assert_eq!(
            binding.admission_payload_sha256(),
            payload_sha256(&canonical_run_admission(&signed_run.payload).unwrap())
        );
        assert_eq!(
            serde_json::to_string(&binding).unwrap(),
            format!(
                r#"{{"tier":"v6_lite","admission_payload_sha256":"{}","seal_payload_sha256":"{}","run_fingerprint_sha256":"{}"}}"#,
                admitted.payload_sha256(),
                verified.payload_sha256(),
                digest(12)
            )
        );
        let mut tampered = signed.clone();
        tampered.payload.episode_sha256 = digest(24);
        assert!(verify_seal(&tampered, &public, &expected).is_err());
        let mut attacker_expected = expected.clone();
        attacker_expected.payload_sha256 =
            payload_sha256(&canonical_seal(&tampered.payload).unwrap());
        assert!(verify_seal(&tampered, &public, &attacker_expected).is_err());
        let mut altered_signature = signed.clone();
        altered_signature.signature_hex = "00".repeat(64);
        assert!(verify_seal(&altered_signature, &public, &expected).is_err());
        let wrong_key = Ed25519KeyPair::from_seed_unchecked(&[43; 32]).unwrap();
        let wrong: [u8; 32] = wrong_key.public_key().as_ref().try_into().unwrap();
        assert!(verify_seal(&signed, &wrong, &expected).is_err());
        let mut different_expected = expected;
        different_expected.beacon_sha256 = digest(25);
        assert!(verify_seal(&signed, &public, &different_expected).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(sign_seal(seal(), &path).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn entry_signature_binds_admission_anchor_and_bundle() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic-seed");
        fs::write(&path, [42u8; 32]).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let public = operator_public_key(&path).unwrap();
        let payload = seal();
        let expected = SealExpectations {
            tier: payload.tier.clone(),
            scoring_revision: payload.scoring_revision.clone(),
            payload_sha256: payload_sha256(&canonical_seal(&payload).unwrap()),
            precommit_sha256: payload.precommit_sha256.clone(),
            beacon_sha256: payload.beacon_sha256.clone(),
        };
        let verified =
            verify_seal(&sign_seal(payload, &path).unwrap(), &public, &expected).unwrap();
        let signed_run =
            sign_run_admission(admission(verified.payload_sha256().into()), &path).unwrap();
        let admitted = verify_run_admission(&signed_run, &public, &verified, &digest(12)).unwrap();
        let entry = EntryCommitmentPayload {
            tier: "v6_lite".into(),
            scoring_revision: "v6-draft7".into(),
            seal_payload_sha256: verified.payload_sha256().into(),
            admission_payload_sha256: admitted.payload_sha256().into(),
            anchor_sha256: digest(30),
            entry_bundle_sha256: digest(31),
            transport_class: "process_boundary".into(),
            slots: 24,
        };
        let signed = sign_entry(entry.clone(), &path).unwrap();
        let ok = verify_entry(&signed, &public, &admitted, &digest(30), &digest(31)).unwrap();
        assert_eq!(ok.transport_class(), "process_boundary");
        assert!(verify_entry(&signed, &public, &admitted, &digest(32), &digest(31)).is_err());
        assert!(verify_entry(&signed, &public, &admitted, &digest(30), &digest(32)).is_err());
        let wrong = Ed25519KeyPair::from_seed_unchecked(&[43; 32]).unwrap();
        let wrong: [u8; 32] = wrong.public_key().as_ref().try_into().unwrap();
        assert!(verify_entry(&signed, &wrong, &admitted, &digest(30), &digest(31)).is_err());
        let mut altered = signed.clone();
        altered.payload.transport_class = "scripted_dry_run".into();
        assert!(verify_entry(&altered, &public, &admitted, &digest(30), &digest(31)).is_err());
        let mut short = entry;
        short.slots = 23;
        assert!(canonical_entry(&short).is_err());
        assert_ne!(
            canonical_entry(&signed.payload).unwrap()[4..],
            canonical_run_admission(&signed_run.payload).unwrap()[4..]
        );
    }
    #[test]
    fn invalid_coverage_and_no_domain_confusion() {
        let mut s = seal();
        s.counts.posture_counts = [24, 0, 0];
        assert!(canonical_seal(&s).is_err());
        let s = seal();
        let bytes = canonical_seal(&s).unwrap();
        let run = canonical_run_admission(&admission(payload_sha256(&bytes))).unwrap();
        assert_ne!(bytes, run);
    }
}
