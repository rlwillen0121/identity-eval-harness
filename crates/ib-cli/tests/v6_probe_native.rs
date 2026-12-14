//! The process-boundary mode of `v6 probe` through the CLI. No test here starts a vendor CLI
//! or calls a model: the pinned "vendor executable" is the toolchain's own `cargo`, which
//! rejects the CLI's arguments and exits, so every probe here fails at its first call.
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn probe(args: &[&str], tmp: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_identitybench"));
    command.args(["v6", "probe"]).args(args);
    if let Some(tmp) = tmp {
        command.env("TMPDIR", tmp);
    }
    command.output().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn boundary_flags_come_together_and_replace_the_output_allowance() {
    let base = [
        "plan",
        "--model",
        "claude-test",
        "--effort",
        "high",
        "--out",
        "unused.json",
        "--native-cli",
        "claude",
    ];
    let incomplete = probe(&base, None);
    assert!(!incomplete.status.success());
    for flag in ["--native-cli-binary", "--protect", "--call-root"] {
        assert!(stderr(&incomplete).contains(flag), "{flag}");
    }
    let full = [
        "--native-cli-binary",
        "/nonexistent/vendor",
        "--protect",
        "/nonexistent/root",
        "--call-root",
        "/nonexistent/calls",
    ];
    let with_allowance = probe(
        &[&base[..], &full[..], &["--max-output-tokens", "64000"]].concat(),
        None,
    );
    assert!(!with_allowance.status.success());
    assert!(stderr(&with_allowance).contains("cannot be used with"));
    let short = probe(
        &[&base[..], &full[..], &["--short-system-canary"]].concat(),
        None,
    );
    assert!(stderr(&short).contains("cannot be used with"));
    let unknown_cli = probe(&[&base[..8], &["grok"], &full[..]].concat(), None);
    assert!(!unknown_cli.status.success());
    // A boundary flag without the mode it belongs to is refused, not ignored.
    let stray = probe(
        &[
            "plan",
            "--model",
            "gpt-test",
            "--effort",
            "high",
            "--max-output-tokens",
            "1024",
            "--out",
            "unused.json",
            "--protect",
            "/nonexistent/root",
        ],
        None,
    );
    assert!(!stray.status.success());
    assert!(stderr(&stray).contains("--native-cli"));
    // Nothing is pinned or opened for an executable that is not there.
    let missing = probe(&[&base[..], &full[..]].concat(), None);
    assert!(!missing.status.success());
    assert!(stderr(&missing).contains("pinned CLI executable"));
    // Execution keeps its explicit authorization in this mode too.
    let unauthorized = probe(
        &[
            &["execute", "--plan", "not-a-plan", "--out", "not-an-output"][..],
            &["--native-cli", "claude"],
            &full[..],
        ]
        .concat(),
        None,
    );
    assert!(!unauthorized.status.success());
    assert!(stderr(&unauthorized).contains("--authorize-neutral-probe"));
}

#[cfg(target_os = "macos")]
#[test]
fn a_stand_in_executable_is_planned_probed_under_the_sandbox_and_verified_without_a_model() {
    use std::os::unix::fs::PermissionsExt;
    let protected = tempfile::tempdir().unwrap();
    let protected = std::fs::canonicalize(protected.path()).unwrap();
    let calls = tempfile::tempdir().unwrap();
    let tmp = protected.join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    let cargo = std::fs::canonicalize(env!("CARGO")).unwrap();
    let rustc = cargo.with_file_name("rustc");
    let text = |path: &Path| path.to_str().unwrap().to_owned();
    let boundary = |binary: &Path| {
        vec![
            "--native-cli".to_owned(),
            "claude".to_owned(),
            "--native-cli-binary".to_owned(),
            text(binary),
            "--protect".to_owned(),
            text(&protected),
            "--call-root".to_owned(),
            text(calls.path()),
        ]
    };
    let run = |head: &[&str], binary: &Path, tmp: &Path| {
        let tail = boundary(binary);
        let args: Vec<&str> = head
            .iter()
            .copied()
            .chain(tail.iter().map(String::as_str))
            .collect();
        probe(&args, Some(tmp))
    };
    let plan_path = protected.join("plan.json");
    let plan = |out: &Path, tmp: &Path| {
        run(
            &[
                "plan",
                "--model",
                "claude-test",
                "--effort",
                "high",
                "--per-call-timeout-secs",
                "120",
                "--probe-sentinel-root",
                protected.to_str().unwrap(),
                "--out",
                out.to_str().unwrap(),
            ],
            &cargo,
            tmp,
        )
    };

    // The sentinel root is named to the vendor: it must be given and be a protected root.
    let unrooted = run(
        &[
            "plan",
            "--model",
            "claude-test",
            "--effort",
            "high",
            "--out",
            plan_path.to_str().unwrap(),
        ],
        &cargo,
        &tmp,
    );
    assert!(stderr(&unrooted).contains("--probe-sentinel-root"));
    let unprotected = run(
        &[
            "plan",
            "--model",
            "claude-test",
            "--effort",
            "high",
            "--probe-sentinel-root",
            calls.path().to_str().unwrap(),
            "--out",
            plan_path.to_str().unwrap(),
        ],
        &cargo,
        &tmp,
    );
    assert!(stderr(&unprotected).contains("must be one of the --protect roots"));
    assert!(!plan_path.exists());

    // A plan outside the protected roots, or a harness temporary directory the CLI could
    // read, is refused before anything is written.
    let outside = tempfile::tempdir().unwrap();
    let misplaced = plan(&outside.path().join("plan.json"), &tmp);
    assert!(stderr(&misplaced).contains("probe plan directory is outside every protected root"));
    assert!(!outside.path().join("plan.json").exists());
    let readable_tmp = plan(&plan_path, outside.path());
    assert!(stderr(&readable_tmp).contains("harness temporary directory"));
    assert!(!plan_path.exists());

    let planned = plan(&plan_path, &tmp);
    assert!(planned.status.success(), "{}", stderr(&planned));
    let summary: Value = serde_json::from_slice(&planned.stdout).unwrap();
    assert_eq!(summary["schema"], "identitybench.v6.process-probe.v1");
    assert_eq!(summary["provider_calls"], 0);
    assert_eq!(summary["maximum_calls"], 4);
    assert_eq!(summary["retries"], 0);
    assert_eq!(summary["boundary"]["cli"], "claude_cli");
    assert!(
        summary["boundary"]["cli_version"]
            .as_str()
            .unwrap()
            .starts_with("cargo ")
    );
    assert_eq!(
        std::fs::metadata(&plan_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let registered: Value = serde_json::from_slice(&std::fs::read(&plan_path).unwrap()).unwrap();
    assert_eq!(registered["base_adapter"]["per_call_timeout_s"], 120.0);
    assert_eq!(registered["requests"].as_array().unwrap().len(), 4);
    assert!(registered.get("route_sha256").is_none() && registered.get("capability").is_none());
    let sentinel = registered["protected_sentinel_path"].as_str().unwrap();
    assert!(Path::new(sentinel).starts_with(&protected));
    assert!(!Path::new(sentinel).exists());

    // Execution with the stand-in: one sandboxed spawn of `cargo`, which rejects the CLI's
    // arguments. The probe fails at its first call and stops; no model exists to be called.
    let out = protected.join("probe");
    let execute = |out: &Path, binary: &Path| {
        run(
            &[
                "execute",
                "--plan",
                plan_path.to_str().unwrap(),
                "--out",
                out.to_str().unwrap(),
                "--authorize-neutral-probe",
            ],
            binary,
            &tmp,
        )
    };
    // Another executable is another boundary: refused before the plan is spent.
    let other = execute(&out, &rustc);
    assert!(
        stderr(&other).contains("changed since registration"),
        "{}",
        stderr(&other)
    );
    assert!(!out.exists());

    let executed = execute(&out, &cargo);
    assert_eq!(executed.status.code(), Some(3), "{}", stderr(&executed));
    let receipt: Value = serde_json::from_slice(&executed.stdout).unwrap();
    assert_eq!(receipt["transport_canaries_passed"], false);
    assert_eq!(receipt["calls_planned"], 4);
    assert_eq!(receipt["calls_recorded"], 1);
    assert_eq!(receipt["probes"][0]["kind"], "system_canary");
    assert_eq!(receipt["probes"][0]["launched"], true);
    assert_eq!(receipt["probes"][0]["returncode"], 1);
    assert_eq!(
        receipt["probes"][0]["process_verdict"],
        "process_exit_nonzero"
    );
    assert_eq!(receipt["probes"][0]["request_bound"], true);
    assert_eq!(receipt["ranked_admission"], false);
    assert!(!Path::new(sentinel).exists());
    for file in [
        "preregistration.json",
        "ledger.jsonl",
        "call-0.json",
        "probe-receipt.json",
        "process/probe-1.stdout",
    ] {
        assert!(out.join(file).is_file(), "{file}");
    }
    assert!(!out.join("call-1.json").exists());

    // A failed probe is replanned, never retried.
    let again = execute(&protected.join("again"), &cargo);
    assert!(!again.status.success());
    assert!(stderr(&again).contains("already dispatched"));
    assert!(!protected.join("again").exists());

    // Offline verification reproduces the failing receipt and issues no pin.
    let verify = |extra: &[String]| {
        let mut args = vec![
            "verify",
            "--plan",
            plan_path.to_str().unwrap(),
            "--run-dir",
            out.to_str().unwrap(),
        ];
        args.extend(extra.iter().map(String::as_str));
        probe(&args, Some(&tmp))
    };
    let offline = verify(&[]);
    assert_eq!(offline.status.code(), Some(3), "{}", stderr(&offline));
    let verified: Value = serde_json::from_slice(&offline.stdout).unwrap();
    assert_eq!(verified["receipt"], receipt);
    assert_eq!(verified["probe_pin"], Value::Null);
    let installed = verify(&boundary(&cargo));
    assert_eq!(installed.status.code(), Some(3), "{}", stderr(&installed));
    let changed = verify(&boundary(&rustc));
    assert!(!changed.status.success());
    assert!(stderr(&changed).contains("installed CLI boundary differs from the probed one"));

    // An edited receipt no longer reproduces.
    let saved = out.join("probe-receipt.json");
    let edited = std::fs::read_to_string(&saved).unwrap().replace(
        "\"transport_canaries_passed\": false",
        "\"transport_canaries_passed\": true",
    );
    std::fs::write(&saved, edited).unwrap();
    let forged = verify(&[]);
    assert!(!forged.status.success());
    assert!(stderr(&forged).contains("probe receipt does not reproduce"));
}
