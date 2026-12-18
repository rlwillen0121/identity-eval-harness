//! CLI path handling without accessing provider credentials for offline commands.
use std::path::{Path, PathBuf};

use anyhow::Result;

pub fn resolve(root: &Path, value: &Path) -> PathBuf {
    if value.is_absolute() {
        value.to_path_buf()
    } else {
        root.join(value)
    }
}

/// `target` written relative to the directory `base`, both canonicalized, so a record that is
/// published or shared names where it points without naming the host's absolute layout.
/// Resolve it again with `base.join(..)`.
pub fn relative_to(base: &Path, target: &Path) -> Result<String> {
    let base = base.canonicalize()?;
    let target = target.canonicalize()?;
    let common = base
        .components()
        .zip(target.components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut relative = PathBuf::new();
    for _ in base.components().skip(common) {
        relative.push("..");
    }
    for component in target.components().skip(common) {
        relative.push(component);
    }
    let text = relative
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("a recorded path is not UTF-8"))?;
    Ok(if text.is_empty() {
        ".".into()
    } else {
        text.into()
    })
}

pub fn find_root(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path.canonicalize()?);
    }
    let cwd = std::env::current_dir()?;
    for directory in cwd.ancestors() {
        // Installed binaries can use an explicit --root; source builds find the workspace root.
        let manifest = directory.join("Cargo.toml");
        if manifest.is_file()
            && directory.join("crates/ib-v6").is_dir()
            && std::fs::read_to_string(&manifest).is_ok_and(|text| text.contains("[workspace]"))
        {
            return Ok(directory.to_path_buf());
        }
    }
    Ok(cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_keeps_absolute_paths_and_joins_relative_ones() {
        let root = Path::new("/repo");
        assert_eq!(
            resolve(root, Path::new("examples/v6/dev")),
            root.join("examples/v6/dev")
        );
        assert_eq!(resolve(root, Path::new("/abs/out")), Path::new("/abs/out"));
    }

    #[test]
    fn relative_to_names_a_path_from_its_base_without_the_host_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("panels/p1");
        let sibling = dir.path().join("repo/sub");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        assert_eq!(relative_to(&base, &base).unwrap(), ".");
        assert_eq!(relative_to(&base, dir.path()).unwrap(), "../..");
        assert_eq!(relative_to(dir.path(), &base).unwrap(), "panels/p1");
        let relative = relative_to(&base, &sibling).unwrap();
        assert_eq!(relative, "../../repo/sub");
        assert_eq!(
            base.join(&relative).canonicalize().unwrap(),
            sibling.canonicalize().unwrap()
        );
    }

    #[test]
    fn find_root_prefers_explicit_root() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            find_root(Some(dir.path())).unwrap(),
            dir.path().canonicalize().unwrap()
        );
    }
}
