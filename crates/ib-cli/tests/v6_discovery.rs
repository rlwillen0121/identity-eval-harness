use std::process::Command;

#[test]
fn first_turn_diagnostic_requires_explicit_acknowledgment_before_any_output() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("must-not-exist");
    let result = Command::new(env!("CARGO_BIN_EXE_identitybench"))
        .args([
            "v6",
            "discovery-diagnostic",
            "--model",
            "fixture-model",
            "--effort",
            "medium",
            "--max-output-tokens",
            "1",
            "--out",
        ])
        .arg(&out)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("--authorize-first-turn-diagnostic"));
    assert!(!out.exists());
}

#[test]
fn invalid_company_selection_fails_before_output_or_provider_configuration() {
    for selected in [
        vec!["unknown-fixture"],
        vec!["northbank", "northbank"],
        vec![""],
    ] {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("must-not-exist");
        let mut command = Command::new(env!("CARGO_BIN_EXE_identitybench"));
        command
            .args([
                "v6",
                "discovery-diagnostic",
                "--authorize-first-turn-diagnostic",
                "--model",
                "fixture-model",
                "--effort",
                "medium",
                "--max-output-tokens",
                "1",
                "--out",
            ])
            .arg(&out)
            .env("CODEX_HOME", temp.path().join("missing-config"));
        for company in selected {
            command.args(["--company", company]);
        }
        let result = command.output().unwrap();
        assert!(!result.status.success());
        assert!(!out.exists());
        assert!(
            !String::from_utf8_lossy(&result.stderr).contains("protected global configuration")
        );
    }
}
