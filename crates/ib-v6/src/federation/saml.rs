//! Bounded local JDK XMLDSig public fixture, not a complete SAML implementation.
use super::{AuthInput, Protocol};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::collections::BTreeMap;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

#[derive(Debug)]
struct Runtime {
    java: PathBuf,
    classes: Vec<(std::ffi::OsString, Vec<u8>)>,
}
fn find_jdk(
    home: Option<&Path>,
    search: &[PathBuf],
    fallback: Option<&Path>,
) -> Result<PathBuf, String> {
    let dirs = home
        .into_iter()
        .map(|p| p.join("bin"))
        .chain(search.iter().cloned())
        .chain(fallback.into_iter().map(Path::to_path_buf));
    for dir in dirs {
        if dir.join("java").is_file() && dir.join("javac").is_file() {
            return std::fs::canonicalize(dir).map_err(|e| format!("cannot resolve JDK: {e}"));
        }
    }
    Err(
        "SAML Dev replay requires a JDK with java and javac; set JAVA_HOME or put both on PATH"
            .into(),
    )
}
static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
fn runtime() -> Result<&'static Runtime, String> {
    RUNTIME
        .get_or_init(|| {
            let home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
            let search: Vec<PathBuf> = std::env::var_os("PATH")
                .map(|p| std::env::split_paths(&p).collect())
                .unwrap_or_default();
            let java_home = find_jdk(
                home.as_deref(),
                &search,
                Some(Path::new("/opt/homebrew/opt/openjdk/bin")),
            )?;
            let dir = tempfile::Builder::new()
                .prefix("identitybench-saml-compile-")
                .tempdir()
                .map_err(|e| e.to_string())?;
            let source = dir.path().join("SamlFixture.java");
            std::fs::write(&source, include_str!("SamlFixture.java")).map_err(|e| e.to_string())?;
            let status = Command::new(java_home.join("javac"))
                .env_clear()
                .args(["-d"])
                .arg(dir.path())
                .arg(&source)
                .status()
                .map_err(|e| format!("SAML fixture compiler unavailable: {e}"))?;
            if !status.success() {
                return Err("SAML fixture compilation failed".into());
            }
            let mut classes = Vec::new();
            for entry in std::fs::read_dir(dir.path()).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if entry.path().extension().is_some_and(|ext| ext == "class") {
                    let name = entry.file_name();
                    let bytes = std::fs::read(entry.path()).map_err(|e| e.to_string())?;
                    classes.push((name, bytes));
                }
            }
            classes.sort_by(|a, b| a.0.cmp(&b.0));
            if !classes.iter().any(|(name, _)| name == "SamlFixture.class") {
                return Err("SAML fixture compiler did not produce the main class".into());
            }
            Ok(Runtime {
                java: java_home.join("java"),
                classes,
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}
fn stage_classes(classes: &[(std::ffi::OsString, Vec<u8>)]) -> Result<tempfile::TempDir, String> {
    stage_classes_in(classes, None)
}
fn stage_classes_in(
    classes: &[(std::ffi::OsString, Vec<u8>)],
    parent: Option<&Path>,
) -> Result<tempfile::TempDir, String> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("identitybench-saml-run-");
    let dir = match parent {
        Some(parent) => builder.tempdir_in(parent),
        None => builder.tempdir(),
    }
    .map_err(|e| e.to_string())?;
    for (name, bytes) in classes {
        // Class names come from our compiler, but accept only single path components.
        let path = Path::new(name);
        if path.components().count() != 1
            || !matches!(
                path.components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return Err("invalid SAML class name".into());
        }
        std::fs::write(dir.path().join(path), bytes).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SamlEvidence {
    pub assertion: AuthInput,
    pub valid: bool,
    pub wrong_key_rejected: bool,
    pub tamper_rejected: bool,
    pub wrong_id_rejected: bool,
    pub wrapping_rejected: bool,
    pub dtd_rejected: bool,
    pub not_before: i64,
}
/// Sign and independently verify an enveloped synthetic assertion using a pinned key.
/// With the role transport configured the signing JVM runs with the target role, not the caller.
pub fn public_fixture(template: &AuthInput) -> Result<SamlEvidence, String> {
    #[cfg(unix)]
    if let Some(transport) =
        crate::drivers::transport::DriverTransport::configured().map_err(|e| e.to_string())?
    {
        let evidence = transport
            .saml_fixture(template)
            .map_err(|e| e.to_string())?;
        if evidence.assertion.protocol != Protocol::Saml
            || evidence.assertion.key != template.key
            || evidence.assertion.now != template.now
        {
            return Err("transported SAML fixture does not bind the requested template".into());
        }
        return Ok(evidence);
    }
    public_fixture_local(template)
}
pub(crate) fn public_fixture_local(template: &AuthInput) -> Result<SamlEvidence, String> {
    let subject = template.claims.get("sub").ok_or("missing SAML subject")?;
    let not_before = template.not_before.to_string();
    let expires_at = template.expires_at.to_string();
    let values = [
        &template.issuer,
        &template.audience,
        &template.tenant,
        &template.application,
        &template.namespace,
        subject,
        &not_before,
        &expires_at,
    ];
    if values.iter().any(|s| s.len() > 1024) {
        return Err("SAML fixture field too large".into());
    }
    let runtime = runtime()?;
    let classes = stage_classes(&runtime.classes)?;
    let output = Command::new(&runtime.java)
        .env_clear()
        .arg("-cp")
        .arg(classes.path())
        .arg("SamlFixture")
        .args(values.iter().map(|v| STANDARD.encode(v)))
        .output()
        .map_err(|e| format!("SAML fixture runtime unavailable: {e}"))?;
    if !output.status.success() || output.stdout.len() > 8192 {
        return Err("SAML signature fixture failed".into());
    }
    let text = std::str::from_utf8(&output.stdout).map_err(|_| "SAML output encoding")?;
    let mut lines = text.lines();
    let flags: Vec<_> = lines
        .next()
        .ok_or("missing SAML verification")?
        .split(' ')
        .collect();
    if flags.len() != 6 || flags.iter().any(|v| !["true", "false"].contains(v)) {
        return Err("invalid SAML verification result".into());
    }
    let fields: Vec<String> = lines
        .map(|s| {
            STANDARD
                .decode(s)
                .map_err(|_| "invalid SAML field encoding".to_owned())
                .and_then(|v| {
                    String::from_utf8(v).map_err(|_| "invalid SAML field text".to_owned())
                })
        })
        .collect::<Result<_, _>>()?;
    if fields.len() != 8 {
        return Err("invalid SAML field count".into());
    }
    let not_before = fields[6].parse::<i64>().map_err(|_| "invalid SAML start")?;
    let expires_at = fields[7]
        .parse::<i64>()
        .map_err(|_| "invalid SAML expiry")?;
    let assertion = AuthInput {
        protocol: Protocol::Saml,
        issuer: fields[0].clone(),
        audience: fields[1].clone(),
        claims: BTreeMap::from([("sub".into(), fields[2].clone())]),
        tenant: fields[3].clone(),
        application: fields[4].clone(),
        namespace: fields[5].clone(),
        key: template.key.clone(),
        signature_valid: flags[0] == "true",
        now: template.now,
        not_before,
        expires_at,
        managed_device: template.managed_device,
        mfa: template.mfa,
    };
    Ok(SamlEvidence {
        assertion,
        valid: flags[0] == "true",
        wrong_key_rejected: flags[1] == "true",
        tamper_rejected: flags[2] == "true",
        wrong_id_rejected: flags[3] == "true",
        wrapping_rejected: flags[4] == "true",
        dtd_rejected: flags[5] == "true",
        not_before,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staged_class_directory_is_removed_after_use() {
        let dir = stage_classes(&[("Example.class".into(), vec![1, 2, 3])]).unwrap();
        let path = dir.path().to_owned();
        assert_eq!(
            std::fs::read(path.join("Example.class")).unwrap(),
            [1, 2, 3]
        );
        drop(dir);
        assert!(!path.exists());
        let parent = tempfile::tempdir().unwrap();
        assert!(
            stage_classes_in(
                &[
                    ("ok.class".into(), vec![1]),
                    ("../outside.class".into(), vec![])
                ],
                Some(parent.path())
            )
            .is_err()
        );
        assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 0);
    }
    #[test]
    fn finds_jdk_from_home_path_and_fails_actionably() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("jdk");
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("java"), b"").unwrap();
        std::fs::write(bin.join("javac"), b"").unwrap();
        assert_eq!(
            find_jdk(Some(&home), &[], None).unwrap(),
            bin.canonicalize().unwrap()
        );
        assert_eq!(
            find_jdk(None, std::slice::from_ref(&bin), None).unwrap(),
            bin.canonicalize().unwrap()
        );
        assert!(find_jdk(None, &[], None).unwrap_err().contains("JAVA_HOME"));
    }
}
