use serde_json::Value;

/// Generate the same public structural fixture used by the ranked runner tests.
pub fn synthetic_lite_pack() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v6-lite.json");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_identitybench"))
        .args(["v6", "ranked", "fixture", "--tier", "v6_lite", "--out"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
