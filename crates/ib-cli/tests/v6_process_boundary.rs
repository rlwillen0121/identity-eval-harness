//! `v6 run --process-boundary` end to end, without a model.
//!
//! The pinned "vendor executable" is the `boundary_stand_in` example: a native binary that
//! answers from a script in the stream shapes the boundary adapters parse. The harness pins
//! it, spawns it under the real `sandbox-exec` profile and journals real dispatch and exit
//! receipts, so everything but the vendor is the production path. `cargo test` builds the
//! example unless a target filter is given; with a filter, add `--example boundary_stand_in`.
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const CATALOG: &str = r#"{"actions":[{"action":"catalog","arguments":{}}]}"#;
const ACTIVATE: &str =
    r#"{"actions":[{"action":"activate","arguments":{"expected_candidate_revision":0}}]}"#;

struct Bench {
    _base: tempfile::TempDir,
    root: PathBuf,
}

impl Bench {
    /// `protected/` is the one protected root (it holds the harness temporary directory and
    /// the run output); `calls/` and `vendor/` sit beside it, readable by the sandboxed CLI.
    fn new(script: &[&str]) -> Self {
        let built = Path::new(env!("CARGO_BIN_EXE_identitybench"))
            .parent()
            .unwrap()
            .join("examples/boundary_stand_in");
        assert!(
            built.is_file(),
            "the boundary_stand_in example is not built: {}",
            built.display()
        );
        let base = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(base.path()).unwrap();
        for directory in ["protected/tmp", "calls", "vendor", "empty-home"] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        fs::copy(built, root.join("vendor/stand-in")).unwrap();
        fs::write(root.join("vendor/script.jsonl"), script.join("\n") + "\n").unwrap();
        Self { _base: base, root }
    }
    fn protected(&self) -> PathBuf {
        self.root.join("protected")
    }
    fn vendor(&self) -> PathBuf {
        self.root.join("vendor/stand-in")
    }
    fn vendor_calls(&self) -> usize {
        fs::read_to_string(self.root.join("vendor/calls")).map_or(0, |n| n.parse().unwrap())
    }
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_identitybench"));
        command
            .arg("v6")
            .env("TMPDIR", self.protected().join("tmp"))
            // The stand-in is never handed the operator's own CLI login.
            .env("CODEX_HOME", self.root.join("empty-home"))
            .env("CLAUDE_CONFIG_DIR", self.root.join("empty-home"))
            .env_remove("CLAUDE_CODE_OAUTH_TOKEN");
        command
    }
    fn cli(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
    fn run_args(&self, cli: &str, out: &Path) -> Vec<String> {
        [
            "run",
            "--company",
            "northbank",
            "--native-cli",
            cli,
            "--process-boundary",
            "--native-cli-binary",
            self.vendor().to_str().unwrap(),
            "--protect",
            self.protected().to_str().unwrap(),
            "--call-root",
            self.root.join("calls").to_str().unwrap(),
            "--model",
            "stand-in-model",
            "--effort",
            "high",
            "--out",
            out.to_str().unwrap(),
        ]
        .map(str::to_owned)
        .to_vec()
    }
    fn run(&self, cli: &str, out: &Path, extra: &[&str]) -> Output {
        self.command()
            .args(self.run_args(cli, out))
            .args(extra)
            .output()
            .unwrap()
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
fn stdout(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("no JSON on stdout; stderr: {}", stderr(output)))
}
fn file(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn ledger(run: &Path) -> Vec<Value> {
    fs::read_to_string(run.join("ledger.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn write_ledger(run: &Path, rows: &[Value]) {
    fs::write(
        run.join("ledger.jsonl"),
        rows.iter()
            .map(|row| row.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
}
fn events(rows: &[Value]) -> Vec<&str> {
    rows.iter()
        .map(|row| row["event"].as_str().unwrap())
        .collect()
}
fn retained(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .filter(|row| row["event"] == "process_exit_receipt")
        .flat_map(|row| row["retained"].as_array().unwrap().clone())
        .map(|name| name.as_str().unwrap().to_owned())
        .collect()
}
fn manifest_names(run: &Path) -> Vec<String> {
    file(&run.join("commitment.json"))["manifest"]
        .as_str()
        .unwrap()
        .lines()
        .map(|line| line.split_once("  ").unwrap().1.to_owned())
        .collect()
}
/// Process loss after the last response: the original ledger and its evidence remain.
fn interrupt(run: &Path) {
    for name in [
        "checkpoint.json",
        "commitment.json",
        "replay.json",
        "summary.json",
    ] {
        fs::remove_file(run.join(name)).unwrap();
    }
}
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}
fn recover(bench: &Bench, run: &Path) -> Output {
    bench.cli(&["recover", "--run-dir", run.to_str().unwrap()])
}
fn report(bench: &Bench, run: &Path) -> Output {
    bench.cli(&["report", "--run-dir", run.to_str().unwrap()])
}

#[cfg(target_os = "macos")]
#[test]
fn boundary_run_scores_commits_its_process_evidence_and_recovers_offline() {
    let turns = stdout(&Bench::new(&[]).cli(&["reference", "--company", "northbank", "--actions"]));
    let script: Vec<String> = turns["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(Value::to_string)
        .collect();
    let bench = Bench::new(&script.iter().map(String::as_str).collect::<Vec<_>>());
    let run = bench.protected().join("attempt");
    let result = bench.run("claude", &run, &[]);
    assert!(result.status.success(), "{}", stderr(&result));
    let summary = stdout(&result);
    assert_eq!(summary["suite"], "v6_dev");
    assert_eq!(summary["ranked"], false);
    assert_eq!(summary["mode"], "live_dev");
    assert_eq!(summary["termination"], "activated");
    assert_eq!(summary["score"]["clean"], true);
    assert_eq!(bench.vendor_calls(), script.len());

    // The recorded transport is the boundary, unadmitted, and the run is a diagnostic.
    let metadata = file(&run.join("run.json"));
    assert_eq!(metadata["suite"], "v6_dev");
    assert_eq!(metadata["ranked"], false);
    assert!(metadata.get("ranked_binding").is_none());
    let adapter = &metadata["adapter"];
    for (field, value) in [
        ("status", json!("process_boundary_unadmitted")),
        ("provider", json!("native_cli")),
        ("cli", json!("claude_cli")),
        ("transport_class", json!("process_boundary")),
        ("cli_version", json!("boundary-stand-in 1.0.0")),
        ("requested_output_tokens", Value::Null),
        ("per_call_timeout_s", json!(1800.0)),
        ("expected_served_models", json!(["stand-in-model"])),
        ("pre_inference_signatures", json!([])),
        ("ranked_admission", json!(false)),
        (
            "run_admission",
            json!({"mode":"diagnostic_only","calibration_eligible":false,"vendor_maximum_verified":false}),
        ),
    ] {
        assert_eq!(adapter[field], value, "{field}");
    }
    assert_eq!(
        metadata["base_adapter"]["boundary_sha256"],
        adapter["boundary_sha256"]
    );
    // No host path leaves through the published records.
    for record in [&metadata, &summary] {
        assert!(!record.to_string().contains(bench.root.to_str().unwrap()));
    }

    let rows = ledger(&run);
    let generation = [
        "reservation",
        "dev_effective_request",
        "process_dispatch_reserved",
        "process_exit_receipt",
        "raw_response",
        "classification",
    ];
    assert_eq!(events(&rows), generation.repeat(script.len()));
    let kept = retained(&rows);
    assert_eq!(kept.len(), script.len());
    for name in &kept {
        assert!(run.join(name).is_file(), "{name}");
    }
    // The commitment covers every retained process file beside the usual payloads.
    let names = manifest_names(&run);
    assert!(kept.iter().all(|name| names.contains(name)));
    assert_eq!(names.len(), 7 + kept.len());

    let digest = summary["withheld_bundle_sha256"].as_str().unwrap();
    let verified = bench.cli(&[
        "report",
        "--run-dir",
        run.to_str().unwrap(),
        "--expected-digest",
        digest,
    ]);
    assert!(verified.status.success(), "{}", stderr(&verified));
    let verified = stdout(&verified);
    assert_eq!(verified["process_receipts_verified"], script.len());
    assert_eq!(
        (&verified["suite"], &verified["ranked"]),
        (&json!("v6_dev"), &json!(false))
    );

    // One changed byte of retained process output breaks the commitment and the receipts.
    let target = run.join(&kept[2]);
    let original = fs::read(&target).unwrap();
    fs::write(&target, [original.as_slice(), b" "].concat()).unwrap();
    let refused = report(&bench, &run);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("bundle differs"),
        "{}",
        stderr(&refused)
    );
    let refused = recover(&bench, &run);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("retained stdout differs from its receipt"),
        "{}",
        stderr(&refused)
    );
    fs::write(&target, &original).unwrap();
    // With the checkpoint intact, recovery re-verifies the receipts and finishes unchanged.
    let finished = recover(&bench, &run);
    assert!(finished.status.success(), "{}", stderr(&finished));
    assert_eq!(stdout(&finished)["withheld_bundle_sha256"], digest);

    // Interrupted after the last response: three copies, two of them forged.
    interrupt(&run);
    let without_receipts = bench.protected().join("without-receipts");
    let uncited = bench.protected().join("uncited");
    let foreign = bench.protected().join("foreign");
    for copy in [&without_receipts, &uncited, &foreign] {
        copy_tree(&run, copy);
    }

    let recovered = recover(&bench, &run);
    assert!(recovered.status.success(), "{}", stderr(&recovered));
    let recovered = stdout(&recovered);
    assert_eq!(recovered["score"], summary["score"]);
    assert_eq!(recovered["program_sha256"], summary["program_sha256"]);
    let receipt = file(&run.join("reconciliation.json"));
    assert_eq!(receipt["status"], "original_terminal_response_recovered");
    assert_eq!(receipt["ranked"], false);
    assert_eq!(receipt["provider_calls"], 0);
    assert_eq!(receipt["process_receipts_verified"], script.len());
    assert!(
        receipt["reservations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| {
                entry["reconciliation"]["disposition"] == "bound_original_response"
                    && entry["reconciliation"]["completion_id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("claude_cli:stand-in-"))
            })
    );
    // No process was spawned to recover, and the recovered bundle still commits the output.
    assert_eq!(bench.vendor_calls(), script.len());
    let names = manifest_names(&run);
    assert!(kept.iter().all(|name| names.contains(name)));
    assert!(names.contains(&"reconciliation.json".to_owned()));
    assert!(report(&bench, &run).status.success());

    // A ledger stripped of its receipts is not a boundary attempt that can be finished.
    let stripped: Vec<Value> = rows
        .iter()
        .filter(|row| !row["event"].as_str().unwrap().starts_with("process_"))
        .cloned()
        .collect();
    write_ledger(&without_receipts, &stripped);
    let refused = recover(&bench, &without_receipts);
    assert!(!refused.status.success());
    assert!(
        // The offline verifier refuses the cited receipts before reconciliation looks them up.
        stderr(&refused).contains("cited dispatch receipt is not journaled after its reservation"),
        "{}",
        stderr(&refused)
    );
    assert!(!without_receipts.join("reconciliation.json").exists());

    // A receipt no response cites is refused, and so is a completed call that cites none.
    let mut blank: Vec<Value> = rows
        .iter()
        .filter(|row| row["event"] != "classification")
        .cloned()
        .collect();
    for row in blank
        .iter_mut()
        .filter(|row| row["event"] == "raw_response")
    {
        row["response"]["raw_envelope"]["process_receipt_sha256"] = json!([]);
    }
    write_ledger(&uncited, &blank);
    let refused = recover(&bench, &uncited);
    assert!(!refused.status.success());
    assert!(
        // A completed call citing no receipts is refused before the uncited-receipt check.
        stderr(&refused).contains("response without process receipts is not a refused dispatch"),
        "{}",
        stderr(&refused)
    );
    blank.retain(|row| !row["event"].as_str().unwrap().starts_with("process_"));
    write_ledger(&uncited, &blank);
    let refused = recover(&bench, &uncited);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("response without process receipts is not a refused dispatch"),
        "{}",
        stderr(&refused)
    );

    // Nor can it borrow the receipts of an earlier reservation.
    let mut borrowed: Vec<Value> = rows
        .iter()
        .filter(|row| row["event"] != "classification")
        .cloned()
        .collect();
    let responses: Vec<usize> = (0..borrowed.len())
        .filter(|at| borrowed[*at]["event"] == "raw_response")
        .collect();
    borrowed[responses[1]]["response"]["raw_envelope"]["process_receipt_sha256"] =
        borrowed[responses[0]]["response"]["raw_envelope"]["process_receipt_sha256"].clone();
    let borrower = borrowed[responses[1]]["reservation"]["id"].clone();
    borrowed.retain(|row| {
        row["reservation_id"] != borrower || !row["event"].as_str().unwrap().starts_with("process_")
    });
    write_ledger(&foreign, &borrowed);
    let refused = recover(&bench, &foreign);
    assert!(!refused.status.success());
    assert!(
        // The offline verifier finds the borrowed dispatch journaled before this reservation.
        stderr(&refused).contains("cited dispatch receipt is not journaled after its reservation"),
        "{}",
        stderr(&refused)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn boundary_run_refuses_before_any_spawn_unless_its_records_are_protected() {
    let bench = Bench::new(&[CATALOG]);
    let inside = bench.protected().join("attempt");
    let refused = |output: Output, expected: &str| {
        assert!(!output.status.success(), "accepted: {expected}");
        assert!(stderr(&output).contains(expected), "{}", stderr(&output));
    };

    // The run output must lie inside a protected root.
    let outside = bench.root.join("outside-attempt");
    refused(
        bench.run("claude", &outside, &[]),
        "run output directory is outside every protected root",
    );
    assert!(!outside.exists());

    // So must an operator pack and its directory, checked before the pack is even read.
    fs::write(bench.root.join("pack.json"), b"{}").unwrap();
    let pin = "0".repeat(64);
    let pack = |path: &Path| {
        let mut args = bench.run_args("claude", &inside);
        args.extend(
            [
                "--operator-pack",
                path.to_str().unwrap(),
                "--operator-pack-sha256",
                &pin,
            ]
            .map(str::to_owned),
        );
        bench.command().args(args).output().unwrap()
    };
    refused(
        pack(&bench.root.join("pack.json")),
        "operator pack is outside every protected root",
    );
    // A link from a readable directory to a protected pack still names where the pack is.
    fs::write(bench.protected().join("pack.json"), b"{}").unwrap();
    std::os::unix::fs::symlink(
        bench.protected().join("pack.json"),
        bench.root.join("linked-pack.json"),
    )
    .unwrap();
    refused(
        pack(&bench.root.join("linked-pack.json")),
        "operator pack directory is outside every protected root",
    );
    // Inside the root the pack is read, and only then found not to be the pinned bytes.
    refused(
        pack(&bench.protected().join("pack.json")),
        "operator pack digest mismatch",
    );

    // A process boundary has no output-token parameter, and needs its roots and call root.
    refused(
        bench.run("claude", &inside, &["--max-output-tokens", "64000"]),
        "cannot be used with",
    );
    let without = |flag: &str| {
        let mut args = bench.run_args("claude", &inside);
        let at = args.iter().position(|arg| arg == flag).unwrap();
        args.drain(at..at + 2);
        bench.command().args(args).output().unwrap()
    };
    refused(without("--protect"), "at least one --protect root");
    refused(without("--call-root"), "requires --call-root");
    // The call root must be usable by the CLI, so it cannot be protected.
    let mut misplaced = bench.run_args("claude", &inside);
    let at = misplaced
        .iter()
        .position(|arg| arg == "--call-root")
        .unwrap();
    misplaced[at + 1] = bench.protected().to_str().unwrap().to_owned();
    refused(
        bench.command().args(misplaced).output().unwrap(),
        "call root lies inside a protected root",
    );

    // Target stores live in the harness temporary directory: it must be protected too.
    let mut exposed = bench.command();
    exposed
        .args(bench.run_args("claude", &inside))
        .env("TMPDIR", bench.root.join("calls"));
    refused(
        exposed.output().unwrap(),
        "harness temporary directory is outside every protected root",
    );

    // Only the vendor's native executable is pinned: a launcher script is refused.
    let script = bench.root.join("vendor/launcher");
    fs::write(&script, "#!/bin/sh\nexec true\n").unwrap();
    let mut launcher = bench.run_args("claude", &inside);
    let at = launcher
        .iter()
        .position(|arg| arg == "--native-cli-binary")
        .unwrap();
    launcher[at + 1] = script.to_str().unwrap().to_owned();
    refused(
        bench.command().args(launcher).output().unwrap(),
        "pinned CLI executable is a script",
    );

    // An effort this CLI does not offer, and a calibrated run without its registered panel
    // slot, are refused as well.
    let mut effort = bench.run_args("claude", &inside);
    let at = effort.iter().position(|arg| arg == "--effort").unwrap();
    effort[at + 1] = "minimal".to_owned();
    refused(
        bench.command().args(effort).output().unwrap(),
        "not offered by this CLI",
    );
    refused(
        bench.run("claude", &inside, &["--calibrated"]),
        "requires preregistered --calibration-manifest",
    );

    // Nothing above created the output directory or started the stand-in for a call.
    assert!(!inside.exists());
    assert_eq!(bench.vendor_calls(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn deadline_without_a_reported_session_is_a_dev_terminal_that_reconciles() {
    let bench = Bench::new(&[CATALOG, r#"{"stand_in":"hang"}"#]);
    let run = bench.protected().join("attempt");
    let result = bench.run("claude", &run, &["--per-call-timeout-s", "1"]);
    assert!(result.status.success(), "{}", stderr(&result));
    let summary = stdout(&result);
    // In a Dev diagnostic the deadline is a recorded terminal outcome; the slot is scored.
    assert_eq!(summary["termination"], "terminal_model_outcome");
    assert_eq!(summary["score"]["activated"], false);
    assert_eq!(
        file(&run.join("run.json"))["adapter"]["per_call_timeout_s"],
        1.0
    );

    let rows = ledger(&run);
    let exit = rows
        .iter()
        .rfind(|row| row["event"] == "process_exit_receipt")
        .unwrap();
    assert_eq!(exit["exit"]["timed_out"], true);
    assert_eq!(exit["exit"]["stdout"]["bytes"], 0);
    let response = rows
        .iter()
        .rfind(|row| row["event"] == "raw_response")
        .unwrap();
    assert_eq!(response["response"]["framing"], "deadline_exceeded");
    assert_eq!(response["response"]["completion_id"], Value::Null);
    assert_eq!(
        rows.last().unwrap()["outcome"],
        json!({"outcome":"terminal","reason":"timeout"})
    );
    assert!(report(&bench, &run).status.success());

    interrupt(&run);
    let uncited = bench.protected().join("uncited");
    copy_tree(&run, &uncited);
    let recovered = recover(&bench, &run);
    assert!(recovered.status.success(), "{}", stderr(&recovered));
    assert_eq!(stdout(&recovered)["score"], summary["score"]);
    let receipt = file(&run.join("reconciliation.json"));
    assert_eq!(receipt["status"], "original_terminal_response_recovered");
    assert_eq!(receipt["process_receipts_verified"], 2);
    let dispositions = receipt["reservations"].as_array().unwrap();
    assert_eq!(
        dispositions[0]["reconciliation"]["completion_id"],
        "claude_cli:stand-in-1"
    );
    // No session was reported before the kill: the verified receipts bind the outcome.
    assert_eq!(
        dispositions[1]["reconciliation"],
        json!({"disposition":"bound_original_response","completion_id":null,
            "outcome":{"outcome":"terminal","reason":"timeout"}})
    );
    assert!(report(&bench, &run).status.success());

    // Without its receipts the same unbound terminal is refused.
    let mut rows = rows;
    let last_response = rows
        .iter()
        .rposition(|row| row["event"] == "raw_response")
        .unwrap();
    rows[last_response]["response"]["raw_envelope"]["process_receipt_sha256"] = json!([]);
    rows.truncate(last_response + 1);
    let unbound = rows[last_response]["reservation"]["id"].clone();
    rows.retain(|row| {
        row["reservation_id"] != unbound || !row["event"].as_str().unwrap().starts_with("process_")
    });
    write_ledger(&uncited, &rows);
    let refused = recover(&bench, &uncited);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("response without process receipts is not a refused dispatch"),
        "{}",
        stderr(&refused)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn void_and_rejected_calls_leave_an_incomplete_attempt_that_recovery_retains() {
    for (step, reason) in [
        (r#"{"stand_in":"tool","text":"{}"}"#, "native_tool_activity"),
        // The compiled signature list is empty: a vendor-side rejection is never retryable,
        // and the stand-in's rejection exits nonzero.
        (r#"{"stand_in":"reject"}"#, "process_exit_nonzero"),
        // Nor is a clean-looking answer from a process that then exits nonzero a turn.
        (
            r#"{"stand_in":"exit","code":3,"text":"{}"}"#,
            "process_exit_nonzero",
        ),
    ] {
        let bench = Bench::new(&[step]);
        let run = bench.protected().join("attempt");
        let result = bench.run("claude", &run, &[]);
        assert!(!result.status.success(), "{step}");
        assert!(
            stderr(&result).contains("inference integrity incomplete"),
            "{}",
            stderr(&result)
        );
        assert_eq!(bench.vendor_calls(), 1, "a spawned call is never retried");
        let incomplete = file(&run.join("incomplete.json"));
        assert_eq!(
            incomplete["outcome"],
            json!({"outcome":"quarantined","reason":reason}),
            "{step}"
        );
        assert!(!run.join("checkpoint.json").exists());
        assert!(!report(&bench, &run).status.success());

        let retained = recover(&bench, &run);
        assert_eq!(retained.status.code(), Some(3), "{}", stderr(&retained));
        let receipt = stdout(&retained);
        assert_eq!(receipt["status"], "incomplete_attempt_retained");
        assert_eq!(receipt["process_receipts_verified"], 1);
        assert_eq!(
            receipt["reservations"][0]["reconciliation"],
            json!({"disposition":"quarantined","reason":reason})
        );
        assert_eq!(receipt["reservations"][0]["retry_dispatched"], false);
        assert_eq!(bench.vendor_calls(), 1);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn codex_boundary_run_retains_and_commits_the_final_message_file() {
    let bench = Bench::new(&[ACTIVATE]);
    let run = bench.protected().join("attempt");
    // No --native-cli-binary: the `codex` launcher on PATH, here a symlink, is resolved to
    // the native executable behind it, and that file is what gets pinned and spawned.
    let launchers = bench.root.join("launchers");
    fs::create_dir(&launchers).unwrap();
    std::os::unix::fs::symlink(bench.vendor(), launchers.join("codex")).unwrap();
    let mut args = bench.run_args("codex", &run);
    let binary = args
        .iter()
        .position(|arg| arg == "--native-cli-binary")
        .unwrap();
    args.drain(binary..binary + 2);
    let path = std::env::join_paths(
        std::iter::once(launchers.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let result = bench
        .command()
        .args(&args)
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
    assert_eq!(bench.vendor_calls(), 1);
    let summary = stdout(&result);
    // The starter program was activated unchanged: scored, and not clean.
    assert_eq!(summary["termination"], "activated");
    assert_eq!(summary["score"]["clean"], false);
    let adapter = &file(&run.join("run.json"))["adapter"];
    assert_eq!(adapter["status"], "process_boundary_unadmitted");
    assert_eq!(adapter["cli"], "codex_cli");
    assert_eq!(
        adapter["instruction_placement"],
        "developer_instructions_config"
    );
    assert_eq!(adapter["served_model_check"], "unreported");

    let rows = ledger(&run);
    let kept = retained(&rows);
    assert_eq!(kept.len(), 2);
    assert!(kept[0].ends_with(".stdout") && kept[1].ends_with(".sidecar"));
    assert_eq!(fs::read_to_string(run.join(&kept[1])).unwrap(), ACTIVATE);
    let names = manifest_names(&run);
    assert!(kept.iter().all(|name| names.contains(name)));
    let verified = report(&bench, &run);
    assert!(verified.status.success(), "{}", stderr(&verified));
    assert_eq!(stdout(&verified)["process_receipts_verified"], 1);

    // The final-message file is evidence like stdout: changing it breaks the commitment.
    fs::write(run.join(&kept[1]), CATALOG).unwrap();
    let refused = report(&bench, &run);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("bundle differs"),
        "{}",
        stderr(&refused)
    );

    // A served-model expectation is refused for a CLI that reports none.
    let other = bench.protected().join("served");
    let refused = bench.run("codex", &other, &["--served-model", "stand-in-model"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("reports no served model"),
        "{}",
        stderr(&refused)
    );
    assert!(!other.exists());
}

/// A structurally valid operator pack made from public Dev companies only: 24 relabelled
/// copies, one per industry and operating pattern, with rotated domain triples. It carries
/// no private content and is a diagnostic input, not an authored ranked pack.
#[cfg(target_os = "macos")]
#[path = "support/synthetic_pack.rs"]
mod synthetic_pack;

/// A pack company whose relabelled source still replays (its posture is unchanged).
#[cfg(target_os = "macos")]
const PACK_COMPANY: &str = "synthetic-1-0-0";

#[cfg(target_os = "macos")]
#[test]
fn boundary_run_takes_its_company_from_a_protected_operator_pack() {
    // Activate at once; were that refused, look around until the turn limit.
    let mut script = vec![ACTIVATE];
    script.extend([CATALOG; 19]);
    let bench = Bench::new(&script);
    let bytes = serde_json::to_vec(&synthetic_pack::synthetic_lite_pack()).unwrap();
    let pack = bench.protected().join("pack.json");
    fs::write(&pack, &bytes).unwrap();
    let pin = ib_v6::protocol::digest(&bytes);
    let run = bench.protected().join("attempt");
    let mut args = bench.run_args("claude", &run);
    let company = args.iter().position(|arg| arg == "northbank").unwrap();
    args[company] = PACK_COMPANY.to_owned();
    args.extend(
        [
            "--operator-pack",
            pack.to_str().unwrap(),
            "--operator-pack-sha256",
            &pin,
        ]
        .map(str::to_owned),
    );
    let result = bench.command().args(&args).output().unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
    let summary = stdout(&result);
    assert_eq!(summary["company"], PACK_COMPANY);
    assert_eq!(summary["company_source"], "operator_pack");
    assert_eq!(
        (&summary["suite"], &summary["ranked"]),
        (&json!("v6_dev"), &json!(false))
    );
    let admission = &file(&run.join("run.json"))["adapter"];
    assert_eq!(admission["status"], "process_boundary_unadmitted");
    assert_eq!(
        admission["run_admission"],
        json!({"mode":"diagnostic_only","calibration_eligible":false,"vendor_maximum_verified":false,
            "company_source":"operator_pack","operator_pack_sha256":pin})
    );
    let calls = bench.vendor_calls();
    assert!(calls >= 1);
    assert_eq!(retained(&ledger(&run)).len(), calls);
    let verified = report(&bench, &run);
    assert!(verified.status.success(), "{}", stderr(&verified));
    assert_eq!(stdout(&verified)["process_receipts_verified"], calls);

    // An interrupted pack attempt recovers only against the same pinned pack.
    interrupt(&run);
    let without_pack = recover(&bench, &run);
    assert!(!without_pack.status.success());
    let with_pack = |pin: &str| {
        bench.cli(&[
            "recover",
            "--run-dir",
            run.to_str().unwrap(),
            "--operator-pack",
            pack.to_str().unwrap(),
            "--operator-pack-sha256",
            pin,
        ])
    };
    let wrong = with_pack(&"0".repeat(64));
    assert!(!wrong.status.success());
    assert!(
        stderr(&wrong).contains("not run from this operator pack"),
        "{}",
        stderr(&wrong)
    );
    let recovered = with_pack(&pin);
    assert!(recovered.status.success(), "{}", stderr(&recovered));
    let recovered = stdout(&recovered);
    assert_eq!(recovered["score"], summary["score"]);
    assert_eq!(recovered["company_source"], "operator_pack");
    assert_eq!(bench.vendor_calls(), calls);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn boundary_run_refuses_a_host_without_the_sandbox() {
    let bench = Bench::new(&[CATALOG]);
    let run = bench.protected().join("attempt");
    let result = bench.run("claude", &run, &[]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("requires macOS sandbox-exec"));
    assert!(!run.exists());
    assert_eq!(bench.vendor_calls(), 0);
}

/// The records of an ordinary Dev slot keep their exact members, in order, and gain nothing
/// from the process boundary or the ranked context.
#[test]
fn dev_slot_records_keep_their_exact_shape() {
    let bench = Bench::new(&[]);
    let responses = bench.root.join("responses.jsonl");
    fs::write(&responses, format!("{CATALOG}\n")).unwrap();
    let run = bench.root.join("attempt");
    let result = bench.cli(&[
        "run",
        "--company",
        "northbank",
        "--responses",
        responses.to_str().unwrap(),
        "--out",
        run.to_str().unwrap(),
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    let keys =
        |value: &Value| -> Vec<String> { value.as_object().unwrap().keys().cloned().collect() };
    let metadata = file(&run.join("run.json"));
    assert_eq!(
        keys(&metadata),
        [
            "suite",
            "attempt_id",
            "company",
            "adapter",
            "base_adapter",
            "protocol",
            "compaction",
            "ranked",
            "registration",
            "binary_sha256",
            "spec_sha256",
            "opening",
            "control",
            "company_sha256",
            "system_sha256"
        ]
    );
    assert_eq!(
        (&metadata["suite"], &metadata["ranked"]),
        (&json!("v6_dev"), &json!(false))
    );
    let summary = file(&run.join("summary.json"));
    assert_eq!(
        keys(&summary),
        [
            "suite",
            "company",
            "mode",
            "ranked",
            "termination",
            "turns",
            "program_sha256",
            "score",
            "development_only",
            "limitations",
            "withheld_bundle_sha256",
            "company_source"
        ]
    );
    assert_eq!(
        (&summary["suite"], &summary["ranked"]),
        (&json!("v6_dev"), &json!(false))
    );
    assert_eq!(summary["development_only"], true);
    assert_eq!(
        manifest_names(&run),
        [
            "checkpoint.json",
            "ledger.jsonl",
            "program.json",
            "replay.json",
            "run.json",
            "telemetry.json",
            "transcript.json"
        ]
    );
    let report = stdout(&report(&bench, &run));
    assert_eq!(report["development_only"], true);
    assert_eq!(report["ranked"], false);
    let mut reported = keys(&report);
    reported.sort();
    assert_eq!(
        reported,
        [
            "candidate_sha256",
            "company",
            "development_only",
            "limitations",
            "ranked",
            "score",
            "suite",
            "verification",
            "withheld_bundle_sha256"
        ]
    );

    // A script that ran out is not a terminal slot: the attempt is retained, exit 3.
    interrupt(&run);
    let recovered = recover(&bench, &run);
    assert_eq!(recovered.status.code(), Some(3), "{}", stderr(&recovered));
    let receipt = file(&run.join("reconciliation.json"));
    assert_eq!(stdout(&recovered), receipt);
    assert_eq!(
        keys(&receipt),
        [
            "schema",
            "attempt_id",
            "run_sha256",
            "ledger_sha256",
            "ranked",
            "scoring_performed",
            "provider_calls",
            "recovery_reuses_original_completions",
            "inference_resumed",
            "api_lookup",
            "recovered_workbench_sha256",
            "recovered_generations",
            "recovered_activation",
            "reservations",
            "status",
            "limitations"
        ]
    );
    assert_eq!(receipt["ranked"], false);
    assert_eq!(
        keys(&receipt["reservations"][0]["reconciliation"]),
        ["disposition", "completion_id", "outcome"]
    );
    assert_eq!(
        receipt["reservations"][0]["reconciliation"]["completion_id"],
        "script-1"
    );
    assert_eq!(file(&run.join("recovered-workbench.json"))["ranked"], false);
}
