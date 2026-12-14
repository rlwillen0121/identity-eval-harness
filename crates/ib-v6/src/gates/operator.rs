//! Local offline commitment and reconstruction workflow. Digests prove identity,
//! not replay correctness, semantic admission, independent review or signatures.
//! The drand round is fixed in the committed plan, and the beacon is verified for that
//! round only. Nothing here timestamps the commitment, so this flow cannot show that the
//! commitment predated its round: its output is never a seal or a ranked draw. `v6 seal`
//! binds a published, timestamped precommit record for that.
use super::beacon;
use super::pack::{self, MaterializationSlot};
use crate::attestation::{digest_valid, token_valid};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorInputs {
    pub pack_path: PathBuf,
    pub salt_path: PathBuf,
    pub key_path: PathBuf,
    pub plan_path: PathBuf,
    pub kernel_revision: String,
    pub spec_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorPlan {
    pub schema: String,
    pub version: String,
    pub tier: String,
    pub cell: String,
    pub variant: String,
    pub purpose: String,
    /// The drand quicknet round whose randomness drives the draw. It is part of the
    /// committed plan bytes, so a beacon for any other round is refused.
    pub round: u64,
    pub slots: Vec<MaterializationSlot>,
}
pub const OPERATOR_PLAN_SCHEMA: &str = "identitybench.v6.operator-plan.v2";
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum OperatorRequest {
    Precommit {
        inputs: OperatorInputs,
    },
    Materialize {
        inputs: OperatorInputs,
        expected_precommit: String,
        beacon_path: PathBuf,
        output_path: PathBuf,
    },
    Seal {
        inputs: OperatorInputs,
        expected_precommit: String,
        beacon_path: PathBuf,
        replay_path: PathBuf,
        output_path: PathBuf,
    },
    Verify {
        inputs: OperatorInputs,
        expected_precommit: String,
        beacon_path: PathBuf,
        replay_path: PathBuf,
        output_path: PathBuf,
        expected_seal: String,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OperatorManifest {
    pub schema: String,
    pub precommit: String,
    pub beacon_sha256: String,
    pub materialized_sha256: String,
    pub replay_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperatorResponse {
    pub precommit: String,
    pub manifest: Option<OperatorManifest>,
    pub seal_sha256: Option<String>,
    /// Digest identity only; never semantic admission or a signature.
    pub verified: Option<bool>,
}
fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn read(path: &PathBuf) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|_| "failed to read operator input".into())
}
fn decode_digest(value: &str) -> Result<Vec<u8>, String> {
    let bytes = hex::decode(value).map_err(|_| "invalid digest".to_owned())?;
    if bytes.len() != 32 || value != hex::encode(&bytes) {
        return Err("digest must be 64 lowercase hex characters".into());
    }
    Ok(bytes)
}
fn calculate(inputs: &OperatorInputs) -> Result<(Vec<u8>, OperatorPlan, Vec<u8>, String), String> {
    let pack_bytes = read(&inputs.pack_path)?;
    let salt = read(&inputs.salt_path)?;
    let key = read(&inputs.key_path)?;
    let plan_bytes = read(&inputs.plan_path)?;
    let spec_digest = decode_digest(&inputs.spec_sha256)?;
    if key.len() < 32 || salt.len() < 32 {
        return Err("key and salt must each contain at least 32 bytes".into());
    }
    let plan: OperatorPlan =
        serde_json::from_slice(&plan_bytes).map_err(|_| "invalid operator plan".to_owned())?;
    if plan.schema != OPERATOR_PLAN_SCHEMA {
        return Err("invalid operator plan schema".into());
    }
    // Bind key and salt without ambiguity; the key remains protected on disk.
    let mut commitment_opening = Vec::with_capacity(16 + salt.len() + key.len());
    commitment_opening.extend_from_slice(&(salt.len() as u64).to_be_bytes());
    commitment_opening.extend_from_slice(&salt);
    commitment_opening.extend_from_slice(&(key.len() as u64).to_be_bytes());
    commitment_opening.extend_from_slice(&key);
    let commitment = pack::precommit(
        &pack_bytes,
        &commitment_opening,
        &plan_bytes,
        inputs.kernel_revision.as_bytes(),
        &spec_digest,
    )?;
    Ok((pack_bytes, plan, key, hex::encode(commitment)))
}
fn reconstruct(
    inputs: &OperatorInputs,
    expected: &str,
    beacon_path: &PathBuf,
) -> Result<(Vec<u8>, String, String), String> {
    decode_digest(expected)?;
    let (pack_bytes, plan, key, commitment) = calculate(inputs)?;
    if commitment != expected {
        return Err("precommit mismatch".into());
    }
    // This flow draws only after the beacon: plan and audit streams come from the
    // generator before the round. The file must be a signed quicknet round.
    if plan.purpose != "ranked" {
        return Err("the operator flow materializes ranked draws only".into());
    }
    let beacon = read(beacon_path)?;
    let round: beacon::BeaconRecord =
        serde_json::from_slice(&beacon).map_err(|_| "invalid beacon record".to_owned())?;
    // Verified for the committed round, never for the round the record names itself.
    let randomness = beacon::verify(&round, plan.round).map_err(|e| e.to_string())?;
    let stream = pack::derive_stream(
        &key,
        Some(&randomness),
        &plan.version,
        &plan.tier,
        &plan.cell,
        &plan.variant,
        &plan.purpose,
    )?;
    let materialized = pack::materialize(&pack_bytes, &plan.slots, &stream)?;
    let output = serde_json::to_vec(&materialized)
        .map_err(|_| "could not encode materialization".to_owned())?;
    Ok((output, commitment, hash(&beacon)))
}
fn build(
    inputs: &OperatorInputs,
    expected: &str,
    beacon_path: &PathBuf,
    replay_path: &PathBuf,
) -> Result<(Vec<u8>, OperatorManifest, String), String> {
    let (output, commitment, beacon_sha256) = reconstruct(inputs, expected, beacon_path)?;
    let replay = read(replay_path)?;
    if replay.is_empty() {
        return Err("empty replay manifest".into());
    }
    let manifest = OperatorManifest {
        schema: "identitybench.v6.operator-manifest.v1".into(),
        precommit: commitment,
        beacon_sha256,
        materialized_sha256: hash(&output),
        replay_sha256: hash(&replay),
    };
    let seal =
        hash(&serde_json::to_vec(&manifest).map_err(|_| "could not encode manifest".to_owned())?);
    Ok((output, manifest, seal))
}
/// Accept a deserialized JSON request. Returns only public digests, never key,
/// salt, private pack content, beacon bytes, or materialized values. Output is
/// written with create-new semantics and owner-only permissions on Unix.
pub fn dispatch(request: OperatorRequest) -> Result<OperatorResponse, String> {
    match request {
        OperatorRequest::Precommit { inputs } => {
            let (_, _, _, precommit) = calculate(&inputs)?;
            Ok(OperatorResponse {
                precommit,
                manifest: None,
                seal_sha256: None,
                verified: None,
            })
        }
        OperatorRequest::Materialize {
            inputs,
            expected_precommit,
            beacon_path,
            output_path,
        } => {
            let (output, precommit, _) = reconstruct(&inputs, &expected_precommit, &beacon_path)?;
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(output_path)
                .map_err(|_| "failed to create new output file".to_owned())?;
            file.write_all(&output)
                .map_err(|_| "failed to write materialized output".to_owned())?;
            Ok(OperatorResponse {
                precommit,
                manifest: None,
                seal_sha256: None,
                verified: None,
            })
        }
        OperatorRequest::Seal {
            inputs,
            expected_precommit,
            beacon_path,
            replay_path,
            output_path,
        } => {
            let (output, manifest, seal) =
                build(&inputs, &expected_precommit, &beacon_path, &replay_path)?;
            if read(&output_path)? != output {
                return Err("materialized output mismatch".into());
            }
            Ok(OperatorResponse {
                precommit: manifest.precommit.clone(),
                manifest: Some(manifest),
                seal_sha256: Some(seal),
                verified: None,
            })
        }
        OperatorRequest::Verify {
            inputs,
            expected_precommit,
            beacon_path,
            replay_path,
            output_path,
            expected_seal,
        } => {
            decode_digest(&expected_seal)?;
            let (output, manifest, seal) =
                build(&inputs, &expected_precommit, &beacon_path, &replay_path)?;
            if seal != expected_seal || read(&output_path)? != output {
                return Err("seal or materialized output mismatch".into());
            }
            Ok(OperatorResponse {
                precommit: manifest.precommit.clone(),
                manifest: Some(manifest),
                seal_sha256: Some(seal),
                verified: Some(true),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_flow_detects_plan_output_and_replay_substitution() {
        let temp = tempfile::tempdir().unwrap();
        let path = |name: &str| temp.path().join(name);
        fs::write(path("pack"), br#"{"schema":"identitybench.v6.production-pack.v1","productions":{"p":["one","two"]}}"#).unwrap();
        fs::write(path("salt"), [1u8; 32]).unwrap();
        fs::write(path("key"), [2u8; 32]).unwrap();
        let plan = OperatorPlan {
            schema: OPERATOR_PLAN_SCHEMA.into(),
            version: "v6".into(),
            tier: "v6_lite".into(),
            cell: "cell".into(),
            variant: "1".into(),
            purpose: "ranked".into(),
            round: 1000,
            slots: vec![MaterializationSlot {
                id: "slot".into(),
                production: "p".into(),
            }],
        };
        fs::write(path("plan"), serde_json::to_vec(&plan).unwrap()).unwrap();
        fs::write(
            path("beacon"),
            include_str!("../../tests/fixtures/drand/quicknet-round-1000.json"),
        )
        .unwrap();
        fs::write(path("replay"), b"synthetic replay evidence").unwrap();
        let inputs = OperatorInputs {
            pack_path: path("pack"),
            salt_path: path("salt"),
            key_path: path("key"),
            plan_path: path("plan"),
            kernel_revision: "rev".into(),
            spec_sha256: "ab".repeat(32),
        };
        let precommit = dispatch(OperatorRequest::Precommit {
            inputs: inputs.clone(),
        })
        .unwrap()
        .precommit;
        dispatch(OperatorRequest::Materialize {
            inputs: inputs.clone(),
            expected_precommit: precommit.clone(),
            beacon_path: path("beacon"),
            output_path: path("out"),
        })
        .unwrap();
        let seal = dispatch(OperatorRequest::Seal {
            inputs: inputs.clone(),
            expected_precommit: precommit.clone(),
            beacon_path: path("beacon"),
            replay_path: path("replay"),
            output_path: path("out"),
        })
        .unwrap()
        .seal_sha256
        .unwrap();
        let verify = || {
            dispatch(OperatorRequest::Verify {
                inputs: inputs.clone(),
                expected_precommit: precommit.clone(),
                beacon_path: path("beacon"),
                replay_path: path("replay"),
                output_path: path("out"),
                expected_seal: seal.clone(),
            })
        };
        assert_eq!(verify().unwrap().verified, Some(true));
        fs::write(path("replay"), b"altered").unwrap();
        assert!(verify().is_err());
        fs::write(path("replay"), b"synthetic replay evidence").unwrap();
        fs::write(path("out"), b"altered").unwrap();
        assert!(verify().is_err());
        let mut altered = plan.clone();
        altered.slots[0].id = "different".into();
        fs::write(path("plan"), serde_json::to_vec(&altered).unwrap()).unwrap();
        assert!(verify().is_err());

        // Raw bytes, or a record whose signature does not verify, never become a beacon.
        fs::write(path("plan"), serde_json::to_vec(&plan).unwrap()).unwrap();
        let materialize = |beacon: &str, out: &str| {
            dispatch(OperatorRequest::Materialize {
                inputs: inputs.clone(),
                expected_precommit: precommit.clone(),
                beacon_path: path(beacon),
                output_path: path(out),
            })
        };
        assert!(materialize("beacon", "again").is_ok());
        fs::write(path("opaque"), b"opaque beacon").unwrap();
        assert_eq!(
            materialize("opaque", "opaque-out").unwrap_err(),
            "invalid beacon record"
        );
        let mut forged: beacon::BeaconRecord = serde_json::from_str(include_str!(
            "../../tests/fixtures/drand/quicknet-round-30000000.json"
        ))
        .unwrap();
        forged.round = 1000;
        fs::write(path("forged"), serde_json::to_vec(&forged).unwrap()).unwrap();
        assert!(materialize("forged", "forged-out").is_err());
        assert!(!path("opaque-out").exists() && !path("forged-out").exists());
        // A genuine, correctly signed record of a round other than the committed one
        // is refused: the round cannot be chosen after the commitment.
        fs::write(
            path("other-round"),
            include_str!("../../tests/fixtures/drand/quicknet-round-30000000.json"),
        )
        .unwrap();
        let error = materialize("other-round", "other-round-out").unwrap_err();
        assert!(error.contains("expected 1000"), "{error}");
        assert!(!path("other-round-out").exists());
        // Naming that round instead changes the plan bytes and so the commitment.
        let mut moved = plan.clone();
        moved.round = 30_000_000;
        fs::write(path("plan"), serde_json::to_vec(&moved).unwrap()).unwrap();
        assert_eq!(
            materialize("other-round", "moved-out").unwrap_err(),
            "precommit mismatch"
        );
        let moved_precommit = dispatch(OperatorRequest::Precommit {
            inputs: inputs.clone(),
        })
        .unwrap()
        .precommit;
        assert_ne!(moved_precommit, precommit);
        assert!(
            dispatch(OperatorRequest::Materialize {
                inputs: inputs.clone(),
                expected_precommit: moved_precommit,
                beacon_path: path("beacon"),
                output_path: path("moved-out"),
            })
            .unwrap_err()
            .contains("expected 30000000")
        );
        fs::write(path("plan"), serde_json::to_vec(&plan).unwrap()).unwrap();
        // A pre-beacon purpose cannot be drawn from a real round through this flow.
        for purpose in ["audit", "plan"] {
            let mut pre = plan.clone();
            pre.purpose = purpose.into();
            fs::write(path("plan"), serde_json::to_vec(&pre).unwrap()).unwrap();
            let inputs = inputs.clone();
            let precommit = dispatch(OperatorRequest::Precommit {
                inputs: inputs.clone(),
            })
            .unwrap()
            .precommit;
            let error = dispatch(OperatorRequest::Materialize {
                inputs,
                expected_precommit: precommit,
                beacon_path: path("beacon"),
                output_path: path(&format!("{purpose}-out")),
            })
            .unwrap_err();
            assert_eq!(error, "the operator flow materializes ranked draws only");
        }
    }
}

/// Historical/current rehearsal precommit schema. Version 3 adds a digest of the whole-
/// public-Dev clean-room comparison; version-2 records remain parseable so their historical
/// bytes stay verifiable. New public-only sealing records use [`PRECOMMIT_SCHEMA_V6`].
pub const PRECOMMIT_SCHEMA: &str = "identitybench.v6.precommit.v3";
pub const PRECOMMIT_SCHEMA_V2: &str = "identitybench.v6.precommit.v2";
/// Historical sealing records that required complete direct target-obligation evidence on
/// Dev and both private audit corpora. They stay verifiable; they cannot start a new seal.
pub const PRECOMMIT_SCHEMA_V4: &str = "identitybench.v6.precommit.v4";
/// New sealing records (operator ruling 2026-12-05). Dev direct evidence stays a hard gate;
/// each private audit tier binds its complete broad obligation panel and witness matrix as
/// the gate and its direct counts as a [`DirectDisclosure`].
pub const PRECOMMIT_SCHEMA_V5: &str = "identitybench.v6.precommit.v5";
/// Public-only blind-audit sealing scope. Private tier comparison digests and prior
/// private audit links are absent; Dev audit, calibration and release review remain required.
pub const PRECOMMIT_SCHEMA_V6: &str = "identitybench.v6.precommit.v6";
/// The only scope a private-tier direct disclosure may carry: counted, never a pass.
pub const DIRECT_DISCLOSURE_SCOPE: &str = "disclosure";
/// What a rehearsal precommit pins for any corpus whose clean-room comparison was not
/// performed: SHA-256 of `identitybench.v6.rehearsal.clean-room-not-performed`. A sealing
/// record never carries it, so a rehearsal without the complete clean-room audit cannot seal.
pub const REHEARSAL_NO_CLEAN_ROOM: &str =
    "cd8f57b81462d4a8bc2f9a6535a347b0e28aafc5ab185393836884c00e6f1ea1";
/// Schema of the owner's certification of the public Dev references (amendment 2026-12-10).
pub const OWNER_AUDIT_CERTIFICATION_SCHEMA: &str = "identitybench.v6.owner-audit-certification.v1";
/// The per-campaign seal condition an owner certification replaces: every public Dev company
/// matched outright in one registry.
pub const REPLACED_PUBLIC_DEV_CONDITION: &str = "public_dev_outright_12_of_12";
/// `public_audit.status` of a record whose public Dev references the owner certified.
pub const PUBLIC_AUDIT_OWNER_CERTIFIED: &str = "owner_certified";
/// What an owner-certified schema-v6 precommit binds: the certification document's digest and
/// date, the final Dev comparison and registry, the driver that produced that comparison, and the
/// comparison's verdict and counts. The final registry and comparison are bound and published
/// unchanged; owner certification over the cumulative audit record is the seal condition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicAuditCertification {
    pub status: String,
    pub replaces_condition: String,
    pub certification_sha256: String,
    pub date_utc: String,
    pub comparison_sha256: String,
    pub comparison_driver_sha256: String,
    pub registry_head: String,
    pub comparison_passed: bool,
    pub companies: u64,
    pub companies_outright: u64,
    pub sessions: u64,
    pub sessions_locked: u64,
    pub findings_blocking: u64,
}
/// `YYYY-MM-DD`, a calendar date in UTC.
pub fn utc_date_valid(value: &str) -> bool {
    let b = value.as_bytes();
    let num = |range: std::ops::Range<usize>| {
        b[range].iter().try_fold(0u32, |n, c| {
            c.is_ascii_digit().then(|| n * 10 + u32::from(c - b'0'))
        })
    };
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && num(0..4).is_some_and(|year| year >= 2000)
        && num(5..7).is_some_and(|month| (1..=12).contains(&month))
        && num(8..10).is_some_and(|day| (1..=31).contains(&day))
}
impl PublicAuditCertification {
    fn validate_for(&self, record: &PrecommitRecord) -> Result<(), String> {
        require(
            record.schema == PRECOMMIT_SCHEMA_V6
                && record.sealing
                && self.status == PUBLIC_AUDIT_OWNER_CERTIFIED
                && self.replaces_condition == REPLACED_PUBLIC_DEV_CONDITION
                && utc_date_valid(&self.date_utc)
                && [
                    &self.certification_sha256,
                    &self.comparison_sha256,
                    &self.comparison_driver_sha256,
                    &self.registry_head,
                ]
                .into_iter()
                .all(|value| digest_valid(value))
                && record.dev_clean_room_comparison_sha256.as_deref()
                    == Some(self.comparison_sha256.as_str())
                && record.audit_session_registry_head == self.registry_head
                && !self.comparison_passed
                && self.companies > 0
                && self.companies_outright <= self.companies
                && self.sessions_locked <= self.sessions,
            "a public audit certification must be an owner certification on a schema-v6 sealing \
             record that replaces the public Dev outright condition, bound to its Dev comparison, \
             registry and that comparison's own verdict",
        )
    }
}
/// Schema of the owner's certification of the release calibration evidence
/// (amendment 2026-12-10).
pub const OWNER_CALIBRATION_CERTIFICATION_SCHEMA: &str =
    "identitybench.v6.owner-calibration-certification.v1";
/// The release condition an owner calibration certification replaces: one registered
/// calibration panel of 108 measurement slots and 24 controls on the candidate driver.
pub const REPLACED_RELEASE_CALIBRATION_CONDITION: &str = "release_calibration_panel_108_slots";
/// `calibration.status` of a record whose release calibration the owner certified.
pub const CALIBRATION_OWNER_CERTIFIED: &str = "owner_certified";
/// One prior registered calibration panel an owner calibration certification covers,
/// named by its panel id, manifest digest and public preregistration digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertifiedCalibrationPanel {
    pub panel_id: String,
    pub manifest_sha256: String,
    pub preregistration_sha256: String,
}
/// What an owner-certified schema-v6 precommit binds in place of a release calibration
/// panel: the certification document's digest and date and the prior registered panels it
/// covers. Its digest is the record's `release_calibration_sha256`, which the release review
/// receipt names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationCertification {
    pub status: String,
    pub replaces_condition: String,
    pub certification_sha256: String,
    pub date_utc: String,
    pub panels: Vec<CertifiedCalibrationPanel>,
}
impl CalibrationCertification {
    /// The certification on its own: status, condition, date, digests, and distinct panels.
    pub fn validate(&self) -> Result<(), String> {
        let ids: BTreeSet<&str> = self.panels.iter().map(|p| p.panel_id.as_str()).collect();
        let manifests: BTreeSet<&str> = self
            .panels
            .iter()
            .map(|p| p.manifest_sha256.as_str())
            .collect();
        require(
            self.status == CALIBRATION_OWNER_CERTIFIED
                && self.replaces_condition == REPLACED_RELEASE_CALIBRATION_CONDITION
                && utc_date_valid(&self.date_utc)
                && digest_valid(&self.certification_sha256)
                && !self.panels.is_empty()
                && ids.len() == self.panels.len()
                && manifests.len() == self.panels.len()
                && self.panels.iter().all(|panel| {
                    token_valid(&panel.panel_id)
                        && digest_valid(&panel.manifest_sha256)
                        && digest_valid(&panel.preregistration_sha256)
                }),
            "a calibration certification must be an owner certification that replaces the \
             release calibration panel, dated, naming distinct prior panels by digest",
        )
    }
    fn validate_for(&self, record: &PrecommitRecord) -> Result<(), String> {
        self.validate()?;
        require(
            record.schema == PRECOMMIT_SCHEMA_V6
                && record.sealing
                && record.release_calibration_sha256.as_deref()
                    == Some(self.certification_sha256.as_str()),
            "a calibration certification belongs to a schema-v6 sealing record whose release \
             calibration commitment is the certification digest",
        )
    }
}
/// Schema of the owner's certification of the private-tier pre-draw evidence
/// (amendment 2026-12-10).
pub const OWNER_PRIVATE_EVIDENCE_CERTIFICATION_SCHEMA: &str =
    "identitybench.v6.owner-private-evidence-certification.v1";
/// The pre-draw condition an owner private-evidence certification replaces: a schema-v3 custody
/// record and re-executed Lite and Deep proof-panel evidence on the sealing driver.
pub const REPLACED_PRIVATE_EVIDENCE_CONDITION: &str = "private_tier_pre_draw_evidence";
/// `private_evidence.status` of a record whose private-tier pre-draw evidence the owner certified.
pub const PRIVATE_EVIDENCE_OWNER_CERTIFIED: &str = "owner_certified";
/// The recorded outcome of one step of a private lane, disclosed as it was recorded.
pub const PRIVATE_STEP_OUTCOMES: [&str; 2] = ["passed", "failed"];
/// One tier of the private lane an owner private-evidence certification covers. The corpus
/// digests are the ones the generator re-derives from the stream key at the draw; the replay
/// summary, derive evidence and proof-panel outcome are the lane's own, disclosed as recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertifiedPrivateTier {
    pub plan_sha256: String,
    pub audit_pack_sha256: String,
    pub productions_sha256: String,
    pub audit_production_index_sha256: String,
    pub audit_summary_sha256: String,
    pub replay: String,
    pub derive_evidence_sha256: String,
    pub proof_panel: String,
    /// Present exactly when the proof panel passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_panel_audit_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_receipt_sha256: Option<String>,
}
/// An earlier private lane over the same corpora, named by its driver, source and summaries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertifiedPriorPrivateLane {
    pub lane: String,
    pub driver_sha256: String,
    pub source_manifest_sha256: String,
    pub v6_lite_audit_summary_sha256: String,
    pub v6_deep_audit_summary_sha256: String,
}
/// What an owner-certified schema-v6 precommit binds in place of a custody record and the
/// private tiers' re-executed proof-panel evidence: the certification document's digest and
/// date, the lane and the driver and source that produced its outputs, its audit draw ledger,
/// each tier's corpus digests and recorded outcomes, and earlier lanes over the same corpora.
/// The draw, the ranked replay of the drawn companies and the signed seal are unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateEvidenceCertification {
    pub status: String,
    pub replaces_condition: String,
    pub certification_sha256: String,
    pub date_utc: String,
    pub lane: String,
    pub lane_driver_sha256: String,
    pub lane_source_manifest_sha256: String,
    pub audit_draw_ledger_sha256: String,
    pub v6_lite: CertifiedPrivateTier,
    pub v6_deep: CertifiedPrivateTier,
    pub prior_lanes: Vec<CertifiedPriorPrivateLane>,
}
impl CertifiedPrivateTier {
    fn valid(&self) -> bool {
        [
            &self.plan_sha256,
            &self.audit_pack_sha256,
            &self.productions_sha256,
            &self.audit_production_index_sha256,
            &self.audit_summary_sha256,
            &self.derive_evidence_sha256,
        ]
        .into_iter()
        .chain(self.proof_panel_audit_sha256.iter())
        .chain(self.coverage_receipt_sha256.iter())
        .all(|value| digest_valid(value))
            && PRIVATE_STEP_OUTCOMES.contains(&self.replay.as_str())
            && PRIVATE_STEP_OUTCOMES.contains(&self.proof_panel.as_str())
            && (self.proof_panel == "passed") == self.proof_panel_audit_sha256.is_some()
    }
    fn binds(&self, tier: &TierCommitment) -> bool {
        tier.plan_sha256 == self.plan_sha256
            && tier.audit_pack_sha256 == self.audit_pack_sha256
            && tier.productions_sha256 == self.productions_sha256
            && tier.audit_production_index_sha256 == self.audit_production_index_sha256
            && tier.audit_summary_sha256 == self.audit_summary_sha256
            && tier.clean_room_comparison_sha256.is_none()
    }
}
impl PrivateEvidenceCertification {
    /// The certification on its own: status, condition, date, digests, recorded outcomes and
    /// distinct earlier lanes.
    pub fn validate(&self) -> Result<(), String> {
        let lanes: BTreeSet<&str> = self
            .prior_lanes
            .iter()
            .map(|lane| lane.lane.as_str())
            .chain([self.lane.as_str()])
            .collect();
        require(
            self.status == PRIVATE_EVIDENCE_OWNER_CERTIFIED
                && self.replaces_condition == REPLACED_PRIVATE_EVIDENCE_CONDITION
                && utc_date_valid(&self.date_utc)
                && token_valid(&self.lane)
                && [
                    &self.certification_sha256,
                    &self.lane_driver_sha256,
                    &self.lane_source_manifest_sha256,
                    &self.audit_draw_ledger_sha256,
                ]
                .into_iter()
                .all(|value| digest_valid(value))
                && self.v6_lite.valid()
                && self.v6_deep.valid()
                && self.v6_lite.audit_pack_sha256 != self.v6_deep.audit_pack_sha256
                && lanes.len() == self.prior_lanes.len() + 1
                && self.prior_lanes.iter().all(|lane| {
                    token_valid(&lane.lane)
                        && [
                            &lane.driver_sha256,
                            &lane.source_manifest_sha256,
                            &lane.v6_lite_audit_summary_sha256,
                            &lane.v6_deep_audit_summary_sha256,
                        ]
                        .into_iter()
                        .all(|value| digest_valid(value))
                }),
            "a private evidence certification must be an owner certification that replaces the \
             private-tier pre-draw evidence, dated, naming its lane, driver, source, draw ledger, \
             both tiers' corpora and recorded outcomes, and distinct earlier lanes",
        )
    }
    fn validate_for(&self, record: &PrecommitRecord) -> Result<(), String> {
        self.validate()?;
        require(
            record.schema == PRECOMMIT_SCHEMA_V6
                && record.sealing
                && record.public_audit.is_some()
                && self.v6_lite.binds(&record.tiers.v6_lite)
                && self.v6_deep.binds(&record.tiers.v6_deep)
                && record
                    .direct_obligations
                    .as_ref()
                    .is_some_and(|direct| direct.v6_lite.is_none() && direct.v6_deep.is_none()),
            "a private evidence certification belongs to an owner-certified schema-v6 sealing \
             record that commits exactly its corpora and the public Dev direct gate alone",
        )
    }
}
pub const PRECOMMIT_RECEIPT_SCHEMA: &str = "identitybench.v6.precommit-receipt.v1";
pub const PRECOMMIT_VOID_SCHEMA: &str = "identitybench.v6.precommit-void.v1";
pub const PRECOMMIT_LEDGER_SCHEMA: &str = "identitybench.v6.precommit-ledger.v1";

fn require(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}

/// Pre-beacon commitments of one ranked tier. Digests only; plans carry no IDs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TierCommitment {
    pub plan_sha256: String,
    pub pack_commitment_sha256: String,
    pub audit_pack_sha256: String,
    pub audit_summary_sha256: String,
    /// The committed reachable-production manifest that schema-v2 custody binds to
    /// this tier's audit corpus.
    pub productions_sha256: String,
    /// The generator-attested production index of this tier's audit corpus, as schema-v3
    /// custody pins it. The precommit checks the corpus reaches exactly its manifest.
    pub audit_production_index_sha256: String,
    /// Historical schema-v2 through v5 private-corpus comparison pin. Those schemas
    /// require this field; a rehearsal may pin [`REHEARSAL_NO_CLEAN_ROOM`]. Schema v6
    /// omits the field entirely because its blind audit covers public Dev only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean_room_comparison_sha256: Option<String>,
}
/// Both ranked tiers are committed together; neither can be omitted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecommitTiers {
    pub v6_lite: TierCommitment,
    pub v6_deep: TierCommitment,
}
/// Path-free accounting for a verified earlier audit corpus whose registrations remain in
/// the append-only registry after a private-corpus repair. The old comparison never stands
/// in for a comparison of the replacement pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriorAuditProjection {
    pub tier: String,
    pub pack_sha256: String,
    pub custody_sha256: String,
    pub comparison_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adjudication_sha256: Option<String>,
    pub registry_head: String,
    pub source_manifest_sha256: String,
    pub driver_sha256: String,
    pub company_count: usize,
    pub session_count: usize,
    pub comparison_passed: bool,
    pub replaced_by_pack_sha256: String,
}
/// Direct target-obligation evidence recomputed before sealing. Dev pins the exact full
/// report; ranked tiers pin the proof-panel evidence manifest, which the verifier replays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectDevCommitment {
    pub evidence_sha256: String,
    pub target_contract_sha256: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectAuditCommitment {
    pub proof_manifest_sha256: String,
    pub target_contract_sha256: String,
    /// Schema v5 only: the private-tier gate, recomputed from the audit corpus. Omitted
    /// (`None`) so historical schema-v4 bytes stay canonical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_gate: Option<PrivateTierGate>,
    /// Schema v5 only: the direct counts of this tier, bound as a disclosure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_disclosure: Option<DirectDisclosure>,
    /// Schema v5, optional: whether the precommit re-executed this tier's proof-panel
    /// evidence itself or accepted an operator-local re-execution receipt. Omitted (`None`)
    /// in records written before it existed, so their bytes stay canonical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reexecution: Option<ReexecutionPath>,
}
/// How a tier's proof-panel re-execution result was obtained: `inline` (re-executed by the
/// writing driver, `receipt_sha256: null`) or `receipt` (an operator-local receipt of an
/// earlier re-execution by the same driver over the same pinned inputs, by its SHA-256).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReexecutionPath {
    pub mode: String,
    pub receipt_sha256: Option<String>,
}
impl ReexecutionPath {
    pub fn validate(&self) -> Result<(), String> {
        let digest = |value: &str| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        };
        require(
            match (self.mode.as_str(), &self.receipt_sha256) {
                ("inline", None) => true,
                ("receipt", Some(pin)) => digest(pin),
                _ => false,
            },
            "a re-execution path is inline without a receipt or a receipt with its SHA-256",
        )
    }
}
/// What a private audit tier must pass under schema v5: the witness coverage matrix of the
/// corpus has no gap (no zero witness arm, a complete broad obligation panel, bound
/// productions) and the re-executed broad panel flips every expected candidate obligation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateTierGate {
    pub coverage_matrix_sha256: String,
    pub broad_expected: u64,
    pub broad_covered: u64,
    pub broad_operator: u64,
}
/// Direct per-obligation counts of a private tier. Scope is always
/// [`DIRECT_DISCLOSURE_SCOPE`]: a count, never a pass.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectDisclosure {
    pub scope: String,
    pub expected: u64,
    pub covered: u64,
    pub missing: u64,
    /// SHA-256 of the per-company direct detail of the re-executed panel.
    pub detail_sha256: String,
}
impl DirectAuditCommitment {
    fn validate_for(&self, schema: &str) -> Result<(), String> {
        if ![PRECOMMIT_SCHEMA_V5, PRECOMMIT_SCHEMA_V6].contains(&schema) {
            return require(
                self.tier_gate.is_none()
                    && self.direct_disclosure.is_none()
                    && self.reexecution.is_none(),
                "a schema-v4 direct commitment carries no private-tier disclosure",
            );
        }
        if let Some(path) = &self.reexecution {
            path.validate()?;
        }
        let (Some(gate), Some(disclosure)) = (&self.tier_gate, &self.direct_disclosure) else {
            return Err("a schema-v5 private tier needs its gate and direct disclosure".into());
        };
        require(
            gate.broad_expected > 0
                && gate.broad_covered == gate.broad_expected
                && gate.broad_operator <= gate.broad_covered,
            "a schema-v5 private tier needs a complete broad obligation panel",
        )?;
        require(
            disclosure.scope == DIRECT_DISCLOSURE_SCOPE
                && disclosure.expected == gate.broad_expected
                && disclosure.covered.checked_add(disclosure.missing) == Some(disclosure.expected),
            "a schema-v5 direct disclosure is inconsistent with its tier",
        )
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectObligations {
    pub dev: DirectDevCommitment,
    /// Absent only on a record whose private-tier evidence the owner certified (amendment
    /// 2026-12-10); present on every other direct record, whose bytes are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v6_lite: Option<DirectAuditCommitment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v6_deep: Option<DirectAuditCommitment>,
}
/// The one record published before the beacon round. It holds digests,
/// revisions and the round; never the key, a plan or pack content. Field order
/// is the canonical byte order. `sealing: false` marks a rehearsal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecommitRecord {
    pub schema: String,
    /// The stream version bound by [`pack::derive_stream`].
    pub version: String,
    pub sealing: bool,
    /// Digests of the voided precommit records this one replaces, in ledger order.
    pub supersedes: Vec<String>,
    pub chain_hash: String,
    pub round: u64,
    pub round_unix_time: u64,
    pub public_kernel_revision: String,
    pub generator_revision: String,
    pub replay_revision: String,
    pub reference_tool_revision: String,
    pub scoring_revision: String,
    pub source_manifest_sha256: String,
    pub driver_sha256: String,
    pub spec_sha256: String,
    pub schema_sha256: String,
    pub generator_bundle_sha256: String,
    pub generator_binary_sha256: String,
    /// Hex of [`pack::key_commitment`].
    pub key_commitment: String,
    /// Head of the clean-room audit session registry that schema-v2 custody binds.
    pub audit_session_registry_head: String,
    /// Exact bytes of the passed public Dev comparison under the same registry and driver.
    /// Absent only in historical schema-v2 records; schema-v3 rehearsals without a Dev
    /// comparison pin [`REHEARSAL_NO_CLEAN_ROOM`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_clean_room_comparison_sha256: Option<String>,
    /// Verified historical private audit corpora retained in the append-only registry.
    /// Omitted for ordinary precommit bytes so existing schema-v3 digests remain stable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_audits: Option<Vec<PriorAuditProjection>>,
    /// Present only on schema-v4 and schema-v5 sealing precommits. `None` is omitted to
    /// preserve v2/v3 canonical bytes exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_obligations: Option<DirectObligations>,
    /// Prospective release gate commitments, omitted on historical records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_calibration_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_review_sha256: Option<String>,
    /// Owner certification of the public Dev references (amendment 2026-12-10), with the final
    /// Dev comparison's verdict and counts. Present only on an owner-certified schema-v6 sealing
    /// record; omitted otherwise, so other records keep their canonical bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_audit: Option<PublicAuditCertification>,
    /// Owner certification of the release calibration evidence (amendment 2026-12-10). Present
    /// only on an owner-certified schema-v6 sealing record, whose `release_calibration_sha256`
    /// is then the certification digest; omitted otherwise, so other records keep their bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<CalibrationCertification>,
    /// Owner certification of the private-tier pre-draw evidence (amendment 2026-12-10). Present
    /// only on an owner-certified schema-v6 sealing record, which then carries no custody-bound
    /// private-tier direct commitments; omitted otherwise, so other records keep their bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_evidence: Option<PrivateEvidenceCertification>,
    pub tiers: PrecommitTiers,
}
impl PrecommitRecord {
    pub fn validate(&self) -> Result<(), String> {
        let public_only_schema = self.schema == PRECOMMIT_SCHEMA_V6;
        let direct_schema = [
            PRECOMMIT_SCHEMA_V4,
            PRECOMMIT_SCHEMA_V5,
            PRECOMMIT_SCHEMA_V6,
        ]
        .contains(&self.schema.as_str());
        require(
            self.schema == PRECOMMIT_SCHEMA || self.schema == PRECOMMIT_SCHEMA_V2 || direct_schema,
            "invalid precommit schema",
        )?;
        require(
            [&self.tiers.v6_lite, &self.tiers.v6_deep]
                .iter()
                .all(|tier| tier.clean_room_comparison_sha256.is_none() == public_only_schema),
            "private comparison fields must be absent only in schema-v6",
        )?;
        require(
            !public_only_schema
                || (self.sealing
                    && self.prior_audits.is_none()
                    && self.release_calibration_sha256.is_some()
                    && self.release_review_sha256.is_some()),
            "schema-v6 requires sealing, calibration and review, without prior private audits",
        )?;
        require(
            ((self.schema == PRECOMMIT_SCHEMA || direct_schema)
                && self.dev_clean_room_comparison_sha256.is_some())
                || (self.schema == PRECOMMIT_SCHEMA_V2
                    && self.dev_clean_room_comparison_sha256.is_none()),
            "precommit Dev comparison field does not match its schema",
        )?;
        require(
            (direct_schema && self.sealing && self.direct_obligations.is_some())
                || (!direct_schema && self.direct_obligations.is_none()),
            "precommit direct obligations field does not match its schema",
        )?;
        if let Some(direct) = &self.direct_obligations {
            match (&direct.v6_lite, &direct.v6_deep) {
                (Some(lite), Some(deep)) => {
                    require(
                        direct.dev.target_contract_sha256 == lite.target_contract_sha256
                            && direct.dev.target_contract_sha256 == deep.target_contract_sha256,
                        "precommit direct obligations use different target contracts",
                    )?;
                    lite.validate_for(&self.schema)?;
                    deep.validate_for(&self.schema)?;
                }
                (None, None) => require(
                    self.private_evidence.is_some(),
                    "only an owner-certified private evidence record omits the private-tier \
                     direct commitments",
                )?,
                _ => return Err("precommit direct obligations name one private tier".into()),
            }
        }
        require(
            self.release_calibration_sha256.is_some() == self.release_review_sha256.is_some()
                && (self.release_calibration_sha256.is_none()
                    || (self.sealing
                        && [PRECOMMIT_SCHEMA_V5, PRECOMMIT_SCHEMA_V6]
                            .contains(&self.schema.as_str()))),
            "release commitments require a sealing schema-v5 or v6 precommit and must be paired",
        )?;
        validate_prior_audits(self)?;
        if let Some(certification) = &self.public_audit {
            certification.validate_for(self)?;
        }
        if let Some(certification) = &self.calibration {
            certification.validate_for(self)?;
        }
        if let Some(certification) = &self.private_evidence {
            certification.validate_for(self)?;
        }
        require(
            [
                &self.version,
                &self.public_kernel_revision,
                &self.generator_revision,
                &self.replay_revision,
                &self.reference_tool_revision,
                &self.scoring_revision,
            ]
            .into_iter()
            .all(|value| token_valid(value)),
            "invalid precommit version or revision",
        )?;
        require(
            self.chain_hash == beacon::QUICKNET.chain_hash,
            "precommit names a chain other than drand quicknet",
        )?;
        require(
            beacon::round_time(self.round) == Some(self.round_unix_time),
            "precommit round time is off the quicknet schedule",
        )?;
        require(
            [
                &self.source_manifest_sha256,
                &self.driver_sha256,
                &self.spec_sha256,
                &self.schema_sha256,
                &self.generator_bundle_sha256,
                &self.generator_binary_sha256,
                &self.key_commitment,
                &self.audit_session_registry_head,
            ]
            .into_iter()
            .chain(
                [&self.tiers.v6_lite, &self.tiers.v6_deep]
                    .into_iter()
                    .flat_map(|tier| {
                        [
                            &tier.plan_sha256,
                            &tier.pack_commitment_sha256,
                            &tier.audit_pack_sha256,
                            &tier.audit_summary_sha256,
                            &tier.productions_sha256,
                            &tier.audit_production_index_sha256,
                        ]
                        .into_iter()
                        .chain(tier.clean_room_comparison_sha256.iter())
                    }),
            )
            .chain(self.dev_clean_room_comparison_sha256.iter())
            .chain(self.release_calibration_sha256.iter())
            .chain(self.release_review_sha256.iter())
            .chain(self.direct_obligations.iter().flat_map(|projection| {
                [
                    &projection.dev.evidence_sha256,
                    &projection.dev.target_contract_sha256,
                ]
                .into_iter()
                .chain(
                    [&projection.v6_lite, &projection.v6_deep]
                        .into_iter()
                        .flatten()
                        .flat_map(|tier| {
                            [&tier.proof_manifest_sha256, &tier.target_contract_sha256]
                        }),
                )
            }))
            .chain(self.direct_obligations.iter().flat_map(|projection| {
                [&projection.v6_lite, &projection.v6_deep]
                    .into_iter()
                    .flatten()
                    .flat_map(|tier| {
                        tier.tier_gate
                            .iter()
                            .map(|gate| &gate.coverage_matrix_sha256)
                            .chain(
                                tier.direct_disclosure
                                    .iter()
                                    .map(|disclosure| &disclosure.detail_sha256),
                            )
                    })
            }))
            .chain(&self.supersedes)
            .all(|value| digest_valid(value)),
            "invalid precommit digest",
        )?;
        require(
            self.supersedes.iter().collect::<BTreeSet<_>>().len() == self.supersedes.len(),
            "duplicate superseded precommit",
        )?;
        require(
            !self.sealing
                || public_only_schema
                || [&self.tiers.v6_lite, &self.tiers.v6_deep]
                    .iter()
                    .all(|tier| {
                        tier.clean_room_comparison_sha256
                            .as_deref()
                            .is_some_and(|sha| sha != REHEARSAL_NO_CLEAN_ROOM)
                    }),
            "a sealing precommit must pin a performed clean-room comparison",
        )?;
        require(
            self.schema == PRECOMMIT_SCHEMA_V2
                || !self.sealing
                || self
                    .dev_clean_room_comparison_sha256
                    .as_deref()
                    .is_some_and(|sha256| sha256 != REHEARSAL_NO_CLEAN_ROOM),
            "a sealing precommit must pin a performed Dev clean-room comparison",
        )?;
        for tier in ["v6_lite", "v6_deep"] {
            require(
                self.tier(tier)?.pack_commitment_sha256 == self.pack_commitment(tier)?,
                "tier pack commitment does not bind the generator, key and plan",
            )?;
        }
        Ok(())
    }
    pub fn tier(&self, tier: &str) -> Result<&TierCommitment, String> {
        match tier {
            "v6_lite" => Ok(&self.tiers.v6_lite),
            "v6_deep" => Ok(&self.tiers.v6_deep),
            _ => Err("invalid ranked tier".into()),
        }
    }
    /// The value a tier's `pack_commitment_sha256` must hold. For a
    /// generator-form pack the exact pack bytes are the generator bundle and
    /// its built binary, drawn under the committed key and the tier's plan.
    pub fn pack_commitment(&self, tier: &str) -> Result<String, String> {
        let raw = |value: &str| {
            <[u8; 32]>::try_from(hex::decode(value).unwrap_or_default())
                .map_err(|_| "invalid precommit digest".to_owned())
        };
        Ok(hex::encode(pack::generator_pack_commitment(
            tier,
            &raw(&self.generator_bundle_sha256)?,
            &raw(&self.generator_binary_sha256)?,
            &raw(&self.key_commitment)?,
            &raw(&self.tier(tier)?.plan_sha256)?,
        )?))
    }
    /// The exact published bytes: compact JSON in field order.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|_| "could not encode precommit record".to_owned())
    }
    /// Accepts only a valid record in its canonical encoding, so that one
    /// record has exactly one digest.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let record: Self =
            serde_json::from_slice(bytes).map_err(|e| format!("invalid precommit record: {e}"))?;
        require(
            record.canonical_bytes()? == bytes,
            "precommit record is not in canonical encoding",
        )?;
        Ok(record)
    }
    /// SHA-256 of the canonical bytes: the identity that receipts, ledger
    /// entries, void records and seals cite.
    pub fn sha256(&self) -> Result<String, String> {
        Ok(hash(&self.canonical_bytes()?))
    }
}

fn validate_prior_audits(record: &PrecommitRecord) -> Result<(), String> {
    let Some(prior) = &record.prior_audits else {
        return Ok(());
    };
    require(
        (record.schema == PRECOMMIT_SCHEMA
            || record.schema == PRECOMMIT_SCHEMA_V4
            || record.schema == PRECOMMIT_SCHEMA_V5)
            && !prior.is_empty(),
        "prior audit links require a nonempty schema-v3, v4 or v5 projection",
    )?;
    let tier_order = |tier: &str| match tier {
        "v6_lite" => Some(0u8),
        "v6_deep" => Some(1u8),
        _ => None,
    };
    let order: Vec<_> = prior
        .iter()
        .map(|item| (tier_order(&item.tier), item.pack_sha256.as_str()))
        .collect();
    require(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "prior audit links are not in canonical tier and digest order",
    )?;
    let mut by_pack = BTreeMap::new();
    for item in prior {
        require(
            tier_order(&item.tier).is_some(),
            "prior audit link names an invalid tier",
        )?;
        require(
            [
                &item.pack_sha256,
                &item.custody_sha256,
                &item.comparison_sha256,
                &item.registry_head,
                &item.source_manifest_sha256,
                &item.driver_sha256,
                &item.replaced_by_pack_sha256,
            ]
            .into_iter()
            .chain(item.adjudication_sha256.iter())
            .all(|value| digest_valid(value)),
            "invalid prior audit link digest",
        )?;
        require(
            item.company_count > 0 && item.session_count > 0,
            "prior audit link has empty roster or session counts",
        )?;
        require(
            item.pack_sha256 != item.replaced_by_pack_sha256,
            "a prior audit link must name a different successor pack",
        )?;
        require(
            by_pack.insert(item.pack_sha256.as_str(), item).is_none(),
            "duplicate prior audit pack link",
        )?;
    }
    for item in prior {
        let current = &record.tier(&item.tier)?.audit_pack_sha256;
        let mut next = item.replaced_by_pack_sha256.as_str();
        let mut seen = BTreeSet::from([item.pack_sha256.as_str()]);
        while next != current {
            require(seen.insert(next), "prior audit link chain contains a cycle")?;
            let successor = by_pack.get(next).ok_or_else(|| {
                "prior audit link does not lead to its current tier pack".to_owned()
            })?;
            require(
                successor.tier == item.tier,
                "prior audit link crosses ranked tiers",
            )?;
            next = successor.replaced_by_pack_sha256.as_str();
        }
    }
    Ok(())
}

/// Publication evidence for one precommit record. `push_unix_time` is the
/// operator's reading of the public push record. The token is carried
/// opaquely: nothing here verifies its signature or reads its time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecommitReceipt {
    pub schema: String,
    pub precommit_sha256: String,
    /// Public-repository commit that added the record and its ledger entry.
    pub commit_id: String,
    pub push_unix_time: u64,
    /// DER RFC 3161 timestamp response over the record's SHA-256, standard base64.
    pub rfc3161_token_base64: String,
}
impl PrecommitReceipt {
    /// The DER timestamp response, for a verifier outside this crate.
    pub fn token_der(&self) -> Result<Vec<u8>, String> {
        STANDARD
            .decode(&self.rfc3161_token_base64)
            .ok()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| "invalid RFC 3161 token encoding".to_owned())
    }
    /// Structural binding only. A sealing record must be pushed before its round.
    pub fn validate(&self, record: &PrecommitRecord) -> Result<(), String> {
        require(
            self.schema == PRECOMMIT_RECEIPT_SCHEMA,
            "invalid precommit receipt schema",
        )?;
        require(
            self.precommit_sha256 == record.sha256()?,
            "receipt names another precommit record",
        )?;
        require(
            matches!(self.commit_id.len(), 40 | 64)
                && self
                    .commit_id
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "invalid receipt commit ID",
        )?;
        require(
            STANDARD
                .decode(&self.rfc3161_token_base64)
                .is_ok_and(|token| !token.is_empty()),
            "invalid RFC 3161 token encoding",
        )?;
        require(
            !record.sealing || self.push_unix_time < record.round_unix_time,
            "a sealing precommit must be pushed before its round",
        )
    }
}

/// Public notice that a precommit will never be sealed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoidRecord {
    pub schema: String,
    pub precommit_sha256: String,
    pub round: u64,
    pub failing_receipt_sha256: String,
}
impl VoidRecord {
    pub fn validate(&self) -> Result<(), String> {
        require(
            self.schema == PRECOMMIT_VOID_SCHEMA
                && digest_valid(&self.precommit_sha256)
                && digest_valid(&self.failing_receipt_sha256),
            "invalid void record",
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerPrecommit {
    pub precommit_sha256: String,
    pub version: String,
    pub round: u64,
    pub sealing: bool,
    pub generator_bundle_sha256: String,
}
impl LedgerPrecommit {
    /// The only entry under which `record` may be listed.
    pub fn of(record: &PrecommitRecord) -> Result<Self, String> {
        Ok(Self {
            precommit_sha256: record.sha256()?,
            version: record.version.clone(),
            round: record.round,
            sealing: record.sealing,
            generator_bundle_sha256: record.generator_bundle_sha256.clone(),
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LedgerEntry {
    Precommit(LedgerPrecommit),
    Void(VoidRecord),
}
/// The append-only public list of precommits and voids. A precommit that is
/// not listed cannot be sealed. A void carries no time witness, so every void
/// is treated as made after the beacon. At most one sealing precommit of a
/// stream version is live at a time: a successor is listed only after its
/// predecessor's void, so no draw can be chosen among live siblings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecommitLedger {
    pub schema: String,
    pub entries: Vec<LedgerEntry>,
}
impl PrecommitLedger {
    pub fn validate(&self) -> Result<(), String> {
        require(
            self.schema == PRECOMMIT_LEDGER_SCHEMA,
            "invalid precommit ledger schema",
        )?;
        let mut listed = BTreeSet::new();
        let mut live: BTreeMap<&String, &LedgerPrecommit> = BTreeMap::new();
        for entry in &self.entries {
            match entry {
                LedgerEntry::Precommit(precommit) => {
                    require(
                        digest_valid(&precommit.precommit_sha256)
                            && digest_valid(&precommit.generator_bundle_sha256)
                            && token_valid(&precommit.version)
                            && beacon::round_time(precommit.round).is_some(),
                        "invalid ledger precommit entry",
                    )?;
                    require(
                        listed.insert(&precommit.precommit_sha256),
                        "duplicate ledger precommit entry",
                    )?;
                    if precommit.sealing {
                        require(
                            live.values()
                                .all(|other| other.version != precommit.version),
                            "a sealing precommit of this version is still live; void it first",
                        )?;
                        live.insert(&precommit.precommit_sha256, precommit);
                    }
                }
                LedgerEntry::Void(void) => {
                    void.validate()?;
                    require(
                        live.remove(&void.precommit_sha256)
                            .is_some_and(|precommit| precommit.round == void.round),
                        "void record does not match a live sealing precommit listed before it",
                    )?;
                }
            }
        }
        Ok(())
    }
    /// Admits a sealing record of this kernel's stream version that is listed,
    /// not void, supersedes exactly the precommits of its version voided before
    /// it and commits a generator bundle none of them committed. `superseded`
    /// holds those predecessors' records in `supersedes` order: each must be the
    /// record its ledger entry names, so the bundle rule reads the records and
    /// not operator-written ledger text. Returns the voided count the seal states.
    pub fn admit(
        &self,
        record: &PrecommitRecord,
        superseded: &[PrecommitRecord],
    ) -> Result<u32, String> {
        self.validate()?;
        require(record.sealing, "a rehearsal precommit cannot be sealed")?;
        require(
            record.version == pack::STREAM_VERSION,
            "precommit names a stream version this kernel does not seal",
        )?;
        let own = LedgerPrecommit::of(record)?;
        let mut listed = BTreeMap::new();
        let mut voided = Vec::new();
        let mut found = None;
        for entry in &self.entries {
            match entry {
                LedgerEntry::Precommit(precommit)
                    if precommit.precommit_sha256 == own.precommit_sha256 =>
                {
                    require(
                        *precommit == own,
                        "ledger entry disagrees with the precommit record",
                    )?;
                    found = Some(voided.clone());
                }
                LedgerEntry::Precommit(precommit) => {
                    listed.insert(&precommit.precommit_sha256, precommit);
                }
                LedgerEntry::Void(void) => {
                    require(
                        void.precommit_sha256 != own.precommit_sha256,
                        "precommit is void",
                    )?;
                    // `validate` allows one live sealing precommit per version, so
                    // no sibling of this version can be voided after the record's entry.
                    voided.extend(
                        listed
                            .get(&void.precommit_sha256)
                            .copied()
                            .filter(|precommit| precommit.version == own.version),
                    );
                }
            }
        }
        let voided = found.ok_or("precommit is not in the public ledger")?;
        require(
            voided
                .iter()
                .map(|precommit| &precommit.precommit_sha256)
                .eq(&record.supersedes),
            "precommit must supersede exactly the precommits voided before it, in ledger order",
        )?;
        require(
            superseded.len() == voided.len(),
            "every superseded precommit record is required, in order",
        )?;
        for (entry, predecessor) in voided.iter().zip(superseded) {
            require(
                LedgerPrecommit::of(predecessor)? == **entry,
                "a superseded precommit record disagrees with its ledger entry",
            )?;
            require(
                predecessor.generator_bundle_sha256 != record.generator_bundle_sha256,
                "a successor precommit must commit a different generator bundle",
            )?;
        }
        u32::try_from(voided.len()).map_err(|_| "too many voided precommits".to_owned())
    }
}

#[cfg(test)]
mod precommit_tests {
    use super::*;

    const ROUND: u64 = 40_000_000;
    const ROUND_TIME: u64 = 1_812_803_364;
    fn digest(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }
    fn tier(n: u8) -> TierCommitment {
        TierCommitment {
            plan_sha256: digest(n),
            pack_commitment_sha256: digest(n + 1),
            audit_pack_sha256: digest(n + 2),
            audit_summary_sha256: digest(n + 3),
            productions_sha256: digest(n + 4),
            audit_production_index_sha256: digest(n + 6),
            clean_room_comparison_sha256: Some(digest(n + 5)),
        }
    }
    /// Recomputes both tier pack commitments after an edit to what they bind.
    fn bound(mut record: PrecommitRecord) -> PrecommitRecord {
        record.tiers.v6_lite.pack_commitment_sha256 = record.pack_commitment("v6_lite").unwrap();
        record.tiers.v6_deep.pack_commitment_sha256 = record.pack_commitment("v6_deep").unwrap();
        record
    }
    fn record() -> PrecommitRecord {
        bound(unbound())
    }
    fn unbound() -> PrecommitRecord {
        PrecommitRecord {
            schema: PRECOMMIT_SCHEMA.into(),
            version: "v6".into(),
            sealing: true,
            supersedes: vec![],
            chain_hash: beacon::QUICKNET.chain_hash.into(),
            round: ROUND,
            round_unix_time: ROUND_TIME,
            public_kernel_revision: "kernel-1".into(),
            generator_revision: "generator-1".into(),
            replay_revision: "replay-1".into(),
            reference_tool_revision: "reference-1".into(),
            scoring_revision: "scoring-1".into(),
            source_manifest_sha256: digest(1),
            driver_sha256: digest(2),
            spec_sha256: digest(3),
            schema_sha256: digest(4),
            generator_bundle_sha256: digest(5),
            generator_binary_sha256: digest(6),
            key_commitment: hex::encode(pack::key_commitment(&[7; 32]).unwrap()),
            audit_session_registry_head: digest(8),
            dev_clean_room_comparison_sha256: Some(digest(9)),
            prior_audits: None,
            direct_obligations: None,
            release_calibration_sha256: None,
            release_review_sha256: None,
            public_audit: None,
            calibration: None,
            private_evidence: None,
            tiers: PrecommitTiers {
                v6_lite: tier(0x10),
                v6_deep: tier(0x20),
            },
        }
    }
    fn edited(edit: impl FnOnce(&mut PrecommitRecord)) -> PrecommitRecord {
        let mut record = record();
        edit(&mut record);
        record
    }
    /// An edited record whose tier pack commitments still hold.
    fn rebound(edit: impl FnOnce(&mut PrecommitRecord)) -> PrecommitRecord {
        bound(edited(edit))
    }

    #[test]
    fn tier_pack_commitments_bind_the_generator_key_and_plan() {
        let record = record();
        assert_ne!(
            record.tiers.v6_lite.pack_commitment_sha256,
            record.tiers.v6_deep.pack_commitment_sha256
        );
        let error = unbound().validate().unwrap_err();
        assert!(error.contains("pack commitment"), "{error}");
        for stale in [
            edited(|r| r.generator_bundle_sha256 = digest(0x55)),
            edited(|r| r.generator_binary_sha256 = digest(0x55)),
            edited(|r| r.key_commitment = digest(0x55)),
            edited(|r| r.tiers.v6_lite.plan_sha256 = digest(0x55)),
            edited(|r| r.tiers.v6_deep.plan_sha256 = digest(0x55)),
            edited(|r| {
                let lite = r.tiers.v6_lite.pack_commitment_sha256.clone();
                r.tiers.v6_deep.pack_commitment_sha256 = lite;
            }),
        ] {
            assert!(stale.validate().is_err());
            assert!(bound(stale).validate().is_ok());
        }
        assert!(record.pack_commitment("v6_dev").is_err());
    }

    #[test]
    fn canonical_bytes_are_fixed_and_round_trip() {
        let expected = [
            r#"{"schema":"identitybench.v6.precommit.v3","version":"v6","sealing":true,"#,
            r#""supersedes":[],"chain_hash":"52db9ba70e0cc0f6eaf7803dd07447a1f5477735fd3f661792ba94600c84e971","#,
            r#""round":40000000,"round_unix_time":1812803364,"public_kernel_revision":"kernel-1","#,
            r#""generator_revision":"generator-1","replay_revision":"replay-1","#,
            r#""reference_tool_revision":"reference-1","scoring_revision":"scoring-1","#,
            r#""source_manifest_sha256":"D01","driver_sha256":"D02","spec_sha256":"D03","#,
            r#""schema_sha256":"D04","generator_bundle_sha256":"D05","generator_binary_sha256":"D06","#,
            r#""key_commitment":"a20d442b67a7e33d12c027f0f8c499ba8a89ab7a30bbb078a7c0d08caf8bc313","#,
            r#""audit_session_registry_head":"D08","dev_clean_room_comparison_sha256":"D09","#,
            r#""tiers":{"v6_lite":{"plan_sha256":"D10","pack_commitment_sha256":"LITE","#,
            r#""audit_pack_sha256":"D12","audit_summary_sha256":"D13","productions_sha256":"D14","#,
            r#""audit_production_index_sha256":"D16","clean_room_comparison_sha256":"D15"},"#,
            r#""v6_deep":{"plan_sha256":"D20","pack_commitment_sha256":"DEEP","#,
            r#""audit_pack_sha256":"D22","audit_summary_sha256":"D23","productions_sha256":"D24","#,
            r#""audit_production_index_sha256":"D26","clean_room_comparison_sha256":"D25"}}}"#,
        ]
        .concat()
        .replace("LITE", &record().pack_commitment("v6_lite").unwrap())
        .replace("DEEP", &record().pack_commitment("v6_deep").unwrap());
        // `Dnn` stands for the byte `nn` repeated 32 times.
        let expected = [
            1u8, 2, 3, 4, 5, 6, 8, 9, 0x10, 0x12, 0x13, 0x14, 0x15, 0x16, 0x20, 0x22, 0x23, 0x24,
            0x25, 0x26,
        ]
        .into_iter()
        .fold(expected, |text, n| {
            text.replace(&format!("\"D{n:02x}\""), &format!("\"{}\"", digest(n)))
        });
        let bytes = record().canonical_bytes().unwrap();
        assert_eq!(String::from_utf8(bytes.clone()).unwrap(), expected);
        assert_eq!(PrecommitRecord::parse(&bytes).unwrap(), record());
        assert_eq!(record().sha256().unwrap(), hash(&bytes));
        let mut historical = record();
        historical.schema = PRECOMMIT_SCHEMA_V2.into();
        historical.dev_clean_room_comparison_sha256 = None;
        let historical_bytes = historical.canonical_bytes().unwrap();
        let historical_expected = expected
            .replace(PRECOMMIT_SCHEMA, PRECOMMIT_SCHEMA_V2)
            .replace(
                &format!(r#","dev_clean_room_comparison_sha256":"{}""#, digest(9)),
                "",
            );
        assert_eq!(
            String::from_utf8(historical_bytes.clone()).unwrap(),
            historical_expected
        );
        assert_eq!(historical.sha256().unwrap(), hash(&historical_bytes));
        assert_ne!(
            record().sha256().unwrap(),
            edited(|r| r.sealing = false).sha256().unwrap()
        );
    }

    fn public_only_record() -> PrecommitRecord {
        let mut value = record();
        value.schema = PRECOMMIT_SCHEMA_V6.into();
        value.tiers.v6_lite.clean_room_comparison_sha256 = None;
        value.tiers.v6_deep.clean_room_comparison_sha256 = None;
        value.release_calibration_sha256 = Some(digest(0x71));
        value.release_review_sha256 = Some(digest(0x72));
        let direct_tier = || DirectAuditCommitment {
            proof_manifest_sha256: digest(0x73),
            target_contract_sha256: digest(0x74),
            tier_gate: Some(PrivateTierGate {
                coverage_matrix_sha256: digest(0x75),
                broad_expected: 10,
                broad_covered: 10,
                broad_operator: 2,
            }),
            direct_disclosure: Some(DirectDisclosure {
                scope: DIRECT_DISCLOSURE_SCOPE.into(),
                expected: 10,
                covered: 7,
                missing: 3,
                detail_sha256: digest(0x76),
            }),
            reexecution: None,
        };
        value.direct_obligations = Some(DirectObligations {
            dev: DirectDevCommitment {
                evidence_sha256: digest(0x77),
                target_contract_sha256: digest(0x74),
            },
            v6_lite: Some(direct_tier()),
            v6_deep: Some(direct_tier()),
        });
        value
    }

    #[test]
    fn schema_v6_omits_only_private_comparisons_and_preserves_pack_commitments() {
        let value = public_only_record();
        let bytes = value.canonical_bytes().unwrap();
        assert_eq!(PrecommitRecord::parse(&bytes).unwrap(), value);
        let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for tier in ["v6_lite", "v6_deep"] {
            assert!(
                wire["tiers"][tier]
                    .get("clean_room_comparison_sha256")
                    .is_none()
            );
            assert_eq!(
                value.pack_commitment(tier).unwrap(),
                record().pack_commitment(tier).unwrap()
            );
            assert_eq!(
                value.tier(tier).unwrap().plan_sha256,
                record().tier(tier).unwrap().plan_sha256
            );
            assert_eq!(
                value.tier(tier).unwrap().audit_pack_sha256,
                record().tier(tier).unwrap().audit_pack_sha256
            );
        }
        assert!(wire.get("dev_clean_room_comparison_sha256").is_some());
        assert!(wire.get("prior_audits").is_none());
        let mut noncanonical = wire;
        noncanonical["tiers"]["v6_lite"]["clean_room_comparison_sha256"] = serde_json::Value::Null;
        assert!(PrecommitRecord::parse(&serde_json::to_vec(&noncanonical).unwrap()).is_err());
    }

    #[test]
    fn schema_v6_refuses_missing_public_gates_private_audits_and_weakened_broad_gates() {
        for mode in 0..13 {
            let mut bad = public_only_record();
            match mode {
                0 => bad.sealing = false,
                1 => bad.dev_clean_room_comparison_sha256 = None,
                2 => bad.dev_clean_room_comparison_sha256 = Some(REHEARSAL_NO_CLEAN_ROOM.into()),
                3 => bad.release_calibration_sha256 = None,
                4 => bad.release_review_sha256 = None,
                5 => {
                    bad.release_calibration_sha256 = None;
                    bad.release_review_sha256 = None;
                }
                6 => bad.tiers.v6_lite.clean_room_comparison_sha256 = Some(digest(0x78)),
                7 => {
                    bad.tiers.v6_deep.clean_room_comparison_sha256 =
                        Some(REHEARSAL_NO_CLEAN_ROOM.into())
                }
                8 => bad.prior_audits = Some(vec![]),
                9 => bad.direct_obligations = None,
                10 => {
                    bad.direct_obligations
                        .as_mut()
                        .unwrap()
                        .v6_lite
                        .as_mut()
                        .unwrap()
                        .tier_gate
                        .as_mut()
                        .unwrap()
                        .broad_covered = 9
                }
                11 => {
                    bad.direct_obligations
                        .as_mut()
                        .unwrap()
                        .v6_deep
                        .as_mut()
                        .unwrap()
                        .direct_disclosure = None
                }
                12 => bad.tiers.v6_deep.plan_sha256 = digest(0x79),
                _ => unreachable!(),
            }
            assert!(bad.validate().is_err(), "{mode}");
            assert!(bad.canonical_bytes().is_err(), "{mode}");
        }
        for schema in [
            PRECOMMIT_SCHEMA_V2,
            PRECOMMIT_SCHEMA,
            PRECOMMIT_SCHEMA_V4,
            PRECOMMIT_SCHEMA_V5,
        ] {
            let mut old = public_only_record();
            old.schema = schema.into();
            assert!(
                old.validate()
                    .unwrap_err()
                    .contains("private comparison fields"),
                "{schema}"
            );
        }
    }

    fn certified_record() -> PrecommitRecord {
        let mut value = public_only_record();
        value.public_audit = Some(PublicAuditCertification {
            status: PUBLIC_AUDIT_OWNER_CERTIFIED.into(),
            replaces_condition: REPLACED_PUBLIC_DEV_CONDITION.into(),
            certification_sha256: digest(0x81),
            date_utc: "2026-12-10".into(),
            comparison_sha256: digest(9),
            comparison_driver_sha256: digest(0x82),
            registry_head: digest(8),
            comparison_passed: false,
            companies: 12,
            companies_outright: 1,
            sessions: 8,
            sessions_locked: 3,
            findings_blocking: 19,
        });
        value
    }

    /// Amendment 2026-12-10: an owner certification is an optional, bound field of a schema-v6
    /// sealing record. An uncertified record keeps its exact canonical bytes.
    #[test]
    fn an_owner_audit_certification_is_bound_to_the_dev_comparison_and_absent_bytes_are_unchanged()
    {
        let plain = public_only_record().canonical_bytes().unwrap();
        assert!(!String::from_utf8(plain).unwrap().contains("public_audit"));
        let certified = certified_record();
        let bytes = certified.canonical_bytes().unwrap();
        assert_eq!(PrecommitRecord::parse(&bytes).unwrap(), certified);
        assert_ne!(
            certified.sha256().unwrap(),
            public_only_record().sha256().unwrap()
        );
        let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(wire["public_audit"]["status"], "owner_certified");
        assert_eq!(wire["public_audit"]["companies_outright"], 1);
        for mode in 0..11 {
            let mut bad = certified_record();
            let certification = bad.public_audit.as_mut().unwrap();
            match mode {
                0 => certification.status = "passed".into(),
                1 => certification.replaces_condition = "public_dev_direct".into(),
                2 => certification.comparison_sha256 = digest(0x83),
                3 => certification.registry_head = digest(0x84),
                4 => certification.comparison_passed = true,
                5 => certification.companies_outright = 13,
                6 => certification.date_utc = "2026-13-10".into(),
                7 => certification.certification_sha256 = "x".into(),
                8 => certification.sessions_locked = 9,
                9 => bad.schema = PRECOMMIT_SCHEMA_V5.into(),
                10 => bad.sealing = false,
                _ => unreachable!(),
            }
            assert!(bad.validate().is_err(), "{mode}");
        }
        assert!(utc_date_valid("2026-12-10"));
        for date in [
            "2026-12-1",
            "2026/12/10",
            "26-12-10xx",
            "2026-00-10",
            "2026-12-32",
        ] {
            assert!(!utc_date_valid(date), "{date}");
        }
    }

    fn calibration_certified_record() -> PrecommitRecord {
        let mut value = public_only_record();
        value.release_calibration_sha256 = Some(digest(0x91));
        value.calibration = Some(CalibrationCertification {
            status: CALIBRATION_OWNER_CERTIFIED.into(),
            replaces_condition: REPLACED_RELEASE_CALIBRATION_CONDITION.into(),
            certification_sha256: digest(0x91),
            date_utc: "2026-12-10".into(),
            panels: vec![
                CertifiedCalibrationPanel {
                    panel_id: "v6cal-r1".into(),
                    manifest_sha256: digest(0x92),
                    preregistration_sha256: digest(0x93),
                },
                CertifiedCalibrationPanel {
                    panel_id: "v6cal-r4".into(),
                    manifest_sha256: digest(0x94),
                    preregistration_sha256: digest(0x95),
                },
            ],
        });
        value
    }

    /// Amendment 2026-12-10: an owner calibration certification is the record's release
    /// calibration commitment; an uncertified record keeps its exact canonical bytes.
    #[test]
    fn an_owner_calibration_certification_is_the_release_calibration_commitment() {
        let plain = public_only_record().canonical_bytes().unwrap();
        assert!(
            !String::from_utf8(plain)
                .unwrap()
                .contains("calibration\":{")
        );
        let certified = calibration_certified_record();
        let bytes = certified.canonical_bytes().unwrap();
        assert_eq!(PrecommitRecord::parse(&bytes).unwrap(), certified);
        let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(wire["calibration"]["status"], "owner_certified");
        assert_eq!(wire["release_calibration_sha256"], digest(0x91));
        for mode in 0..10 {
            let mut bad = calibration_certified_record();
            let certification = bad.calibration.as_mut().unwrap();
            match mode {
                0 => certification.status = "passed".into(),
                1 => certification.replaces_condition = "release_calibration".into(),
                2 => certification.certification_sha256 = digest(0x96),
                3 => certification.date_utc = "2026-12-1".into(),
                4 => certification.panels.clear(),
                5 => certification.panels[1].panel_id = "v6cal-r1".into(),
                6 => certification.panels[1].manifest_sha256 = digest(0x92),
                7 => certification.panels[0].preregistration_sha256 = "x".into(),
                8 => bad.schema = PRECOMMIT_SCHEMA_V5.into(),
                9 => bad.release_calibration_sha256 = Some(digest(0x71)),
                _ => unreachable!(),
            }
            assert!(bad.validate().is_err(), "{mode}");
        }
    }

    fn private_certified_record() -> PrecommitRecord {
        let mut value = certified_record();
        let tier = |commitment: &TierCommitment, panel: &str| CertifiedPrivateTier {
            plan_sha256: commitment.plan_sha256.clone(),
            audit_pack_sha256: commitment.audit_pack_sha256.clone(),
            productions_sha256: commitment.productions_sha256.clone(),
            audit_production_index_sha256: commitment.audit_production_index_sha256.clone(),
            audit_summary_sha256: commitment.audit_summary_sha256.clone(),
            replay: "passed".into(),
            derive_evidence_sha256: digest(0xa1),
            proof_panel: panel.into(),
            proof_panel_audit_sha256: (panel == "passed").then(|| digest(0xa2)),
            coverage_receipt_sha256: None,
        };
        value.private_evidence = Some(PrivateEvidenceCertification {
            status: PRIVATE_EVIDENCE_OWNER_CERTIFIED.into(),
            replaces_condition: REPLACED_PRIVATE_EVIDENCE_CONDITION.into(),
            certification_sha256: digest(0xa3),
            date_utc: "2026-12-10".into(),
            lane: "prospective-r4".into(),
            lane_driver_sha256: digest(0xa4),
            lane_source_manifest_sha256: digest(0xa5),
            audit_draw_ledger_sha256: digest(0xa6),
            v6_lite: tier(&value.tiers.v6_lite, "passed"),
            v6_deep: tier(&value.tiers.v6_deep, "failed"),
            prior_lanes: vec![CertifiedPriorPrivateLane {
                lane: "prospective-r3".into(),
                driver_sha256: digest(0xa7),
                source_manifest_sha256: digest(0xa8),
                v6_lite_audit_summary_sha256: digest(0xa9),
                v6_deep_audit_summary_sha256: digest(0xaa),
            }],
        });
        let direct = value.direct_obligations.as_mut().unwrap();
        direct.v6_lite = None;
        direct.v6_deep = None;
        value
    }

    /// Amendment 2026-12-10: an owner private evidence certification names exactly the record's
    /// corpora, discloses each tier's recorded outcome, and replaces the private-tier direct
    /// commitments; the Dev direct commitment stays. Other records keep their bytes.
    #[test]
    fn an_owner_private_evidence_certification_names_the_committed_corpora_and_outcomes() {
        let plain = certified_record().canonical_bytes().unwrap();
        let plain_text = String::from_utf8(plain).unwrap();
        assert!(!plain_text.contains("private_evidence"));
        assert!(plain_text.contains("\"v6_lite\":{\"proof_manifest_sha256\""));
        let certified = private_certified_record();
        let bytes = certified.canonical_bytes().unwrap();
        assert_eq!(PrecommitRecord::parse(&bytes).unwrap(), certified);
        let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(wire["private_evidence"]["status"], "owner_certified");
        assert_eq!(wire["private_evidence"]["v6_deep"]["proof_panel"], "failed");
        assert!(wire["direct_obligations"].get("v6_lite").is_none());
        assert_eq!(
            wire["direct_obligations"]["dev"]["evidence_sha256"],
            digest(0x77)
        );
        // Without the certification, a record may not drop its private-tier commitments.
        let mut dropped = private_certified_record();
        dropped.private_evidence = None;
        assert!(dropped.validate().is_err());
        for mode in 0..15 {
            let mut bad = private_certified_record();
            let certification = bad.private_evidence.as_mut().unwrap();
            match mode {
                0 => certification.status = "passed".into(),
                1 => certification.replaces_condition = "custody".into(),
                2 => certification.v6_lite.plan_sha256 = digest(0xab),
                3 => certification.v6_deep.audit_pack_sha256 = digest(0xab),
                4 => certification.v6_lite.audit_summary_sha256 = digest(0xab),
                5 => certification.v6_deep.audit_production_index_sha256 = digest(0xab),
                6 => certification.v6_deep.proof_panel_audit_sha256 = Some(digest(0xab)),
                7 => certification.v6_lite.proof_panel_audit_sha256 = None,
                8 => certification.v6_lite.replay = "skipped".into(),
                9 => certification.prior_lanes[0].lane = "prospective-r4".into(),
                10 => certification.lane_driver_sha256 = "x".into(),
                11 => certification.date_utc = "2026-13-10".into(),
                12 => bad.public_audit = None,
                13 => {
                    bad.direct_obligations.as_mut().unwrap().v6_lite =
                        certified_record().direct_obligations.unwrap().v6_lite
                }
                14 => bad.tiers.v6_lite.clean_room_comparison_sha256 = Some(digest(0xab)),
                _ => unreachable!(),
            }
            assert!(bad.validate().is_err(), "{mode}");
        }
    }

    /// Schema v5 binds each private tier's complete broad panel as its gate and the direct
    /// counts as a disclosure; incomplete direct counts are accepted only as a disclosure.
    #[test]
    fn schema_v5_binds_private_tier_gate_and_direct_disclosure() {
        let contract = digest(0x73);
        let tier = |missing: u64| DirectAuditCommitment {
            proof_manifest_sha256: contract.clone(),
            target_contract_sha256: contract.clone(),
            tier_gate: Some(PrivateTierGate {
                coverage_matrix_sha256: digest(0x75),
                broad_expected: 10,
                broad_covered: 10,
                broad_operator: 2,
            }),
            direct_disclosure: Some(DirectDisclosure {
                scope: DIRECT_DISCLOSURE_SCOPE.into(),
                expected: 10,
                covered: 10 - missing,
                missing,
                detail_sha256: digest(0x76),
            }),
            reexecution: None,
        };
        let mut v5 = record();
        v5.schema = PRECOMMIT_SCHEMA_V5.into();
        v5.direct_obligations = Some(DirectObligations {
            dev: DirectDevCommitment {
                evidence_sha256: contract.clone(),
                target_contract_sha256: contract.clone(),
            },
            v6_lite: Some(tier(3)),
            v6_deep: Some(tier(0)),
        });
        assert!(v5.validate().is_ok(), "incomplete direct, disclosed");
        assert_eq!(
            PrecommitRecord::parse(&v5.canonical_bytes().unwrap()).unwrap(),
            v5
        );
        let refused = |edit: &dyn Fn(&mut DirectAuditCommitment)| {
            let mut record = v5.clone();
            edit(
                &mut record
                    .direct_obligations
                    .as_mut()
                    .unwrap()
                    .v6_lite
                    .as_mut()
                    .unwrap(),
            );
            record.validate().unwrap_err()
        };
        assert!(refused(&|t| t.tier_gate.as_mut().unwrap().broad_covered = 9).contains("broad"));
        assert!(refused(&|t| t.tier_gate = None).contains("disclosure"));
        assert!(refused(&|t| t.direct_disclosure = None).contains("disclosure"));
        assert!(
            refused(&|t| t.direct_disclosure.as_mut().unwrap().scope = "passed".into())
                .contains("inconsistent")
        );
        assert!(
            refused(&|t| t.direct_disclosure.as_mut().unwrap().missing = 4)
                .contains("inconsistent")
        );
        assert!(
            refused(&|t| t.direct_disclosure.as_mut().unwrap().detail_sha256 = "x".into())
                .contains("invalid precommit digest")
        );
        // Counts that only sum to the tier by wrapping are refused, not accepted or a panic.
        assert!(
            refused(&|t| {
                let disclosure = t.direct_disclosure.as_mut().unwrap();
                disclosure.covered = u64::MAX;
                disclosure.missing = 11;
            })
            .contains("inconsistent")
        );
        // The optional re-execution path: absent stays byte-identical to earlier v5 records;
        // present, it is inline without a receipt or a receipt with its lowercase SHA-256.
        assert!(
            !String::from_utf8(v5.canonical_bytes().unwrap())
                .unwrap()
                .contains("reexecution")
        );
        for (mode, receipt, accepted) in [
            ("inline", None, true),
            ("receipt", Some(digest(0x77)), true),
            ("inline", Some(digest(0x77)), false),
            ("receipt", None, false),
            ("receipt", Some("X".repeat(64)), false),
            ("cached", None, false),
        ] {
            let mut record = v5.clone();
            record
                .direct_obligations
                .as_mut()
                .unwrap()
                .v6_deep
                .as_mut()
                .unwrap()
                .reexecution = Some(ReexecutionPath {
                mode: mode.into(),
                receipt_sha256: receipt,
            });
            assert_eq!(record.validate().is_ok(), accepted, "{mode}");
            if accepted {
                assert_eq!(
                    PrecommitRecord::parse(&record.canonical_bytes().unwrap()).unwrap(),
                    record
                );
            }
        }
        // A v4 record never carries the v5 fields, and a v5 tier block never parses as v4.
        let mut v4 = v5.clone();
        v4.schema = PRECOMMIT_SCHEMA_V4.into();
        assert!(v4.validate().unwrap_err().contains("schema-v4"));
    }

    #[test]
    fn schema_v4_requires_complete_direct_obligations_with_one_target_contract() {
        let contract_digest = digest(0x73);
        let mut v4 = record();
        v4.schema = PRECOMMIT_SCHEMA_V4.into();
        v4.direct_obligations = Some(DirectObligations {
            dev: DirectDevCommitment {
                evidence_sha256: contract_digest.clone(),
                target_contract_sha256: contract_digest.clone(),
            },
            v6_lite: Some(DirectAuditCommitment {
                proof_manifest_sha256: contract_digest.clone(),
                target_contract_sha256: contract_digest.clone(),
                tier_gate: None,
                direct_disclosure: None,
                reexecution: None,
            }),
            v6_deep: Some(DirectAuditCommitment {
                proof_manifest_sha256: contract_digest.clone(),
                target_contract_sha256: contract_digest.clone(),
                tier_gate: None,
                direct_disclosure: None,
                reexecution: None,
            }),
        });
        assert!(v4.validate().is_ok());
        assert_eq!(
            PrecommitRecord::parse(&v4.canonical_bytes().unwrap()).unwrap(),
            v4
        );

        assert!(
            edited(|r| {
                r.schema = PRECOMMIT_SCHEMA_V4.into();
                r.direct_obligations = None;
            })
            .validate()
            .unwrap_err()
            .contains("direct obligations")
        );
        assert!(
            edited(|r| {
                r.direct_obligations = Some(v4.direct_obligations.clone().unwrap());
            })
            .validate()
            .unwrap_err()
            .contains("direct obligations")
        );

        let mismatch = {
            let mut record = v4.clone();
            record
                .direct_obligations
                .as_mut()
                .unwrap()
                .v6_deep
                .as_mut()
                .unwrap()
                .target_contract_sha256 = digest(0x74);
            record
        };
        assert!(
            mismatch
                .validate()
                .unwrap_err()
                .contains("different target contracts")
        );
        let invalid_digest = {
            let mut record = v4.clone();
            record
                .direct_obligations
                .as_mut()
                .unwrap()
                .v6_lite
                .as_mut()
                .unwrap()
                .proof_manifest_sha256 = "not-a-digest".into();
            record
        };
        assert!(
            invalid_digest
                .validate()
                .unwrap_err()
                .contains("invalid precommit digest")
        );

        let mut partial: serde_json::Value =
            serde_json::from_slice(&v4.canonical_bytes().unwrap()).unwrap();
        partial["direct_obligations"]["v6_deep"]
            .as_object_mut()
            .unwrap()
            .remove("target_contract_sha256");
        assert!(PrecommitRecord::parse(&serde_json::to_vec(&partial).unwrap()).is_err());
    }

    #[test]
    fn parse_rejects_unknown_missing_duplicate_and_non_canonical_fields() {
        let text = String::from_utf8(record().canonical_bytes().unwrap()).unwrap();
        let parse = |text: String| PrecommitRecord::parse(text.as_bytes());
        assert!(parse(text.clone()).is_ok());
        assert!(parse(text.replacen('{', r#"{"seed":"00","#, 1)).is_err());
        assert!(
            parse(text.replacen(r#"{"plan_sha256""#, r#"{"ids":[],"plan_sha256""#, 1)).is_err()
        );
        let dev = format!(
            r#""v6_dev":{},"v6_deep""#,
            serde_json::to_string(&tier(0x30)).unwrap()
        );
        assert!(parse(text.replacen(r#""v6_deep""#, &dev, 1)).is_err());
        assert!(parse(text.replacen(r#""v6_deep""#, r#""v6_dev""#, 1)).is_err());
        assert!(parse(text.replacen(r#""sealing":true,"#, "", 1)).is_err());
        assert!(
            parse(text.replacen(
                r#""sealing":true,"#,
                r#""sealing":true,"sealing":false,"#,
                1
            ))
            .is_err()
        );
        let error = parse(text.replacen(r#""round":"#, r#""round": "#, 1)).unwrap_err();
        assert!(error.contains("canonical"), "{error}");
        let moved = text.replacen(
            r#""version":"v6","sealing":true,"#,
            r#""sealing":true,"version":"v6","#,
            1,
        );
        assert_ne!(moved, text);
        assert!(parse(moved).unwrap_err().contains("canonical"));
    }

    #[test]
    fn schema_v2_historical_bytes_remain_verifiable_without_dev_field() {
        let mut historical = record();
        historical.schema = PRECOMMIT_SCHEMA_V2.into();
        historical.dev_clean_room_comparison_sha256 = None;
        let bytes = historical.canonical_bytes().unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains(r#""schema":"identitybench.v6.precommit.v2""#));
        assert!(!text.contains("dev_clean_room_comparison_sha256"));
        assert_eq!(PrecommitRecord::parse(&bytes).unwrap(), historical);
        assert_eq!(historical.canonical_bytes().unwrap(), bytes);
    }

    #[test]
    fn prior_audit_projection_is_optional_canonical_and_chains_to_current_pack() {
        let projection = |pack: u8, successor: u8| PriorAuditProjection {
            tier: "v6_lite".into(),
            pack_sha256: digest(pack),
            custody_sha256: digest(pack + 1),
            comparison_sha256: digest(pack + 2),
            adjudication_sha256: None,
            registry_head: digest(pack + 3),
            source_manifest_sha256: digest(pack + 4),
            driver_sha256: digest(pack + 5),
            company_count: 24,
            session_count: 24,
            comparison_passed: false,
            replaced_by_pack_sha256: digest(successor),
        };
        let mut linked = record();
        linked.prior_audits = Some(vec![projection(0x30, 0x31), projection(0x31, 0x12)]);
        assert!(linked.validate().is_ok());
        let bytes = linked.canonical_bytes().unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("prior_audits"));
        assert!(!text.contains("/private/") && !text.contains("company_id"));
        assert_eq!(PrecommitRecord::parse(&bytes).unwrap(), linked);

        let mut disconnected = linked.clone();
        disconnected.prior_audits.as_mut().unwrap()[1].replaced_by_pack_sha256 = digest(0x32);
        assert!(
            disconnected
                .validate()
                .unwrap_err()
                .contains("does not lead")
        );

        let mut reversed = linked.clone();
        reversed.prior_audits.as_mut().unwrap().reverse();
        assert!(reversed.validate().unwrap_err().contains("canonical"));

        let mut historical = linked;
        historical.schema = PRECOMMIT_SCHEMA_V2.into();
        historical.dev_clean_room_comparison_sha256 = None;
        assert!(historical.validate().unwrap_err().contains("schema-v3"));
    }

    #[test]
    fn validation_rejects_a_foreign_chain_an_off_schedule_round_and_bad_fields() {
        assert!(record().validate().is_ok());
        assert_eq!(beacon::round_time(ROUND), Some(ROUND_TIME));
        // drand's default chained mainnet: a real chain, but not the pinned one.
        let mainnet = "8990e7a9aaed2ffed73dbd7092123d6f289930540d7651336225dc172e51b2ce";
        let error = edited(|r| r.chain_hash = mainnet.into())
            .validate()
            .unwrap_err();
        assert!(error.contains("quicknet"), "{error}");
        for record in [
            edited(|r| r.round_unix_time += 1),
            edited(|r| r.round_unix_time -= 3),
            edited(|r| r.round += 1),
            edited(|r| r.round = 0),
        ] {
            let error = record.validate().unwrap_err();
            assert!(error.contains("schedule"), "{error}");
        }
        for record in [
            edited(|r| r.schema = "identitybench.v6.precommit.v1".into()),
            edited(|r| r.tiers.v6_lite.audit_production_index_sha256 = "index".into()),
            edited(|r| {
                r.tiers.v6_deep.clean_room_comparison_sha256 = Some(REHEARSAL_NO_CLEAN_ROOM.into())
            }),
            edited(|r| r.version = String::new()),
            edited(|r| r.scoring_revision = "https://example.test/rev".into()),
            edited(|r| r.spec_sha256 = digest(0xab).to_uppercase()),
            edited(|r| r.key_commitment.truncate(62)),
            edited(|r| r.tiers.v6_deep.audit_summary_sha256 = "none".into()),
            edited(|r| r.tiers.v6_lite.productions_sha256 = String::new()),
            edited(|r| r.tiers.v6_deep.clean_room_comparison_sha256 = Some("comparison".into())),
            edited(|r| r.audit_session_registry_head = "head".into()),
            edited(|r| r.supersedes = vec!["void".into()]),
            edited(|r| r.supersedes = vec![digest(9), digest(9)]),
        ] {
            assert!(record.validate().is_err());
            assert!(record.canonical_bytes().is_err());
            assert!(record.sha256().is_err());
        }
    }

    /// A rehearsal may record that no clean-room comparison was performed; a sealing record
    /// carrying that constant does not validate, encode or parse.
    #[test]
    fn only_a_rehearsal_may_pin_the_no_clean_room_constant() {
        assert_eq!(
            hash(b"identitybench.v6.rehearsal.clean-room-not-performed"),
            REHEARSAL_NO_CLEAN_ROOM
        );
        let mut rehearsal = unbound();
        rehearsal.sealing = false;
        rehearsal.tiers.v6_lite.clean_room_comparison_sha256 = Some(REHEARSAL_NO_CLEAN_ROOM.into());
        let rehearsal = bound(rehearsal);
        let bytes = rehearsal.canonical_bytes().unwrap();
        assert_eq!(PrecommitRecord::parse(&bytes).unwrap(), rehearsal);
        let mut sealing = rehearsal.clone();
        sealing.sealing = true;
        let error = sealing.validate().unwrap_err();
        assert!(error.contains("clean-room"), "{error}");
        let mut dev_sentinel = record();
        dev_sentinel.dev_clean_room_comparison_sha256 = Some(REHEARSAL_NO_CLEAN_ROOM.into());
        assert!(dev_sentinel.validate().is_err());
        let mut missing_dev = record();
        missing_dev.dev_clean_room_comparison_sha256 = None;
        assert!(missing_dev.validate().is_err());
        let forged = String::from_utf8(bytes)
            .unwrap()
            .replace("\"sealing\":false", "\"sealing\":true");
        assert!(PrecommitRecord::parse(forged.as_bytes()).is_err());
    }

    #[test]
    fn receipt_binds_the_record_and_a_sealing_push_precedes_the_round() {
        let receipt = PrecommitReceipt {
            schema: PRECOMMIT_RECEIPT_SCHEMA.into(),
            precommit_sha256: record().sha256().unwrap(),
            commit_id: "0123456789abcdef0123456789abcdef01234567".into(),
            push_unix_time: ROUND_TIME - 1,
            rfc3161_token_base64: STANDARD.encode([0x30, 0x03, 0x02, 0x01, 0x00]),
        };
        let edited = |edit: fn(&mut PrecommitReceipt)| {
            let mut receipt = receipt.clone();
            edit(&mut receipt);
            receipt
        };
        assert!(receipt.validate(&record()).is_ok());
        assert_eq!(receipt.token_der(), Ok(vec![0x30, 0x03, 0x02, 0x01, 0x00]));
        let empty = edited(|r| r.rfc3161_token_base64 = String::new());
        assert!(empty.token_der().is_err());
        let late = edited(|r| r.push_unix_time = ROUND_TIME);
        assert!(late.validate(&record()).is_err());
        let rehearsal = self::edited(|r| r.sealing = false);
        let mut rehearsed = late;
        rehearsed.precommit_sha256 = rehearsal.sha256().unwrap();
        assert!(rehearsed.validate(&rehearsal).is_ok());
        assert!(receipt.validate(&rehearsal).is_err());
        for receipt in [
            edited(|r| r.schema = PRECOMMIT_SCHEMA.into()),
            edited(|r| r.commit_id = "HEAD".into()),
            edited(|r| r.commit_id.push('0')),
            edited(|r| r.rfc3161_token_base64 = String::new()),
            edited(|r| r.rfc3161_token_base64 = "not base64".into()),
        ] {
            assert!(receipt.validate(&record()).is_err());
        }
        let json = serde_json::to_string(&receipt).unwrap();
        assert!(serde_json::from_str::<PrecommitReceipt>(&json).is_ok());
        let extra = json.replacen('{', r#"{"tsa_time":1,"#, 1);
        assert!(serde_json::from_str::<PrecommitReceipt>(&extra).is_err());
    }

    fn listed(record: &PrecommitRecord) -> LedgerEntry {
        LedgerEntry::Precommit(LedgerPrecommit::of(record).unwrap())
    }
    fn void(record: &PrecommitRecord) -> LedgerEntry {
        LedgerEntry::Void(VoidRecord {
            schema: PRECOMMIT_VOID_SCHEMA.into(),
            precommit_sha256: record.sha256().unwrap(),
            round: record.round,
            failing_receipt_sha256: digest(0x77),
        })
    }
    fn ledger(entries: Vec<LedgerEntry>) -> PrecommitLedger {
        PrecommitLedger {
            schema: PRECOMMIT_LEDGER_SCHEMA.into(),
            entries,
        }
    }

    #[test]
    fn ledger_admits_only_a_listed_live_record_that_supersedes_every_earlier_void() {
        let first = record();
        let second = rebound(|r| {
            r.supersedes = vec![first.sha256().unwrap()];
            r.generator_bundle_sha256 = digest(0x55);
        });
        let third = rebound(|r| {
            r.supersedes = vec![first.sha256().unwrap(), second.sha256().unwrap()];
            r.generator_bundle_sha256 = digest(0x56);
        });
        assert!(ledger(vec![]).admit(&first, &[]).is_err());
        assert_eq!(ledger(vec![listed(&first)]).admit(&first, &[]), Ok(0));
        let voided = ledger(vec![listed(&first), void(&first), listed(&second)]);
        assert_eq!(voided.admit(&second, std::slice::from_ref(&first)), Ok(1));
        assert!(voided.admit(&first, &[]).unwrap_err().contains("void"));
        let twice = ledger(vec![
            listed(&first),
            void(&first),
            listed(&second),
            void(&second),
            listed(&third),
        ]);
        let both = [first.clone(), second.clone()];
        assert_eq!(twice.admit(&third, &both), Ok(2));
        assert!(twice.admit(&second, std::slice::from_ref(&first)).is_err());

        // A successor may not hide, reorder or invent a void, nor reuse a voided bundle.
        for successor in [
            rebound(|r| r.generator_bundle_sha256 = digest(0x55)),
            rebound(|r| {
                r.supersedes = vec![digest(0x44)];
                r.generator_bundle_sha256 = digest(0x55);
            }),
            rebound(|r| r.supersedes = vec![first.sha256().unwrap()]),
        ] {
            let entries = vec![listed(&first), void(&first), listed(&successor)];
            let ledger = ledger(entries);
            assert!(ledger.validate().is_ok());
            assert!(
                ledger
                    .admit(&successor, std::slice::from_ref(&first))
                    .is_err()
            );
        }
        let reordered = rebound(|r| {
            r.supersedes = vec![second.sha256().unwrap(), first.sha256().unwrap()];
            r.generator_bundle_sha256 = digest(0x56);
        });
        let mut entries = twice.entries.clone();
        entries[4] = listed(&reordered);
        let swapped = [second.clone(), first.clone()];
        assert!(ledger(entries).admit(&reordered, &swapped).is_err());

        let rehearsal = edited(|r| r.sealing = false);
        assert!(ledger(vec![listed(&rehearsal)]).validate().is_ok());
        assert!(
            ledger(vec![listed(&rehearsal)])
                .admit(&rehearsal, &[])
                .is_err()
        );
        for edit in [
            (|entry| entry.generator_bundle_sha256 = digest(0x66)) as fn(&mut LedgerPrecommit),
            |entry| entry.round += 1,
            |entry| entry.version = "v6.1".into(),
        ] {
            let mut mismatched = listed(&first);
            if let LedgerEntry::Precommit(entry) = &mut mismatched {
                edit(entry);
            }
            let ledger = ledger(vec![mismatched]);
            assert!(ledger.validate().is_ok());
            assert!(ledger.admit(&first, &[]).unwrap_err().contains("disagrees"));
        }
    }

    #[test]
    fn a_sibling_precommit_cannot_be_live_beside_the_record_and_voided_later() {
        // Two draws listed before the round, the unwanted one voided after it.
        let first = record();
        let sibling = rebound(|r| r.key_commitment = digest(0x44));
        assert!(first.supersedes.is_empty() && sibling.supersedes.is_empty());
        for kept in [&first, &sibling] {
            let dropped = if kept == &first { &sibling } else { &first };
            let entries = vec![listed(&first), listed(&sibling), void(dropped)];
            let ledger = ledger(entries);
            let error = ledger.validate().unwrap_err();
            assert!(error.contains("still live"), "{error}");
            assert!(ledger.admit(kept, &[]).is_err());
        }
        assert!(
            ledger(vec![listed(&first), listed(&sibling)])
                .admit(&first, &[])
                .is_err()
        );
        // A successor listed before its predecessor's void was live beside it too.
        let early = rebound(|r| {
            r.supersedes = vec![first.sha256().unwrap()];
            r.generator_bundle_sha256 = digest(0x55);
        });
        let entries = vec![listed(&first), listed(&early), void(&first)];
        assert!(
            ledger(entries)
                .admit(&early, std::slice::from_ref(&first))
                .is_err()
        );
        // A version label does not open a second sealable slot: only this
        // kernel's version is admitted, and another version's void is not counted.
        let relabelled = rebound(|r| r.version = "v6.1".into());
        for entries in [
            vec![listed(&first), listed(&relabelled)],
            vec![listed(&first), listed(&relabelled), void(&first)],
            vec![listed(&relabelled)],
        ] {
            let ledger = ledger(entries);
            assert!(ledger.validate().is_ok());
            let error = ledger.admit(&relabelled, &[]).unwrap_err();
            assert!(error.contains("stream version"), "{error}");
        }
        let entries = vec![listed(&relabelled), void(&relabelled), listed(&first)];
        assert_eq!(ledger(entries).admit(&first, &[]), Ok(0));
        // A rehearsal is never live, so it does not block the sealing record.
        let rehearsal = edited(|r| r.sealing = false);
        assert_eq!(
            ledger(vec![listed(&rehearsal), listed(&first)]).admit(&first, &[]),
            Ok(0)
        );
    }

    #[test]
    fn a_superseded_record_must_be_the_one_its_ledger_entry_names() {
        // The predecessor committed bundle 05; its entry is rewritten to claim 99.
        let first = record();
        let reuses = rebound(|r| r.supersedes = vec![first.sha256().unwrap()]);
        assert_eq!(
            reuses.generator_bundle_sha256,
            first.generator_bundle_sha256
        );
        let mut falsified = listed(&first);
        if let LedgerEntry::Precommit(entry) = &mut falsified {
            entry.generator_bundle_sha256 = digest(0x99);
        }
        let forged = ledger(vec![falsified, void(&first), listed(&reuses)]);
        assert!(forged.validate().is_ok());
        let error = forged
            .admit(&reuses, std::slice::from_ref(&first))
            .unwrap_err();
        assert!(error.contains("disagrees with its ledger entry"), "{error}");
        // The predecessor's record is required, and a different record does not stand in.
        assert!(forged.admit(&reuses, &[]).unwrap_err().contains("required"));
        let honest = ledger(vec![listed(&first), void(&first), listed(&reuses)]);
        let error = honest
            .admit(&reuses, std::slice::from_ref(&first))
            .unwrap_err();
        assert!(error.contains("different generator bundle"), "{error}");
        let successor = rebound(|r| {
            r.supersedes = vec![first.sha256().unwrap()];
            r.generator_bundle_sha256 = digest(0x55);
        });
        let honest = ledger(vec![listed(&first), void(&first), listed(&successor)]);
        assert_eq!(
            honest.admit(&successor, std::slice::from_ref(&first)),
            Ok(1)
        );
        let stranger = rebound(|r| r.key_commitment = digest(0x44));
        assert!(honest.admit(&successor, &[stranger]).is_err());
        assert!(honest.admit(&successor, &[first.clone(), first]).is_err());
    }

    #[test]
    fn ledger_structure_is_checked() {
        let first = record();
        let rehearsal = edited(|r| r.sealing = false);
        let mut wrong_round = void(&first);
        if let LedgerEntry::Void(entry) = &mut wrong_round {
            entry.round += 1;
        }
        let mut unversioned = listed(&first);
        if let LedgerEntry::Precommit(entry) = &mut unversioned {
            entry.version = String::new();
        }
        for entries in [
            vec![unversioned],
            vec![listed(&first), listed(&first)],
            vec![void(&first)],
            vec![void(&first), listed(&first)],
            vec![listed(&first), void(&first), void(&first)],
            vec![listed(&first), wrong_round],
            vec![listed(&rehearsal), void(&rehearsal)],
        ] {
            assert!(ledger(entries).validate().is_err());
        }
        let mut wrong_schema = ledger(vec![listed(&first)]);
        wrong_schema.schema = PRECOMMIT_SCHEMA.into();
        assert!(wrong_schema.validate().is_err());

        let json = serde_json::to_string(&ledger(vec![listed(&first), void(&first)])).unwrap();
        assert!(json.contains(r#"{"kind":"precommit","precommit_sha256""#));
        assert!(json.contains(r#"{"kind":"void","schema""#));
        let parsed: PrecommitLedger = serde_json::from_str(&json).unwrap();
        assert!(parsed.validate().is_ok());
        for altered in [
            json.replacen(r#""kind":"void","#, r#""kind":"void","note":"x","#, 1),
            json.replacen(
                r#""kind":"precommit","#,
                r#""kind":"precommit","key":"x","#,
                1,
            ),
            json.replacen(r#""kind":"void""#, r#""kind":"retired""#, 1),
            json.replacen(r#"{"schema""#, r#"{"head":"x","schema""#, 1),
        ] {
            assert!(serde_json::from_str::<PrecommitLedger>(&altered).is_err());
        }
    }
}
