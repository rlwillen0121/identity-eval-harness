//! CLI path handling without accessing provider credentials for offline commands.
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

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

fn canonicalize_available(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                Ok(canonicalize_available(parent)?.join(name))
            } else {
                Err(error.into())
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Run artifacts must never replace a sealed input, including through directory aliases.
/// Check before provider construction or writes so an invalid target cannot incur spend.
pub fn ensure_output_separate(output: &Path, dataset: &Path) -> Result<()> {
    let source = dataset.canonicalize()?;
    let target = canonicalize_available(output)?;
    if target.starts_with(&source)
        || source.starts_with(&target)
        || target.join("SEAL.json").try_exists()?
    {
        bail!("run output overlaps a sealed dataset; choose a separate output directory");
    }
    Ok(())
}

/// An extra-reliability run must occupy its own directory and must not contain or be contained by
/// the base run directory, so the base's artifacts cannot be replaced or shadowed.
pub fn ensure_output_separate_from_run(output: &Path, base_run: &Path) -> Result<()> {
    let source = base_run.canonicalize()?;
    let target = canonicalize_available(output)?;
    if target.starts_with(&source) || source.starts_with(&target) {
        bail!(
            "reliability extension output overlaps its base run; choose a separate output directory"
        );
    }
    Ok(())
}

/// Private suites are never committed (`SPEC-v5.2` §2.2): refuse any output inside the repository,
/// including through directory aliases.
pub fn ensure_outside_repository(output: &Path, root: &Path) -> Result<()> {
    let repo = root.canonicalize()?;
    let target = canonicalize_available(output)?;
    if target.starts_with(&repo) {
        bail!(
            "private suites are never written inside the repository; choose an output directory outside {}",
            repo.display()
        );
    }
    Ok(())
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
            && directory.join("crates/ib-v52-generator").is_dir()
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
            resolve(root, Path::new("datasets/v53/v53_dev")),
            root.join("datasets/v53/v53_dev")
        );
        assert_eq!(resolve(root, Path::new("/abs/out")), Path::new("/abs/out"));
    }

    #[test]
    fn output_may_not_overlap_or_alias_a_sealed_dataset() {
        let dir = tempfile::tempdir().unwrap();
        let dataset = dir.path().join("datasets/v52/v52_dev");
        std::fs::create_dir_all(&dataset).unwrap();
        std::fs::write(dataset.join("SEAL.json"), b"{}").unwrap();

        assert!(ensure_output_separate(&dir.path().join("runs/new"), &dataset).is_ok());
        assert!(ensure_output_separate(&dataset, &dataset).is_err());
        assert!(ensure_output_separate(&dataset.join("nested"), &dataset).is_err());
        assert!(ensure_output_separate(&dir.path().join("datasets"), &dataset).is_err());

        let other_sealed = dir.path().join("other");
        std::fs::create_dir(&other_sealed).unwrap();
        std::fs::write(other_sealed.join("SEAL.json"), b"{}").unwrap();
        assert!(ensure_output_separate(&other_sealed, &dataset).is_err());

        #[cfg(unix)]
        {
            let alias = dir.path().join("dataset-alias");
            std::os::unix::fs::symlink(&dataset, &alias).unwrap();
            assert!(ensure_output_separate(&alias.join("run"), &dataset).is_err());
        }
    }

    #[test]
    fn reliability_extension_output_must_be_separate_from_its_base_run() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("runs/base");
        std::fs::create_dir_all(&base).unwrap();

        assert!(ensure_output_separate_from_run(&dir.path().join("runs/extension"), &base).is_ok());
        assert!(ensure_output_separate_from_run(&base, &base).is_err());
        assert!(ensure_output_separate_from_run(&base.join("nested"), &base).is_err());
        assert!(ensure_output_separate_from_run(&dir.path().join("runs"), &base).is_err());

        #[cfg(unix)]
        {
            let alias = dir.path().join("base-alias");
            std::os::unix::fs::symlink(&base, &alias).unwrap();
            assert!(ensure_output_separate_from_run(&alias.join("extension"), &base).is_err());
        }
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
