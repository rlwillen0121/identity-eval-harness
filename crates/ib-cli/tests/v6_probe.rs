use std::process::Command;

#[test]
fn unverified_maxima_fail_before_route_config_or_output() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("must-not-exist.json");
    let result = Command::new(env!("CARGO_BIN_EXE_identitybench"))
        .args([
            "v6",
            "probe",
            "plan",
            "--model",
            "gpt-6.2-sol",
            "--effort",
            "medium",
            "--max-output-tokens",
            "1024",
            "--out",
        ])
        .arg(&out)
        .env("CODEX_HOME", temp.path().join("missing-config"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!out.exists());
    assert!(String::from_utf8_lossy(&result.stderr).contains("no source-reviewed vendor-maximum"));
}

#[test]
fn execution_requires_separate_acknowledgment_before_reading_inputs() {
    let result = Command::new(env!("CARGO_BIN_EXE_identitybench"))
        .args([
            "v6",
            "probe",
            "execute",
            "--plan",
            "not-a-plan",
            "--out",
            "not-an-output",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("--authorize-neutral-probe"));
}
