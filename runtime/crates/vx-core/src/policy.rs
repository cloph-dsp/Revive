//! Rule #1, enforced at runtime: game-derived data never lands in the repo.
//!
//! Everything ReVIve produces from the user's files (converted assets,
//! prepared images, shader caches, crash dumps) is as much "from the game"
//! as the files themselves. Every tool that writes such output must call
//! [`ensure_outside_repo`] on the destination first.

use std::path::{Component, Path, PathBuf};

/// Marker file at the root of the source tree.
pub const ROOT_MARKER: &str = ".vx-root";

/// The source tree this binary was compiled from: development builds only.
/// A release build does not carry the builder's folder (it would name the
/// builder's machine); the [`ROOT_MARKER`] check covers its tree as well.
fn compiled_workspace_root() -> Option<PathBuf> {
    // crates/vx-core -> workspace root
    #[cfg(debug_assertions)]
    return Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."));
    #[cfg(not(debug_assertions))]
    None
}

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error(
        "refusing to use {path} for game-derived data: it is inside the ReVIve source tree \
         ({root}). Keep game files, caches and outputs outside the repository"
    )]
    InsideRepo { path: PathBuf, root: PathBuf },
    #[error("cannot resolve {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Returns `Ok` only if `path` is outside every ReVIve source tree.
///
/// `path` does not have to exist yet. Two checks are made:
/// 1. it is not below the source tree this binary was built from;
/// 2. none of its ancestors contains the [`ROOT_MARKER`] file (catches
///    other clones/copies of the repository).
pub fn ensure_outside_repo(path: &Path) -> Result<(), PolicyError> {
    let resolved = resolve(path)?;

    if let Some(Ok(root)) = compiled_workspace_root().map(std::fs::canonicalize)
        && root.join(ROOT_MARKER).is_file()
        && resolved.starts_with(&root)
    {
        return Err(PolicyError::InsideRepo {
            path: path.to_path_buf(),
            root,
        });
    }

    for ancestor in resolved.ancestors() {
        if ancestor.join(ROOT_MARKER).is_file() {
            return Err(PolicyError::InsideRepo {
                path: path.to_path_buf(),
                root: ancestor.to_path_buf(),
            });
        }
    }
    Ok(())
}

/// Canonicalizes the longest existing prefix of `path` and re-appends the
/// rest, so that paths which do not exist yet can still be compared.
fn resolve(path: &Path) -> Result<PathBuf, PolicyError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| PolicyError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .join(path)
    };

    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(canon) => {
                let mut out = canon;
                for component in rest.iter().rev() {
                    out.push(component);
                }
                return Ok(normalize(&out));
            }
            Err(source) => match (existing.parent(), existing.file_name()) {
                (Some(parent), Some(name)) => {
                    rest.push(name.to_os_string());
                    existing = parent;
                }
                _ => {
                    return Err(PolicyError::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            },
        }
    }
}

/// Removes `.` and resolves `..` lexically (only used on the non-existing tail).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("vx-policy-test-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn normalize_drops_current_and_resolves_parent_components_lexically() {
        assert_eq!(normalize(Path::new("a/./b/../c")), Path::new("a").join("c"));
        assert_eq!(normalize(Path::new("a/b/../../c")), PathBuf::from("c"));
        assert_eq!(normalize(Path::new("a/..")), PathBuf::new());
        let abs = std::env::temp_dir().join("vx-policy").join("a").join("..");
        assert_eq!(normalize(&abs), std::env::temp_dir().join("vx-policy"));
    }

    #[test]
    fn resolve_canonicalizes_the_existing_prefix_and_reappends_the_missing_tail() {
        let tmp = TempDir::new("resolve");
        let real = tmp.0.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let missing = real.join("missing").join("deeper");
        let resolved = resolve(&missing).unwrap();
        let canonical_real = std::fs::canonicalize(&real).unwrap();
        assert_eq!(resolved, canonical_real.join("missing").join("deeper"));
        let existing = resolve(&real).unwrap();
        assert_eq!(existing, canonical_real);
    }

    #[test]
    fn paths_without_any_marker_are_allowed_outside_the_repository() {
        let tmp = TempDir::new("outside");
        let outside = tmp.0.join("output").join("nested");
        assert!(ensure_outside_repo(&outside).is_ok());
        assert!(ensure_outside_repo(&tmp.0).is_ok());
    }

    #[test]
    fn an_ancestor_marker_rejects_existing_and_not_yet_created_paths() {
        let tmp = TempDir::new("marked");
        let marker = tmp.0.join(ROOT_MARKER);
        std::fs::write(&marker, b"").unwrap();
        let sub = tmp.0.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let canonical_root = std::fs::canonicalize(&tmp.0).unwrap();

        for path in [tmp.0.clone(), sub.clone(), sub.join("new").join("deep")] {
            match ensure_outside_repo(&path) {
                Err(PolicyError::InsideRepo { path: got, root }) => {
                    assert_eq!(got, path);
                    assert_eq!(root, canonical_root);
                }
                other => panic!("expected InsideRepo for {path:?}, got {other:?}"),
            }
        }

        let sibling = TempDir::new("sibling");
        let sibling_sub = sibling.0.join("sub");
        std::fs::create_dir_all(&sibling_sub).unwrap();
        assert!(ensure_outside_repo(&sibling_sub).is_ok());
    }

    #[test]
    fn the_crate_source_directory_is_rejected() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        match ensure_outside_repo(manifest) {
            Err(PolicyError::InsideRepo { path, root }) => {
                assert_eq!(path, manifest);
                assert!(root.join(ROOT_MARKER).is_file());
            }
            other => panic!("expected InsideRepo for the source tree, got {other:?}"),
        }
    }
}
