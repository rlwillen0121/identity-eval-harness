//! The scripted ranked dry run over a synthetic Lite tier: admitted as `scripted_dry_run`,
//! anchored, run with bounded jobs, paused by an injected pre-inference rejection and resumed,
//! bundled, signed and verified by standings, which refuses it an official rank because its
//! synthetic seal has no publication evidence; its scripted class is also ineligible. A
//! second registration is voided by an injected timeout. No model, no vendor CLI and
//! no network: every response is the company's public reference script.
use ib_v6::attestation::{
    CoverageCounts, SealExpectations, SealPayload, canonical_seal, operator_public_key,
    payload_sha256, sealed_pack_digest, sign_seal,
};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Bench {
    _base: tempfile::TempDir,
    base: PathBuf,
    checkout: PathBuf,
    transcript: std::cell::RefCell<String>,
}

impl Bench {
    fn at(&self, name: &str) -> PathBuf {
        self.base.join(name)
    }
    fn text(&self, name: &str) -> String {
        self.at(name).to_str().unwrap().to_owned()
    }
    fn cli(&self, args: &[&str]) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_identitybench"))
            .arg("--root")
            .arg(&self.checkout)
            .arg("v6")
            .args(args)
            .env("IDENTITYBENCH_H2_JAR", h2_jar())
            .output()
            .unwrap();
        let mut transcript = self.transcript.borrow_mut();
        transcript.push_str(&String::from_utf8_lossy(&output.stdout));
        transcript.push_str(&String::from_utf8_lossy(&output.stderr));
        output
    }
    fn ok(&self, args: &[&str]) -> Value {
        let output = self.cli(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
    fn pins(&self) -> Vec<String> {
        [
            ("--seal", "operator/seal.json"),
            ("--seal-coverage", "operator/coverage.json"),
            ("--seal-public-key-file", "operator/public-key"),
            ("--expectations", "operator/expectations.json"),
            ("--operator-pack", "operator/pack.json"),
        ]
        .iter()
        .flat_map(|(flag, path)| [flag.to_string(), self.text(path)])
        .collect()
    }
    fn admit(&self, run: &str, model: &str, faults: &[&str]) -> Output {
        let mut args: Vec<String> = ["ranked", "admit", "--model", model, "--effort", "high"]
            .map(String::from)
            .to_vec();
        args.extend(self.pins());
        args.extend([
            "--registry".into(),
            self.text("registry"),
            "--out".into(),
            self.text(run),
            "--scripted-dry-run".into(),
        ]);
        for fault in faults {
            args.extend(["--script-fault".into(), fault.to_string()]);
        }
        self.cli(&args.iter().map(String::as_str).collect::<Vec<_>>())
    }
    fn sign_run(&self, run: &str) {
        self.ok(&[
            "attest",
            "sign-run",
            "--payload",
            &self.text(&format!("{run}/registration/admission-payload.json")),
            "--private-key-file",
            &self.text("operator/seed"),
            "--out",
            &self.text(&format!("{run}/registration/admission.json")),
        ]);
    }
    fn run(&self, run: &str, jobs: &str, resume: bool) -> Output {
        self.run_with_limit(run, jobs, resume, None)
    }
    fn run_with_limit(
        &self,
        run: &str,
        jobs: &str,
        resume: bool,
        max_companies: Option<usize>,
    ) -> Output {
        let mut args: Vec<String> = ["ranked", "run", "--run"].map(String::from).to_vec();
        args.push(self.text(run));
        args.extend(self.pins());
        args.extend([
            "--run-public-key-file".into(),
            self.text("operator/public-key"),
            "--jobs".into(),
            jobs.into(),
        ]);
        if let Some(max_companies) = max_companies {
            args.extend(["--max-companies".into(), max_companies.to_string()]);
        }
        if resume {
            args.push("--resume".into());
        }
        self.cli(&args.iter().map(String::as_str).collect::<Vec<_>>())
    }
    fn standings(&self, runs: &[&str], key: &str) -> Value {
        let mut args: Vec<String> = ["standings", "--entries"].map(String::from).to_vec();
        args.extend(runs.iter().map(|run| self.text(run)));
        args.extend(self.pins());
        args.extend(["--run-public-key-file".into(), self.text(key)]);
        self.ok(&args.iter().map(String::as_str).collect::<Vec<_>>())
    }
}

fn h2_jar() -> PathBuf {
    std::env::var_os("IDENTITYBENCH_H2_JAR").map_or_else(
        || {
            PathBuf::from(std::env::var("HOME").unwrap())
                .join(".cache/identitybench/v6/h2-2.3.232.jar")
        },
        PathBuf::from,
    )
}

fn digest(i: u8) -> String {
    format!("{i:02x}").repeat(32)
}

fn rows(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn sha256(bytes: &[u8]) -> String {
    ib_v6::protocol::digest(bytes)
}

/// A synthetic Lite tier sealed with a synthetic operator key.
fn bench() -> Bench {
    let dir = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(dir.path()).unwrap();
    let bench = Bench {
        _base: dir,
        base,
        checkout: fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap(),
        transcript: Default::default(),
    };
    for directory in ["operator", "registry"] {
        fs::create_dir(bench.at(directory)).unwrap();
    }
    let fixture = bench.ok(&[
        "ranked",
        "fixture",
        "--tier",
        "v6_lite",
        "--out",
        &bench.text("operator/pack.json"),
    ]);
    assert_eq!(fixture["companies"], 24);
    let pack = fs::read(bench.at("operator/pack.json")).unwrap();
    let seed = bench.at("operator/seed");
    fs::write(&seed, [42u8; 32]).unwrap();
    fs::set_permissions(&seed, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(
        bench.at("operator/public-key"),
        operator_public_key(&seed).unwrap(),
    )
    .unwrap();
    let other = bench.at("operator/other-seed");
    fs::write(&other, [43u8; 32]).unwrap();
    fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(
        bench.at("operator/other-public-key"),
        operator_public_key(&other).unwrap(),
    )
    .unwrap();
    // Synthetic signed projection for admission mechanics, never benchmark proof.
    let contract = ib_v6::coverage::mutants::targeting::contract_sha256();
    let coverage = serde_json::to_vec(&serde_json::json!({
        "schema":"identitybench.v6.seal-coverage.v2","precommit_schema":"identitybench.v6.precommit.v5",
        "precommit_sha256":digest(2),"pack_sha256":sealed_pack_digest(&pack),"tier":"v6_lite","sealing":true,"unmet":[],
        "driver_sha256":sha256(&fs::read(env!("CARGO_BIN_EXE_identitybench")).unwrap()),"source_manifest_sha256":digest(50),
        "direct_obligations":{"scope":"disclosure","expected":1,"covered":1,"missing":0,
            "dev":{"scope":"hard_gate","status":"passed","target_contract_sha256":contract},
            "precommit":{"dev":{"target_contract_sha256":contract},"v6_lite":{"target_contract_sha256":contract},"v6_deep":{"target_contract_sha256":contract}}},
        "obligation_panel":{"expected":1,"covered":1,"missing":0,"broad_operator":0,"complete":true},
        "independent_targeting":{"schema":"identitybench.v6.independent-targeting.v2","scope":"disclosure",
            "target_contract_sha256":contract,"operator_table_sha256":ib_v6::coverage::mutants::table_sha256(),
            "evidence_current":true,"complete":true,"expected":1,"covered":1,"missing":[],"missing_count":0}})).unwrap();
    fs::write(bench.at("operator/coverage.json"), &coverage).unwrap();
    let payload = SealPayload {
        tier: "v6_lite".into(),
        scoring_revision: "v6-dry-run".into(),
        beacon_id: "synthetic-round".into(),
        beacon_sha256: digest(1),
        precommit_sha256: digest(2),
        precommit_receipt_sha256: digest(3),
        plan_sha256: digest(4),
        pack_commitment_sha256: digest(5),
        materialization_sha256: sealed_pack_digest(&pack),
        episode_sha256: digest(7),
        oracle_sha256: digest(8),
        spec_sha256: sha256(&fs::read(bench.checkout.join("SPEC-v6.md")).unwrap()),
        schema_sha256: digest(10),
        public_kernel_revision: "synthetic-kernel".into(),
        generator_revision: "synthetic-generator".into(),
        replay_revision: "synthetic-replay".into(),
        reference_tool_revision: "synthetic-reference".into(),
        coverage_sha256: sha256(&coverage),
        counts: CoverageCounts {
            companies: 24,
            posture_counts: [8; 3],
            active_domain_counts: [9; 8],
            active_domain_cardinality_counts: [0, 0, 0, 24, 0, 0, 0, 0, 0],
            industry_pattern_cells: 24,
        },
    };
    let expectations = SealExpectations {
        tier: "v6_lite".into(),
        scoring_revision: "v6-dry-run".into(),
        payload_sha256: payload_sha256(&canonical_seal(&payload).unwrap()),
        precommit_sha256: digest(2),
        beacon_sha256: digest(1),
    };
    fs::write(
        bench.at("operator/expectations.json"),
        serde_json::to_vec(&expectations).unwrap(),
    )
    .unwrap();
    fs::write(
        bench.at("operator/seal.json"),
        serde_json::to_vec(&sign_seal(payload, &seed).unwrap()).unwrap(),
    )
    .unwrap();
    bench
}

#[test]
fn ranked_cli_requires_a_certificate_for_an_alternate_runtime() {
    let bench = bench();
    assert!(
        bench
            .admit("original-driver", "synthetic-original-driver", &[])
            .status
            .success()
    );
    let mut coverage: Value =
        serde_json::from_slice(&fs::read(bench.at("operator/coverage.json")).unwrap()).unwrap();
    coverage["driver_sha256"] = serde_json::json!("0".repeat(64));
    coverage["source_manifest_sha256"] = serde_json::json!("1".repeat(64));
    let bytes = serde_json::to_vec(&coverage).unwrap();
    fs::write(bench.at("operator/coverage.json"), &bytes).unwrap();
    let signed: ib_v6::attestation::SignedSeal =
        serde_json::from_slice(&fs::read(bench.at("operator/seal.json")).unwrap()).unwrap();
    let mut payload = signed.payload;
    payload.coverage_sha256 = sha256(&bytes);
    let mut expected: SealExpectations =
        serde_json::from_slice(&fs::read(bench.at("operator/expectations.json")).unwrap()).unwrap();
    expected.payload_sha256 = payload_sha256(&canonical_seal(&payload).unwrap());
    fs::write(
        bench.at("operator/expectations.json"),
        serde_json::to_vec(&expected).unwrap(),
    )
    .unwrap();
    fs::write(
        bench.at("operator/seal.json"),
        serde_json::to_vec(&sign_seal(payload, &bench.at("operator/seed")).unwrap()).unwrap(),
    )
    .unwrap();
    // Admission checks the alternate runtime before creating a run admission. The original
    // registration is unsigned and unanchored, so running it would not reach this check.
    let refused = exited(
        bench.admit("different-driver", "synthetic-driver-mismatch", &[]),
        3,
    );
    assert_eq!(refused["state"], "refused");
    assert!(
        refused["conditions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|condition| {
                condition["id"] == "seal_verified" && condition["status"] == "failed"
            })
    );
    let diagnostics = rows(&bench.at("different-driver/operator-log.jsonl"));
    assert!(diagnostics.iter().any(|row| {
        row["stage"] == "seal_verified"
            && row["detail"] == "alternate ranked runtime requires a seal-authority certificate"
    }));
    assert!(
        !bench
            .at("different-driver/registration/admission-payload.json")
            .exists()
    );
}

#[test]
fn ranked_cli_requires_current_signed_strict_coverage() {
    let bench = bench();
    assert!(
        bench
            .admit("valid-run", "synthetic-valid", &[])
            .status
            .success()
    );
    let mut coverage: Value =
        serde_json::from_slice(&fs::read(bench.at("operator/coverage.json")).unwrap()).unwrap();
    coverage
        .as_object_mut()
        .unwrap()
        .remove("independent_targeting");
    let bytes = serde_json::to_vec(&coverage).unwrap();
    fs::write(bench.at("operator/coverage.json"), &bytes).unwrap();
    let mut signed: ib_v6::attestation::SignedSeal =
        serde_json::from_slice(&fs::read(bench.at("operator/seal.json")).unwrap()).unwrap();
    signed.payload.coverage_sha256 = sha256(&bytes);
    let mut expectations: SealExpectations =
        serde_json::from_slice(&fs::read(bench.at("operator/expectations.json")).unwrap()).unwrap();
    expectations.payload_sha256 = payload_sha256(&canonical_seal(&signed.payload).unwrap());
    fs::write(
        bench.at("operator/expectations.json"),
        serde_json::to_vec(&expectations).unwrap(),
    )
    .unwrap();
    fs::write(
        bench.at("operator/seal.json"),
        serde_json::to_vec(&sign_seal(signed.payload, &bench.at("operator/seed")).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert!(
        !bench
            .admit("broad-run", "synthetic-broad", &[])
            .status
            .success()
    );
}

#[test]
fn scripted_ranked_dry_run_pauses_resumes_voids_and_is_never_ranked() {
    let bench = bench();
    // The bare ranked host preflight still refuses.
    assert!(!bench.cli(&["preflight", "--ranked"]).status.success());

    // Admission: every condition passes or, for the vendor process, is not applicable.
    let admitted = bench.admit("run-a", "dry-a", &["3=rejection"]);
    assert!(
        admitted.status.success(),
        "{}",
        String::from_utf8_lossy(&admitted.stderr)
    );
    let admitted: Value = serde_json::from_slice(&admitted.stdout).unwrap();
    assert_eq!(admitted["state"], "admitted");
    assert_eq!(admitted["class"], "scripted_dry_run");
    let statuses: Vec<&str> = admitted["conditions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses.iter().filter(|s| **s == "passed").count(), 9);
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == "not_applicable_dry_run")
            .count(),
        5
    );
    assert!(
        admitted["registry_scope"]
            .as_str()
            .unwrap()
            .starts_with("operator-local")
    );
    // One registration per seal, model, effort and transport.
    let again = bench.admit("run-dup", "dry-a", &[]);
    assert_eq!(again.status.code(), Some(3));
    let again: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(again["state"], "refused");
    assert!(
        again["conditions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "single_registration" && c["status"] == "failed")
    );

    // No slot runs before the signed admission is anchored.
    bench.sign_run("run-a");
    let unanchored = bench.run("run-a", "4", false);
    assert!(!unanchored.status.success());
    assert!(String::from_utf8_lossy(&unanchored.stderr).contains("not anchored"));
    assert!(!bench.at("run-a/tier-ledger.jsonl").exists());
    let admission_digest = admitted["admission_payload_sha256"].as_str().unwrap();
    fs::write(
        bench.at("operator/anchor-receipt.txt"),
        format!("published registration {admission_digest}\n"),
    )
    .unwrap();
    bench.ok(&[
        "ranked",
        "anchor",
        "--run",
        &bench.text("run-a"),
        "--external-receipt",
        &bench.text("operator/anchor-receipt.txt"),
    ]);

    // The injected rejection on slot 3 pauses the tier: nothing further is dispatched, and
    // the slots already in flight under four jobs finish.
    let paused = exited(bench.run("run-a", "4", false), 4);
    assert_eq!(paused["state"], "paused");
    assert_eq!(paused["counts"]["paused"], 1);
    assert_eq!(paused["counts"]["scored"], 3);
    assert_eq!(paused["counts"]["not_dispatched"], 20);
    let ledger = rows(&bench.at("run-a/tier-ledger.jsonl"));
    let anchor_sha256 = sha256(&fs::read(bench.at("run-a/registration/anchor.json")).unwrap());
    assert_eq!(ledger[0]["event"], "run_started");
    assert_eq!(ledger[0]["anchor_sha256"], anchor_sha256);
    let started = |rows: &[Value]| -> Vec<u64> {
        rows.iter()
            .filter(|row| row["event"] == "slot_started")
            .map(|row| row["ordinal"].as_u64().unwrap())
            .collect()
    };
    assert_eq!(started(&ledger), [1, 2, 3, 4]);
    assert!(
        ledger
            .iter()
            .any(|row| row["event"] == "slot_paused" && row["ordinal"] == 3)
    );
    // Rerunning a started tier without --resume is refused.
    assert!(!bench.run("run-a", "4", false).status.success());
    let status = bench.ok(&["ranked", "status", "--run", &bench.text("run-a")]);
    assert_eq!(status["state"], "paused");
    assert_eq!(status["counts"]["paused"], 1);

    // While another command holds the run directory, a second `ranked run` is refused and
    // writes nothing to the tier ledger.
    let ledger_before = fs::read(bench.at("run-a/tier-ledger.jsonl")).unwrap();
    let held = fs::File::open(bench.at("run-a/.run.lock")).unwrap();
    held.try_lock().unwrap();
    let contended = bench.run("run-a", "4", true);
    assert!(!contended.status.success());
    assert!(String::from_utf8_lossy(&contended.stderr).contains("holds this run directory"));
    assert_eq!(
        fs::read(bench.at("run-a/tier-ledger.jsonl")).unwrap(),
        ledger_before
    );
    drop(held);

    // Slot directories left by an interruption before their first reservation (only a lock;
    // a run record and an empty ledger) dispatched nothing: they restart, never void the run.
    fs::create_dir(bench.at("run-a/slots/005")).unwrap();
    fs::write(bench.at("run-a/slots/005/.slot.lock"), b"").unwrap();
    fs::create_dir(bench.at("run-a/slots/006")).unwrap();
    fs::write(bench.at("run-a/slots/006/.slot.lock"), b"").unwrap();
    fs::write(bench.at("run-a/slots/006/run.json"), b"{}\n").unwrap();
    fs::write(bench.at("run-a/slots/006/ledger.jsonl"), b"").unwrap();

    // Resume: the parked request is redispatched with identical bytes, the scored slots are
    // kept, and the remaining slots run once each, in registered order.
    let complete = exited(bench.run("run-a", "4", true), 0);
    let resets: Vec<u64> = rows(&bench.at("run-a/tier-ledger.jsonl"))
        .iter()
        .filter(|row| row["event"] == "slot_reset")
        .map(|row| row["ordinal"].as_u64().unwrap())
        .collect();
    assert_eq!(resets, [5, 6]);
    assert_eq!(complete["state"], "complete");
    assert_eq!(complete["counts"]["scored"], 24);
    let ledger = rows(&bench.at("run-a/tier-ledger.jsonl"));
    let resumed_at = ledger
        .iter()
        .rposition(|row| row["event"] == "run_started")
        .unwrap();
    assert_eq!(started(&ledger[resumed_at..]), (1..=24).collect::<Vec<_>>());
    assert!(
        ledger[resumed_at..]
            .iter()
            .any(|row| row["event"] == "slot_started"
                && row["ordinal"] == 3
                && row["action"] == "resume_pre_inference")
    );
    let slot3 = rows(&bench.at("run-a/slots/003/ledger.jsonl"));
    let first = slot3
        .iter()
        .find(|row| row["event"] == "reservation")
        .unwrap();
    let retry = slot3
        .iter()
        .find(|row| row["event"] == "retry_reservation")
        .unwrap();
    assert_eq!(
        retry["reservation"]["request_sha256"],
        first["reservation"]["request_sha256"]
    );
    for ordinal in 1..=24 {
        let slot = bench.at(&format!("run-a/slots/{ordinal:03}"));
        let run: Value = serde_json::from_slice(&fs::read(slot.join("run.json")).unwrap()).unwrap();
        assert_eq!(run["ranked"], true);
        assert_eq!(run["suite"], "v6_lite");
        assert_eq!(run["base_adapter"]["transport_class"], "scripted_dry_run");
        assert!(slot.join("summary.json").is_file());
    }

    // The entry bundle and its signature.
    let bundled = bench.ok(&["ranked", "bundle", "--run", &bench.text("run-a")]);
    bench.ok(&[
        "attest",
        "sign-entry",
        "--payload",
        &bench.text("run-a/entry-payload.json"),
        "--private-key-file",
        &bench.text("operator/seed"),
        "--out",
        &bench.text("run-a/entry.json"),
    ]);
    let entry: Value =
        serde_json::from_slice(&fs::read(bench.at("run-a/entry.json")).unwrap()).unwrap();
    assert_eq!(
        entry["payload"]["entry_bundle_sha256"],
        bundled["entry_bundle_sha256"]
    );
    assert_eq!(entry["payload"]["transport_class"], "scripted_dry_run");

    // A second registration is voided by a timeout on its second slot, and stays void.
    exited(bench.admit("run-b", "dry-b", &["2=timeout"]), 0);
    bench.sign_run("run-b");
    bench.ok(&[
        "ranked",
        "anchor",
        "--run",
        &bench.text("run-b"),
        "--local-only",
    ]);
    let void = exited(bench.run("run-b", "1", false), 3);
    assert_eq!(void["state"], "void");
    assert_eq!(void["counts"]["scored"], 1);
    assert_eq!(void["counts"]["incomplete"], 1);
    assert!(bench.at("run-b/slots/002/incomplete.json").is_file());
    assert!(!bench.at("run-b/slots/003").exists());
    assert_eq!(exited(bench.run("run-b", "1", true), 3)["state"], "void");
    assert!(
        !bench
            .cli(&["ranked", "bundle", "--run", &bench.text("run-b")])
            .status
            .success()
    );

    // Standings verify the signatures, admission, anchor and every replay. The unpublished
    // synthetic seal blocks official rank before the scripted class's separate exclusion.
    let standings = bench.standings(&["run-a", "run-b"], "operator/public-key");
    assert_eq!(standings["status"], "verified_entry_standings");
    assert_eq!(standings["publication_eligible"], false);
    assert_eq!(standings["planned_companies"], 24);
    let a = &standings["entries"][0];
    assert_eq!(a["run_admission_verified"], true);
    assert_eq!(a["entry_signature_verified"], true);
    assert_eq!(a["outcomes_independently_verified"], true);
    assert_eq!(a["diagnostic_position"], 1);
    assert!(a["official_rank"].is_null());
    assert_eq!(a["unranked_reason"], "seal_publication_unverified");
    assert_eq!(a["transport_class"], "scripted_dry_run");
    assert_eq!(a["anchor"], "external");
    let b = &standings["entries"][1];
    assert_eq!(b["unranked_reason"], "run_void");
    assert!(b["official_rank"].is_null());
    assert_eq!(b["anchor"], "local_only");
    assert!(
        standings["registration_scope"]
            .as_str()
            .unwrap()
            .starts_with("operator-local")
    );

    // No host path is in anything the entry bundle commits: the boundary's paths live in the
    // owner-only host launch record beside it, bound by digest.
    assert!(bench.at("run-a/host-launch.json").is_file());
    for name in fs::read_dir(bench.at("run-a/registration")).unwrap() {
        let bytes = fs::read(name.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(bench.base.to_str().unwrap()));
    }

    // A local-only anchor replaced after the tier started by an "external" one is not the
    // anchor the tier ran under: the registration no longer verifies.
    let b_digest = rows(&bench.at("run-b/tier-ledger.jsonl"))[0]["admission_payload_sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    let b_receipt = format!("published registration {b_digest}\n");
    let b_anchor: Value =
        serde_json::from_slice(&fs::read(bench.at("run-b/registration/anchor.json")).unwrap())
            .unwrap();
    fs::write(
        bench.at("run-b/registration/anchor-external-receipt"),
        &b_receipt,
    )
    .unwrap();
    fs::write(
        bench.at("run-b/registration/anchor.json"),
        serde_json::to_vec(&serde_json::json!({"schema":b_anchor["schema"],
            "admission_payload_sha256":b_digest,"run_nonce":b_anchor["run_nonce"],
            "anchored_unix_millis":b_anchor["anchored_unix_millis"],"mode":"external",
            "external_receipt_sha256":sha256(b_receipt.as_bytes()),
            "receipt_verification":"names_admission_digest_only: no timestamp or signature on the receipt is verified; its time and publication are operator-attested"}))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        bench.standings(&["run-b"], "operator/public-key")["entries"][0]["unranked_reason"],
        "admission_unverified"
    );

    // A file outside the bundle changes nothing; an unknown slot file, a flipped byte, a
    // missing anchor and another key each leave the entry unverified.
    fs::write(bench.at("run-a/pricing.json"), b"{}").unwrap();
    let reason =
        |key: &str| bench.standings(&["run-a"], key)["entries"][0]["unranked_reason"].clone();
    let stray = bench.at("run-a/slots/005/stray.json");
    fs::write(&stray, b"{}").unwrap();
    assert_eq!(reason("operator/public-key"), "entry_bundle_invalid");
    fs::remove_file(&stray).unwrap();
    let summary = bench.at("run-a/slots/007/summary.json");
    let original = fs::read(&summary).unwrap();
    let mut flipped = original.clone();
    let last = flipped.len() - 2;
    flipped[last] ^= 1;
    fs::write(&summary, &flipped).unwrap();
    assert_eq!(reason("operator/public-key"), "entry_unverified");
    fs::write(&summary, &original).unwrap();
    assert_eq!(reason("operator/other-public-key"), "admission_unverified");
    let anchor = bench.at("run-a/registration/anchor.json");
    fs::rename(&anchor, bench.at("anchor.moved")).unwrap();
    assert_eq!(reason("operator/public-key"), "anchor_missing");
    fs::rename(bench.at("anchor.moved"), &anchor).unwrap();

    // Nothing printed names a company or a host path, and the checkout gained nothing.
    let transcript = bench.transcript.borrow();
    assert!(
        !transcript.contains("synthetic-"),
        "a company id was printed"
    );
    assert!(
        !transcript.contains(bench.base.to_str().unwrap()),
        "a host path was printed"
    );
    let operator_log = bench.at("run-a/operator-log.jsonl");
    if operator_log.exists() {
        assert_eq!(
            fs::metadata(&operator_log).unwrap().permissions().mode() & 0o077,
            0
        );
    }
    assert_eq!(
        fs::metadata(bench.at("run-a"))
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
}

#[test]
fn scripted_ranked_company_limit_stops_at_boundaries_and_resumes_without_replaying() {
    let bench = bench();
    let admitted = exited(bench.admit("run-bounded", "dry-bounded", &[]), 0);
    bench.sign_run("run-bounded");
    fs::write(
        bench.at("operator/bounded-anchor-receipt.txt"),
        format!(
            "published registration {}\n",
            admitted["admission_payload_sha256"].as_str().unwrap()
        ),
    )
    .unwrap();
    bench.ok(&[
        "ranked",
        "anchor",
        "--run",
        &bench.text("run-bounded"),
        "--external-receipt",
        &bench.text("operator/bounded-anchor-receipt.txt"),
    ]);

    let first = exited(bench.run_with_limit("run-bounded", "4", false, Some(1)), 6);
    assert_eq!(first["state"], "in_progress");
    assert_eq!(first["stopped_at_company_boundary"], true);
    assert_eq!(first["remaining_companies"], 23);
    assert_eq!(first["counts"]["scored"], 1);
    assert_eq!(first["counts"]["not_dispatched"], 23);
    let first_commitment = fs::read(bench.at("run-bounded/slots/001/commitment.json")).unwrap();
    let first_summary = fs::read(bench.at("run-bounded/slots/001/summary.json")).unwrap();
    let ledger = rows(&bench.at("run-bounded/tier-ledger.jsonl"));
    assert_eq!(ledger.last().unwrap()["event"], "run_slice_stopped");
    assert_eq!(ledger.last().unwrap()["stopped_at_company_boundary"], true);
    assert_eq!(ledger.last().unwrap()["remaining_companies"], 23);
    assert_eq!(
        ledger
            .iter()
            .filter(|row| row["event"] == "slot_started")
            .map(|row| row["ordinal"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1]
    );
    let status = bench.ok(&["ranked", "status", "--run", &bench.text("run-bounded")]);
    assert_eq!(status["state"], "in_progress");
    assert_eq!(status["stopped_at_company_boundary"], true);
    assert_eq!(status["remaining_companies"], 23);

    let second = exited(bench.run_with_limit("run-bounded", "4", true, Some(1)), 6);
    assert_eq!(second["state"], "in_progress");
    assert_eq!(second["stopped_at_company_boundary"], true);
    assert_eq!(second["remaining_companies"], 22);
    let second_commitment = fs::read(bench.at("run-bounded/slots/002/commitment.json")).unwrap();
    let second_summary = fs::read(bench.at("run-bounded/slots/002/summary.json")).unwrap();
    assert_eq!(
        fs::read(bench.at("run-bounded/slots/001/commitment.json")).unwrap(),
        first_commitment
    );
    assert_eq!(
        fs::read(bench.at("run-bounded/slots/001/summary.json")).unwrap(),
        first_summary
    );
    let ledger = rows(&bench.at("run-bounded/tier-ledger.jsonl"));
    let resumed_at = ledger
        .iter()
        .rposition(|row| row["event"] == "run_started")
        .unwrap();
    let started = ledger[resumed_at..]
        .iter()
        .filter(|row| row["event"] == "slot_started")
        .map(|row| {
            (
                row["ordinal"].as_u64().unwrap(),
                row["action"].as_str().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(started, [(1, "kept"), (2, "start")]);
    assert!(
        !ledger[resumed_at..]
            .iter()
            .any(|row| row["event"] == "slot_started" && row["ordinal"] == 3)
    );

    // An unbounded explicit resume remains supported and finishes the tier with all prior
    // company commitments intact.
    let complete = exited(bench.run("run-bounded", "4", true), 0);
    assert_eq!(complete["state"], "complete");
    assert_eq!(complete["counts"]["scored"], 24);
    assert_eq!(
        fs::read(bench.at("run-bounded/slots/001/commitment.json")).unwrap(),
        first_commitment
    );
    assert_eq!(
        fs::read(bench.at("run-bounded/slots/002/commitment.json")).unwrap(),
        second_commitment
    );
    assert_eq!(
        fs::read(bench.at("run-bounded/slots/002/summary.json")).unwrap(),
        second_summary
    );

    // A provider pause in a one-company slice retains its established exit and state.
    let paused_admission = exited(
        bench.admit("run-bounded-pause", "dry-bounded-pause", &["1=rejection"]),
        0,
    );
    bench.sign_run("run-bounded-pause");
    fs::write(
        bench.at("operator/bounded-pause-anchor-receipt.txt"),
        format!(
            "published registration {}\n",
            paused_admission["admission_payload_sha256"]
                .as_str()
                .unwrap()
        ),
    )
    .unwrap();
    bench.ok(&[
        "ranked",
        "anchor",
        "--run",
        &bench.text("run-bounded-pause"),
        "--external-receipt",
        &bench.text("operator/bounded-pause-anchor-receipt.txt"),
    ]);
    let paused = exited(
        bench.run_with_limit("run-bounded-pause", "4", false, Some(1)),
        4,
    );
    assert_eq!(paused["state"], "paused");
    assert_eq!(paused["stopped_at_company_boundary"], false);
    assert_eq!(paused["completed_companies"], 0);
    assert_eq!(paused["remaining_companies"], 24);
    let paused_status = bench.ok(&[
        "ranked",
        "status",
        "--run",
        &bench.text("run-bounded-pause"),
    ]);
    assert_eq!(paused_status["state"], "paused");
    assert_eq!(paused_status["stopped_at_company_boundary"], false);
    assert_eq!(paused_status["remaining_companies"], 24);

    // An incomplete slot keeps void precedence over the company-boundary stop.
    let void_admission = exited(
        bench.admit("run-bounded-void", "dry-bounded-void", &["1=timeout"]),
        0,
    );
    bench.sign_run("run-bounded-void");
    fs::write(
        bench.at("operator/bounded-void-anchor-receipt.txt"),
        format!(
            "published registration {}\n",
            void_admission["admission_payload_sha256"].as_str().unwrap()
        ),
    )
    .unwrap();
    bench.ok(&[
        "ranked",
        "anchor",
        "--run",
        &bench.text("run-bounded-void"),
        "--external-receipt",
        &bench.text("operator/bounded-void-anchor-receipt.txt"),
    ]);
    let void = exited(
        bench.run_with_limit("run-bounded-void", "4", false, Some(1)),
        3,
    );
    assert_eq!(void["state"], "void");
    assert_eq!(void["stopped_at_company_boundary"], false);
    assert_eq!(void["completed_companies"], 0);
    assert_eq!(void["remaining_companies"], 24);
    assert_eq!(
        rows(&bench.at("run-bounded-void/tier-ledger.jsonl"))
            .last()
            .unwrap()["event"],
        "run_void"
    );
}

#[test]
fn ranked_company_limit_remaining_counts_completed_slots_after_a_gap() {
    let bench = bench();
    let admitted = exited(
        bench.admit("run-gap", "dry-gap", &["1=rejection", "2=rejection"]),
        0,
    );
    bench.sign_run("run-gap");
    fs::write(
        bench.at("operator/gap-anchor-receipt.txt"),
        format!(
            "published registration {}\n",
            admitted["admission_payload_sha256"].as_str().unwrap()
        ),
    )
    .unwrap();
    bench.ok(&[
        "ranked",
        "anchor",
        "--run",
        &bench.text("run-gap"),
        "--external-receipt",
        &bench.text("operator/gap-anchor-receipt.txt"),
    ]);

    // Two early pre-inference pauses stop new dispatch, while the other two already-started
    // company jobs finish and leave later immutable summaries beyond the gap.
    let paused = exited(bench.run("run-gap", "4", false), 4);
    assert_eq!(paused["state"], "paused");
    assert_eq!(paused["stopped_at_company_boundary"], false);
    assert_eq!(paused["completed_companies"], 2);
    assert_eq!(paused["remaining_companies"], 22);
    let first_ledger = rows(&bench.at("run-gap/tier-ledger.jsonl"));
    assert_eq!(first_ledger.last().unwrap()["event"], "run_paused");
    assert_eq!(first_ledger.last().unwrap()["completed_companies"], 2);
    assert_eq!(first_ledger.last().unwrap()["remaining_companies"], 22);
    let paused_status = bench.ok(&["ranked", "status", "--run", &bench.text("run-gap")]);
    assert_eq!(paused_status["counts"]["paused"], 2);
    assert_eq!(paused_status["counts"]["scored"], 2);
    assert_eq!(paused_status["remaining_companies"], 22);

    // The bounded resume finishes the first gap, then stops before the second one. The
    // later summaries still count as completed even though this invocation never scans them.
    let sliced = exited(bench.run_with_limit("run-gap", "4", true, Some(1)), 6);
    assert_eq!(sliced["state"], "in_progress");
    assert_eq!(sliced["counts"]["scored"], 1);
    assert_eq!(sliced["completed_companies"], 3);
    assert_eq!(sliced["remaining_companies"], 21);
    assert_eq!(sliced["stopped_at_company_boundary"], true);
    let ledger = rows(&bench.at("run-gap/tier-ledger.jsonl"));
    let stop = ledger.last().unwrap();
    assert_eq!(stop["event"], "run_slice_stopped");
    assert_eq!(stop["completed_companies"], 3);
    assert_eq!(stop["remaining_companies"], 21);
    let status = bench.ok(&["ranked", "status", "--run", &bench.text("run-gap")]);
    assert_eq!(status["counts"]["scored"], 3);
    assert_eq!(status["completed_companies"], 3);
    assert_eq!(status["remaining_companies"], 21);
    assert_eq!(status["stopped_at_company_boundary"], true);

    let void_admission = exited(
        bench.admit("run-void-remaining", "dry-void-remaining", &["1=timeout"]),
        0,
    );
    bench.sign_run("run-void-remaining");
    fs::write(
        bench.at("operator/void-remaining-anchor-receipt.txt"),
        format!(
            "published registration {}\n",
            void_admission["admission_payload_sha256"].as_str().unwrap()
        ),
    )
    .unwrap();
    bench.ok(&[
        "ranked",
        "anchor",
        "--run",
        &bench.text("run-void-remaining"),
        "--external-receipt",
        &bench.text("operator/void-remaining-anchor-receipt.txt"),
    ]);
    let void = exited(
        bench.run_with_limit("run-void-remaining", "4", false, Some(1)),
        3,
    );
    assert_eq!(void["state"], "void");
    assert_eq!(void["completed_companies"], 0);
    assert_eq!(void["remaining_companies"], 24);
    let void_ledger = rows(&bench.at("run-void-remaining/tier-ledger.jsonl"));
    assert_eq!(void_ledger.last().unwrap()["event"], "run_void");
    assert_eq!(void_ledger.last().unwrap()["completed_companies"], 0);
    assert_eq!(void_ledger.last().unwrap()["remaining_companies"], 24);
}

fn exited(output: Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn ranked_run_max_companies_requires_positive_integer() {
    let output = Command::new(env!("CARGO_BIN_EXE_identitybench"))
        .arg("--root")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(["v6", "ranked", "run", "--max-companies", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("--max-companies must be a positive integer")
    );
}

/// An unpublished synthetic seal is refused while the stand-in's identity, sandbox and
/// environment are checked independently, without a model call. The qualified fixture in
/// `ranked::tests::admission_evidence_is_recomputed_offline` separately checks missing and
/// mismatched probe pins; this fixture cannot reach the probe check before publication.
#[cfg(target_os = "macos")]
#[test]
fn a_process_boundary_admission_checks_identity_and_sandbox_with_an_unpublished_seal() {
    let bench = bench();
    let built = Path::new(env!("CARGO_BIN_EXE_identitybench"))
        .parent()
        .unwrap()
        .join("examples/boundary_stand_in");
    assert!(
        built.is_file(),
        "the boundary_stand_in example is not built"
    );
    for directory in ["protected/tmp", "calls", "vendor", "empty-home"] {
        fs::create_dir_all(bench.at(directory)).unwrap();
    }
    fs::copy(built, bench.at("vendor/stand-in")).unwrap();
    fs::write(bench.at("vendor/script.jsonl"), "\n").unwrap();
    fs::rename(bench.at("operator"), bench.at("protected/operator")).unwrap();
    let pinned = sha256(&fs::read(bench.at("vendor/stand-in")).unwrap());
    let admit = |out: &str, executable_sha256: &str| {
        let mut args: Vec<String> = [
            "v6",
            "ranked",
            "admit",
            "--model",
            "stand-in-model",
            "--effort",
            "high",
            "--native-cli",
            "claude",
            "--native-cli-sha256",
            executable_sha256,
        ]
        .map(String::from)
        .to_vec();
        for (flag, path) in [
            ("--seal", "protected/operator/seal.json"),
            ("--seal-coverage", "protected/operator/coverage.json"),
            ("--seal-public-key-file", "protected/operator/public-key"),
            ("--expectations", "protected/operator/expectations.json"),
            ("--operator-pack", "protected/operator/pack.json"),
            ("--native-cli-binary", "vendor/stand-in"),
            ("--protect", "protected"),
            ("--call-root", "calls"),
            ("--registry", "registry"),
            ("--out", out),
        ] {
            args.extend([flag.to_owned(), bench.text(path)]);
        }
        Command::new(env!("CARGO_BIN_EXE_identitybench"))
            .arg("--root")
            .arg(&bench.checkout)
            .args(&args)
            .env("TMPDIR", bench.at("protected/tmp"))
            .env("CLAUDE_CONFIG_DIR", bench.at("empty-home"))
            .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
            .output()
            .unwrap()
    };
    let conditions = |output: Output| -> Vec<(String, String)> {
        let value = exited(output, 3);
        assert_eq!(value["state"], "refused");
        value["conditions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["id"].as_str().unwrap().to_owned(),
                    c["status"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let of = |conditions: &[(String, String)], id: &str| {
        conditions.iter().find(|(c, _)| c == id).unwrap().1.clone()
    };
    let refused = conditions(admit("protected/run-a", &pinned));
    for id in [
        "native_cli_identity",
        "sandbox_selftest",
        "environment_scrub",
    ] {
        assert_eq!(of(&refused, id), "passed", "{id}");
    }
    assert_eq!(of(&refused, "seal_verified"), "failed");
    for id in ["spec_matches_seal", "sealed_pack", "host_dependencies"] {
        assert_eq!(of(&refused, id), "unchecked", "{id}");
    }
    assert_eq!(of(&refused, "slots_cover_pack"), "failed");
    assert_eq!(of(&refused, "probe_pin"), "failed");
    let diagnostics = rows(&bench.at("protected/run-a/operator-log.jsonl"));
    assert!(diagnostics.iter().any(|row| {
        row["stage"] == "seal_verified"
            && row["detail"] == "live ranked execution requires --precommit"
    }));
    assert!(
        diagnostics
            .iter()
            .any(|row| { row["stage"] == "probe_pin" && row["detail"] == "seal unverified" })
    );
    // No team identifier was registered for the stand-in, so its signature is not admitted.
    assert_eq!(of(&refused, "executable_signature"), "failed");
    // Refusal creates neither a registration nor an admission payload.
    assert_eq!(of(&refused, "single_registration"), "unchecked");
    assert_eq!(fs::read_dir(bench.at("registry")).unwrap().count(), 0);
    assert!(
        !bench
            .at("protected/run-a/registration/admission-payload.json")
            .exists()
    );
    let other = conditions(admit("protected/run-b", &digest(9)));
    assert_eq!(of(&other, "native_cli_identity"), "failed");
    let exposed = conditions(admit("run-c", &pinned));
    assert_eq!(of(&exposed, "sandbox_selftest"), "failed");
}
