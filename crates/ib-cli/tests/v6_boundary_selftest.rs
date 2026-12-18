//! The process-boundary sandbox self-test through the CLI. It runs system tools under
//! `sandbox-exec` and never starts a vendor CLI or calls a model.
use std::process::Command;

fn selftest(protect: &[&std::path::Path], call_root: &std::path::Path) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_identitybench"));
    command.args(["v6", "boundary-selftest", "--call-root"]);
    command.arg(call_root);
    for root in protect {
        command.arg("--protect").arg(root);
    }
    command.output().unwrap()
}

#[cfg(target_os = "macos")]
#[test]
fn profile_compiles_and_denies_what_it_claims_on_this_host() {
    let operator = tempfile::tempdir().unwrap();
    let run_root = tempfile::tempdir().unwrap();
    let calls = tempfile::tempdir().unwrap();
    let result = selftest(&[operator.path(), run_root.path()], calls.path());
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        report["schema"],
        "identitybench.v6.process-boundary-selftest.v1"
    );
    assert_eq!(report["model_calls"], 0);
    assert_eq!(report["protected_roots"], 2);
    let checks = report["checks"].as_object().unwrap();
    assert!(checks.len() >= 15);
    assert!(checks.values().all(|passed| *passed != false));
    assert_eq!(checks["root_1_read_denied"], true);
    assert_eq!(checks["unix_socket_connect_denied"], true);
    assert_eq!(checks["exec_launchctl_denied"], true);

    // A call root inside a protected root would leave the CLI unable to run.
    let misplaced = selftest(&[operator.path()], operator.path());
    assert!(!misplaced.status.success());
    assert!(String::from_utf8_lossy(&misplaced.stderr).contains("call root lies inside"));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn selftest_refuses_a_host_without_the_sandbox() {
    let operator = tempfile::tempdir().unwrap();
    let calls = tempfile::tempdir().unwrap();
    let result = selftest(&[operator.path()], calls.path());
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("requires macOS sandbox-exec"));
}
