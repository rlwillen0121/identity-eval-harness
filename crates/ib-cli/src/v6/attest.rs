//! Offline operator attestations; no live model calls or private pack inspection.
//! A seal is signed only by `v6 seal build`, which computes every payload field.
use super::super::paths::resolve;
use super::seal;
use anyhow::{Context, Result, anyhow, ensure};
use clap::{Args, Subcommand};
use ib_v6::attestation::{
    self, RunAdmissionPayload, SealExpectations, SignedRunAdmission, SignedSeal,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Args)]
pub struct AttestArgs {
    #[command(subcommand)]
    pub command: AttestCommand,
}
#[derive(Debug, Subcommand)]
pub enum AttestCommand {
    /// Verify a seal against an independently pinned public key and either hand-pinned
    /// expectations or the published precommit, ledger, receipt, beacon round and coverage.
    VerifySeal {
        #[arg(long)]
        seal: PathBuf,
        #[arg(long)]
        public_key_file: PathBuf,
        #[arg(
            long,
            required_unless_present = "precommit",
            conflicts_with = "precommit"
        )]
        expectations: Option<PathBuf>,
        #[command(flatten)]
        public: Box<PublicSealArgs>,
    },
    /// Sign an admission payload with an operator-only 32-byte raw seed file.
    SignRun {
        #[arg(long)]
        payload: PathBuf,
        #[arg(long)]
        private_key_file: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Sign a ranked entry payload (`v6 ranked bundle`) with an operator-only seed file.
    SignEntry {
        #[arg(long)]
        payload: PathBuf,
        #[arg(long)]
        private_key_file: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Sign an independently reviewed transport or security maintenance claim with the seal authority.
    SignRankedRuntime {
        #[arg(long)]
        payload: PathBuf,
        #[arg(long)]
        candidate_source_manifest: PathBuf,
        #[arg(long)]
        candidate_source_root: PathBuf,
        #[arg(long)]
        review: PathBuf,
        #[arg(long)]
        source_review_evidence: PathBuf,
        #[arg(long)]
        build_review_evidence: PathBuf,
        #[arg(long)]
        behavior_review_evidence: PathBuf,
        #[arg(long)]
        candidate_executable: PathBuf,
        #[arg(long)]
        private_key_file: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify a compatibility claim against a pinned seal and trusted runtime inputs.
    VerifyRankedRuntime {
        #[arg(long)]
        certificate: PathBuf,
        #[arg(long)]
        seal: PathBuf,
        #[arg(long)]
        seal_public_key_file: PathBuf,
        #[arg(long)]
        expectations: PathBuf,
        #[arg(long)]
        baseline_driver_sha256: String,
        #[arg(long)]
        baseline_source_manifest_sha256: String,
        #[arg(long)]
        candidate_executable: PathBuf,
        #[arg(long)]
        transport: String,
    },
    /// Verify both the seal and its run admission using independently supplied pins.
    VerifyRun {
        #[arg(long)]
        admission: PathBuf,
        #[arg(long)]
        seal: PathBuf,
        #[arg(long)]
        seal_public_key_file: PathBuf,
        #[arg(long)]
        run_public_key_file: PathBuf,
        #[arg(long)]
        expectations: PathBuf,
        #[arg(long)]
        expected_run_fingerprint: String,
    },
}
/// Externally supplied pins for a seal built by `v6 seal build`.
#[derive(Debug, Args)]
pub struct PublicSealArgs {
    /// The published precommit record.
    #[arg(long, requires_all = ["precommit_sha256", "payload_sha256", "tier", "beacon_record", "coverage"])]
    precommit: Option<PathBuf>,
    /// Its SHA-256, read from the public ledger and not from the seal.
    #[arg(long, requires = "precommit")]
    precommit_sha256: Option<String>,
    /// The seal payload digest published with the release.
    #[arg(long, requires = "precommit")]
    payload_sha256: Option<String>,
    #[arg(long, requires = "precommit", value_parser = ["v6_lite", "v6_deep"])]
    tier: Option<String>,
    /// The precommitted round as a drand relay serves it.
    #[arg(long, requires = "precommit")]
    beacon_record: Option<PathBuf>,
    /// The published aggregate seal coverage record.
    #[arg(long, requires = "precommit")]
    coverage: Option<PathBuf>,
    #[command(flatten)]
    publication: seal::PublicationArgs,
}
const MAX_JSON_BYTES: u64 = 1024 * 1024;
pub(super) fn bounded_read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|_| anyhow!("input file unavailable"))?;
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow!("input file unreadable"))?;
    ensure!(bytes.len() as u64 <= max, "input file exceeds size limit");
    Ok(bytes)
}
pub(super) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&bounded_read(path, MAX_JSON_BYTES)?)
        .map_err(|_| anyhow!("invalid input JSON"))
}
pub(super) fn read_public_pin(path: &Path) -> Result<[u8; 32]> {
    bounded_read(path, 32)?
        .try_into()
        .map_err(|_| anyhow!("public key pin must contain exactly 32 raw bytes"))
}
pub(super) fn safe_private_path(root: &Path, path: &Path) -> Result<()> {
    let root = root
        .canonicalize()
        .map_err(|_| anyhow!("repository root unavailable"))?;
    let key = path
        .canonicalize()
        .map_err(|_| anyhow!("operator key unavailable"))?;
    ensure!(
        !key.starts_with(root),
        "operator key must be outside the repository"
    );
    Ok(())
}

fn verify_runtime_source(
    root: &Path,
    manifest: &attestation::ranked_runtime::SourceManifest,
) -> Result<()> {
    manifest.validate().map_err(|e| anyhow!(e))?;
    let root = root
        .canonicalize()
        .context("candidate source root unavailable")?;
    for file in &manifest.files {
        let path = root.join(&file.path);
        ensure!(
            path.symlink_metadata()?.is_file() && path.canonicalize()? == path,
            "candidate source manifest must name regular source files"
        );
        let bytes = bounded_read(&path, 16 * 1024 * 1024)?;
        ensure!(
            ib_v6::protocol::digest(&bytes) == file.sha256,
            "candidate source bytes differ from the reviewed manifest"
        );
    }
    Ok(())
}
fn write_new(path: &Path, value: &impl Serialize) -> Result<()> {
    let data =
        serde_json::to_vec_pretty(value).map_err(|_| anyhow!("cannot encode signed artifact"))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| anyhow!("cannot create new signed artifact"))?;
    file.write_all(&data)
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.sync_all())
        .map_err(|_| anyhow!("cannot write signed artifact"))?;
    Ok(())
}
/// The verified outputs authenticate signatures only; they never authorize publication.
pub fn execute(root: &Path, args: AttestArgs) -> Result<(Value, u8)> {
    match args.command {
        AttestCommand::SignRankedRuntime {
            payload,
            candidate_source_manifest,
            candidate_source_root,
            review,
            source_review_evidence,
            build_review_evidence,
            behavior_review_evidence,
            candidate_executable,
            private_key_file,
            out,
        } => {
            let payload = read_json(&resolve(root, &payload))?;
            let manifest = read_json(&resolve(root, &candidate_source_manifest))?;
            let review: attestation::ranked_runtime::RuntimeReview =
                read_json(&resolve(root, &review))?;
            verify_runtime_source(&resolve(root, &candidate_source_root), &manifest)?;
            for (path, expected) in [
                (source_review_evidence, &review.source_review_sha256),
                (build_review_evidence, &review.build_review_sha256),
                (behavior_review_evidence, &review.behavior_review_sha256),
            ] {
                let bytes = bounded_read(&resolve(root, &path), 16 * 1024 * 1024)?;
                ensure!(
                    !bytes.is_empty() && ib_v6::protocol::digest(&bytes) == *expected,
                    "runtime review evidence differs from its recorded digest"
                );
            }
            let executable_sha256 = ib_v6::protocol::digest(&bounded_read(
                &resolve(root, &candidate_executable),
                256 * 1024 * 1024,
            )?);
            let key = resolve(root, &private_key_file);
            safe_private_path(root, &key)?;
            let signed = attestation::ranked_runtime::sign_ranked_runtime(
                payload,
                manifest,
                review,
                &executable_sha256,
                &key,
            )
            .map_err(|e| anyhow!("{e}"))?;
            write_new(&resolve(root, &out), &signed)?;
            Ok((
                json!({"artifact":"signed_ranked_runtime", "saved":true, "publication_eligible":false}),
                0,
            ))
        }
        AttestCommand::VerifyRankedRuntime {
            certificate,
            seal,
            seal_public_key_file,
            expectations,
            baseline_driver_sha256,
            baseline_source_manifest_sha256,
            candidate_executable,
            transport,
        } => {
            let seal = read_json(&resolve(root, &seal))?;
            let key = read_public_pin(&resolve(root, &seal_public_key_file))?;
            let expected = read_json(&resolve(root, &expectations))?;
            let verified =
                attestation::verify_seal(&seal, &key, &expected).map_err(|e| anyhow!("{e}"))?;
            let certificate = read_json(&resolve(root, &certificate))?;
            let executable_sha256 = ib_v6::protocol::digest(&bounded_read(
                &resolve(root, &candidate_executable),
                256 * 1024 * 1024,
            )?);
            let report = attestation::ranked_runtime::verify_ranked_runtime(
                &certificate,
                &verified,
                &baseline_driver_sha256,
                &baseline_source_manifest_sha256,
                &executable_sha256,
                &transport,
            )
            .map_err(|e| anyhow!("{e}"))?;
            Ok((serde_json::to_value(report)?, 0))
        }
        AttestCommand::SignRun {
            payload,
            private_key_file,
            out,
        } => {
            let payload: RunAdmissionPayload = read_json(&resolve(root, &payload))?;
            let key = resolve(root, &private_key_file);
            safe_private_path(root, &key)?;
            let signed =
                attestation::sign_run_admission(payload, &key).map_err(|e| anyhow!("{e}"))?;
            write_new(&resolve(root, &out), &signed)?;
            Ok((
                json!({"artifact":"signed_run_admission","saved":true,"publication_eligible":false}),
                0,
            ))
        }
        AttestCommand::SignEntry {
            payload,
            private_key_file,
            out,
        } => {
            let payload: attestation::EntryCommitmentPayload = read_json(&resolve(root, &payload))?;
            let key = resolve(root, &private_key_file);
            safe_private_path(root, &key)?;
            let signed = attestation::sign_entry(payload, &key).map_err(|e| anyhow!("{e}"))?;
            write_new(&resolve(root, &out), &signed)?;
            Ok((
                json!({"artifact":"signed_ranked_entry","saved":true,"publication_eligible":false}),
                0,
            ))
        }
        AttestCommand::VerifySeal {
            seal,
            public_key_file,
            expectations: Some(expectations),
            ..
        } => {
            let seal: SignedSeal = read_json(&resolve(root, &seal))?;
            let key = read_public_pin(&resolve(root, &public_key_file))?;
            let expected: SealExpectations = read_json(&resolve(root, &expectations))?;
            let result =
                attestation::verify_seal(&seal, &key, &expected).map_err(|e| anyhow!("{e}"))?;
            let mut report = serde_json::to_value(result)?;
            report["pin_source"] = json!("caller_supplied");
            Ok((report, 0))
        }
        AttestCommand::VerifySeal {
            seal,
            public_key_file,
            expectations: None,
            public,
        } => {
            let key = read_public_pin(&resolve(root, &public_key_file))?;
            let required = |path: &Option<PathBuf>| {
                path.as_ref()
                    .map(|path| resolve(root, path))
                    .ok_or_else(|| anyhow!("published seal inputs are incomplete"))
            };
            let pinned = |value: &Option<String>| {
                value
                    .clone()
                    .ok_or_else(|| anyhow!("published seal pins are incomplete"))
            };
            let witness = public.publication.witness(root);
            let report = seal::verify_public(
                root,
                &seal::PublicSeal {
                    seal: &resolve(root, &seal),
                    public_key: &key,
                    tier: &pinned(&public.tier)?,
                    payload_sha256: &pinned(&public.payload_sha256)?,
                    precommit: &required(&public.precommit)?,
                    precommit_sha256: &pinned(&public.precommit_sha256)?,
                    beacon_record: &required(&public.beacon_record)?,
                    coverage: &required(&public.coverage)?,
                    publication: &public.publication,
                },
                witness
                    .as_ref()
                    .map(|witness| witness as &dyn seal::TimeWitness),
            )?;
            Ok((report, 0))
        }
        AttestCommand::VerifyRun {
            admission,
            seal,
            seal_public_key_file,
            run_public_key_file,
            expectations,
            expected_run_fingerprint,
        } => {
            let seal: SignedSeal = read_json(&resolve(root, &seal))?;
            let seal_key = read_public_pin(&resolve(root, &seal_public_key_file))?;
            let expected: SealExpectations = read_json(&resolve(root, &expectations))?;
            let verified = attestation::verify_seal(&seal, &seal_key, &expected)
                .map_err(|e| anyhow!("{e}"))?;
            let admission: SignedRunAdmission = read_json(&resolve(root, &admission))?;
            let run_key = read_public_pin(&resolve(root, &run_public_key_file))?;
            let result = attestation::verify_run_admission(
                &admission,
                &run_key,
                &verified,
                &expected_run_fingerprint,
            )
            .map_err(|e| anyhow!("{e}"))?;
            Ok((serde_json::to_value(result)?, 0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use ib_v6::attestation::{CoverageCounts, SealPayload, canonical_seal, payload_sha256};
    use std::fs;
    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        args: AttestArgs,
    }
    fn digest(v: u8) -> String {
        format!("{v:02x}").repeat(32)
    }
    fn payload() -> SealPayload {
        SealPayload {
            tier: "v6_lite".into(),
            scoring_revision: "fixture-v1".into(),
            beacon_id: "fixture-round".into(),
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
            public_kernel_revision: "kernel".into(),
            generator_revision: "generator".into(),
            replay_revision: "replay".into(),
            reference_tool_revision: "reference".into(),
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
    fn run_payload(seal_hash: String) -> RunAdmissionPayload {
        RunAdmissionPayload {
            tier: "v6_lite".into(),
            scoring_revision: "fixture-v1".into(),
            seal_payload_sha256: seal_hash,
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
    fn put(path: &Path, value: &impl Serialize) {
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }
    #[test]
    fn published_seal_verification_needs_every_public_pin() {
        let base = [
            "test",
            "verify-seal",
            "--seal",
            "s",
            "--public-key-file",
            "p",
        ];
        let public = [
            ("--precommit", "r"),
            ("--precommit-sha256", "h"),
            ("--payload-sha256", "h"),
            ("--tier", "v6_lite"),
            ("--beacon-record", "b"),
            ("--coverage", "c"),
        ];
        let with = |skip: Option<&str>, extra: &[&str]| {
            let mut args = base.to_vec();
            for (flag, value) in public {
                if Some(flag) != skip {
                    args.extend([flag, value]);
                }
            }
            args.extend(extra);
            TestCli::try_parse_from(args)
        };
        assert!(with(None, &[]).is_ok());
        for (flag, _) in public {
            assert!(with(Some(flag), &[]).is_err(), "{flag}");
        }
        // The two pin sources cannot be mixed, and a tier outside the ranked pair is refused.
        assert!(with(None, &["--expectations", "e"]).is_err());
        assert!(with(Some("--tier"), &["--tier", "v6_dev"]).is_err());
    }
    #[test]
    fn cli_requires_independent_verification_pins() {
        assert!(
            TestCli::try_parse_from([
                "test",
                "verify-seal",
                "--seal",
                "s",
                "--public-key-file",
                "p"
            ])
            .is_err()
        );
        assert!(
            TestCli::try_parse_from([
                "test",
                "verify-run",
                "--admission",
                "a",
                "--seal",
                "s",
                "--seal-public-key-file",
                "p",
                "--run-public-key-file",
                "q",
                "--expectations",
                "e"
            ])
            .is_err()
        );
    }
    #[cfg(unix)]
    #[test]
    fn signed_seal_and_run_require_pins_and_external_private_key() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repository");
        fs::create_dir(&root).unwrap();
        let key = dir.path().join("synthetic-key");
        fs::write(&key, [42u8; 32]).unwrap();
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
        let public = attestation::operator_public_key(&key).unwrap();
        fs::write(root.join("public-key"), public).unwrap();
        let p = payload();
        let hash = payload_sha256(&canonical_seal(&p).unwrap());
        let expect = SealExpectations {
            tier: p.tier.clone(),
            scoring_revision: p.scoring_revision.clone(),
            payload_sha256: hash.clone(),
            precommit_sha256: p.precommit_sha256.clone(),
            beacon_sha256: p.beacon_sha256.clone(),
        };
        put(&root.join("expectations"), &expect);
        // The CLI no longer signs a hand-written seal payload; `v6 seal build` does.
        assert!(TestCli::try_parse_from(["test", "sign-seal", "--help"]).is_err());
        put(
            &root.join("signed-seal"),
            &attestation::sign_seal(p, &key).unwrap(),
        );
        let verify = || {
            TestCli::try_parse_from([
                "test",
                "verify-seal",
                "--seal",
                "signed-seal",
                "--public-key-file",
                "public-key",
                "--expectations",
                "expectations",
            ])
            .unwrap()
            .args
        };
        let verified = execute(&root, verify()).unwrap().0;
        assert_eq!(verified["signature_valid"], true);
        assert_eq!(verified["pin_source"], "caller_supplied");
        assert_eq!(verified["publication_eligible"], false);
        put(&root.join("run-payload"), &run_payload(hash));
        execute(
            &root,
            AttestArgs {
                command: AttestCommand::SignRun {
                    payload: "run-payload".into(),
                    private_key_file: key.clone(),
                    out: "signed-run".into(),
                },
            },
        )
        .unwrap();
        let verify_run = |fingerprint: String| AttestArgs {
            command: AttestCommand::VerifyRun {
                admission: "signed-run".into(),
                seal: "signed-seal".into(),
                seal_public_key_file: "public-key".into(),
                run_public_key_file: "public-key".into(),
                expectations: "expectations".into(),
                expected_run_fingerprint: fingerprint,
            },
        };
        assert_eq!(
            execute(&root, verify_run(digest(12))).unwrap().0["signature_valid"],
            true
        );
        assert!(execute(&root, verify_run(digest(23))).is_err());
        let inside = root.join("forbidden-key");
        fs::copy(&key, &inside).unwrap();
        fs::set_permissions(&inside, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(safe_private_path(&root, &inside).is_err());
        fs::write(root.join("public-key"), [0u8; 32]).unwrap();
        assert!(execute(&root, verify()).is_err());
    }
}
