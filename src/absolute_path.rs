use std::{
    collections::VecDeque,
    env,
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
};

/// How the last path component is treated once the whole path has been
/// resolved inside the sandbox.
///
/// Every component, intermediate symlinks included, is resolved and the
/// resolved path is checked before this policy applies. The policy exists
/// because the kernel does not dereference a final symlink for rename and
/// unlink; resolving it there would move or remove the link's target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FinalSymlink {
    /// Follow a final symlink, as opening or stat-ing a path does.
    Follow,
    /// Leave a final symlink in place, as rename and unlink do.
    DontFollow,
}

/// This trait extends `Path` and `PathBuf` to provide a method to convert a relative path to an absolute path.
pub trait AbsolutePathExt {
    /// Converts a relative path to an absolute path.
    fn as_absolute(&self) -> std::result::Result<PathBuf, std::io::Error>;

    /// Converts a relative path to an absolute path and checks if it is sandboxed within a given directory.
    ///
    /// The path is resolved the way the kernel resolves it: existing components
    /// are canonicalized, symlinks are followed when their target stays inside
    /// `sandbox`, and `..` applies after symlink expansion. A path that
    /// resolves outside `sandbox` is rejected.
    fn as_sandboxed_absolute(
        &self,
        sandbox: &Path,
        final_symlink: FinalSymlink,
    ) -> std::result::Result<PathBuf, std::io::Error>;
}

impl AbsolutePathExt for PathBuf {
    fn as_absolute(&self) -> std::result::Result<PathBuf, std::io::Error> {
        if self.is_absolute() {
            return Ok(self.clone());
        }

        let cwd = env::current_dir()?;
        Ok(canonicalize_path(&cwd.join(self)))
    }

    fn as_sandboxed_absolute(
        &self,
        sandbox: &Path,
        final_symlink: FinalSymlink,
    ) -> std::result::Result<PathBuf, std::io::Error> {
        let sandbox = fs::canonicalize(sandbox)?;

        let candidate = if self.is_relative() {
            sandbox.join(self)
        } else {
            self.clone()
        };

        let resolved = match final_symlink {
            FinalSymlink::Follow => resolve_within(&candidate)?,
            FinalSymlink::DontFollow => match (candidate.parent(), candidate.file_name()) {
                (Some(parent), Some(name)) => resolve_within(parent)?.join(name),
                _ => resolve_within(&candidate)?,
            },
        };

        if !resolved.starts_with(&sandbox) {
            return Err(std::io::Error::other("Path cannot escape the sandbox"));
        }
        Ok(resolved)
    }
}

impl AbsolutePathExt for std::path::Path {
    fn as_absolute(&self) -> std::result::Result<PathBuf, std::io::Error> {
        PathBuf::from(self).as_absolute()
    }

    fn as_sandboxed_absolute(
        &self,
        sandbox: &Path,
        final_symlink: FinalSymlink,
    ) -> std::result::Result<PathBuf, std::io::Error> {
        PathBuf::from(self).as_sandboxed_absolute(sandbox, final_symlink)
    }
}

/// Symlink expansion limit, matching Linux `MAXSYMLINKS`.
const MAX_SYMLINK_EXPANSIONS: u8 = 40;

#[derive(Debug)]
enum PendingComponent {
    Prefix(OsString),
    RootDir,
    Normal(OsString),
    ParentDir,
}

fn pending_components(path: &Path) -> VecDeque<PendingComponent> {
    path.components()
        .filter_map(|component| match component {
            Component::Prefix(prefix) => {
                Some(PendingComponent::Prefix(prefix.as_os_str().to_owned()))
            }
            Component::RootDir => Some(PendingComponent::RootDir),
            Component::Normal(name) => Some(PendingComponent::Normal(name.to_owned())),
            Component::ParentDir => Some(PendingComponent::ParentDir),
            Component::CurDir => None,
        })
        .collect()
}

/// Resolves `candidate` the way the kernel would, so `..` applies after
/// symlink expansion and every existing component is canonicalized.
///
/// A component that `canonicalize` cannot resolve is inspected with
/// `symlink_metadata`: a dangling symlink is still followed with `read_link`,
/// while a genuinely missing component ends resolution. The dangling case is
/// why canonicalizing only the longest existing prefix is not enough.
fn resolve_within(candidate: &Path) -> io::Result<PathBuf> {
    let mut resolved = PathBuf::new();
    let mut pending = pending_components(candidate);
    let mut symlink_expansions = 0u8;

    while let Some(component) = pending.pop_front() {
        match component {
            PendingComponent::Prefix(prefix) => resolved.push(Path::new(&prefix)),
            PendingComponent::RootDir => resolved.push(Component::RootDir),
            PendingComponent::ParentDir => {
                resolved.pop();
            }
            PendingComponent::Normal(name) => {
                let next = resolved.join(&name);
                match fs::canonicalize(&next) {
                    Ok(real) => resolved = real,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        match fs::symlink_metadata(&next) {
                            Ok(metadata) if metadata.file_type().is_symlink() => {
                                symlink_expansions += 1;
                                if symlink_expansions > MAX_SYMLINK_EXPANSIONS {
                                    return Err(io::Error::other(
                                        "too many levels of symbolic links",
                                    ));
                                }
                                let target = fs::read_link(&next)?;
                                if target.is_absolute() {
                                    resolved.clear();
                                }
                                pending = pending_components(&target)
                                    .into_iter()
                                    .chain(pending)
                                    .collect();
                            }
                            Ok(_) => append_remaining(&mut resolved, &name, pending.drain(..)),
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                append_remaining(&mut resolved, &name, pending.drain(..))
                            }
                            Err(error) => return Err(error),
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    Ok(resolved)
}

/// Appends the part of a path that does not exist: nothing below a missing
/// component can be a symlink, so the rest is folded without filesystem access.
fn append_remaining(
    resolved: &mut PathBuf,
    name: &OsString,
    remaining: impl Iterator<Item = PendingComponent>,
) {
    resolved.push(Path::new(name));
    for component in remaining {
        match component {
            PendingComponent::Prefix(prefix) => resolved.push(Path::new(&prefix)),
            PendingComponent::RootDir => resolved.push(Component::RootDir),
            PendingComponent::Normal(name) => resolved.push(Path::new(&name)),
            PendingComponent::ParentDir => {
                resolved.pop();
            }
        }
    }
}

/// Canonicalizes a path without requiring the files and folders to exist.
fn canonicalize_path(path: &Path) -> PathBuf {
    let components = path.components().peekable();
    let mut result = PathBuf::new();

    for component in components {
        match component {
            Component::RootDir => {
                result.push(component);
            }
            Component::CurDir => {
                // Skip current directory components
            }
            Component::ParentDir => {
                // Pop the last component if it's not a root directory
                if result.components().next_back() != Some(Component::RootDir) {
                    result.pop();
                }
            }
            Component::Normal(_) => {
                result.push(component);
            }
            Component::Prefix(prefix) => match prefix.kind() {
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_) => {
                    result.push(prefix.as_os_str());
                }
                _ => {
                    // Skip other types of prefixes
                }
            },
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn test_non_existing_path() {
        #[cfg(target_family = "unix")]
        let relative_path = PathBuf::from("/non-existing-path");
        #[cfg(target_family = "windows")]
        let relative_path = PathBuf::from("D:\\non-existing-path");
        let absolute_path = relative_path.as_absolute().unwrap();
        assert!(absolute_path.is_absolute());
        assert_eq!(absolute_path, relative_path);
    }

    #[test]
    fn test_relative_path_to_absolute() {
        let cwd = env::current_dir().expect("Failed to get current working directory");

        // Test with a relative path
        let relative_path = PathBuf::from("src/main.rs");
        let absolute_path = relative_path.as_absolute().unwrap();
        assert!(absolute_path.is_absolute());
        assert!(absolute_path.starts_with(&cwd));
    }

    #[test]
    fn test_absolute_path_remains_unchanged() {
        let cwd = env::current_dir().expect("Failed to get current working directory");

        // Test with an absolute path
        let absolute_path_input = cwd.join("src/main.rs");
        let absolute_path_output = absolute_path_input.as_absolute().unwrap();
        assert_eq!(absolute_path_input, absolute_path_output);
    }

    #[test]
    fn test_complex_relative_path_to_absolute() {
        let cwd = env::current_dir().expect("Failed to get current working directory");

        // Test with a path containing `.` and `..`
        let complex_relative_path = PathBuf::from("src/./../src/main.rs");
        let complex_absolute_path = complex_relative_path.as_absolute().unwrap();
        assert!(complex_absolute_path.is_absolute());
        assert!(complex_absolute_path.starts_with(&cwd));
        assert!(complex_absolute_path.ends_with("src/main.rs"));
    }

    #[test]
    fn test_empty_path() {
        let cwd = env::current_dir().expect("Failed to get current working directory");

        // Test with an empty path
        let empty_path = PathBuf::new();
        let absolute_path = empty_path.as_absolute().unwrap();
        assert_eq!(absolute_path, cwd);
    }

    #[test]
    fn test_root_path() {
        // Test with the root path
        #[cfg(target_family = "unix")]
        let root_path = PathBuf::from("/");
        #[cfg(target_family = "windows")]
        let root_path = PathBuf::from("D:\\");

        let absolute_path = root_path.as_absolute().unwrap();
        assert_eq!(absolute_path, root_path);
    }

    #[test]
    fn test_dot_path() {
        let cwd = env::current_dir().expect("Failed to get current working directory");

        // Test with a single dot path
        let dot_path = PathBuf::from(".");
        let absolute_path = dot_path.as_absolute().unwrap();
        assert_eq!(absolute_path, cwd);
    }

    #[test]
    fn test_dot_dot_path() {
        let cwd = env::current_dir().expect("Failed to get current working directory");
        let parent_dir = cwd.parent().expect("Failed to get parent directory");

        // Test with a double dot path
        let dot_dot_path = PathBuf::from("..");
        let absolute_path = dot_dot_path.as_absolute().unwrap();
        assert_eq!(absolute_path, parent_dir);
    }

    #[test]
    fn test_multiple_consecutive_slashes() {
        let cwd = env::current_dir().expect("Failed to get current working directory");
        let multiple_slashes_path = PathBuf::from("src//main.rs");
        let absolute_path = multiple_slashes_path.as_absolute().unwrap();
        assert!(absolute_path.is_absolute());
        assert!(absolute_path.starts_with(&cwd));
        assert!(absolute_path.ends_with("src/main.rs"));
    }

    fn canonical_sandbox(sandbox: &tempfile::TempDir) -> PathBuf {
        fs::canonicalize(sandbox.path()).unwrap()
    }

    #[test]
    fn test_path_within_sandbox() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let relative_path = PathBuf::from("file.txt");
        let absolute_path = relative_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
        assert!(absolute_path.is_absolute());
        assert!(absolute_path.starts_with(canonical_sandbox(&sandbox)));
        assert!(absolute_path.ends_with("file.txt"));
    }

    #[test]
    #[should_panic(expected = "Path cannot escape the sandbox")]
    fn test_path_outside_sandbox() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let outside_path = sandbox.path().parent().unwrap().join("outside/file.txt");
        outside_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
    }

    #[test]
    #[should_panic(expected = "Path cannot escape the sandbox")]
    fn test_path_with_dot_dot_to_escape_sandbox() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let relative_path = PathBuf::from("../file.txt");
        relative_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
    }

    #[test]
    fn test_empty_path_in_sandbox() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let empty_path = PathBuf::new();
        let absolute_path = empty_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
        assert_eq!(absolute_path, canonical_sandbox(&sandbox));
    }

    #[test]
    fn test_root_path_in_sandbox() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let result = PathBuf::from("/").as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow);
        assert!(result.is_err());
    }

    #[test]
    fn test_multiple_consecutive_slashes_in_sandbox() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let absolute_path = PathBuf::from("src//main.rs")
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
        assert!(absolute_path.is_absolute());
        assert!(absolute_path.starts_with(canonical_sandbox(&sandbox)));
        assert!(absolute_path.ends_with("src/main.rs"));
    }

    #[test]
    #[should_panic(expected = "Path cannot escape the sandbox")]
    fn test_path_with_multiple_dot_dot_to_escape_sandbox() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let relative_path = PathBuf::from("///../../../....//");
        relative_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
    }

    #[test]
    #[should_panic(expected = "Path cannot escape the sandbox")]
    fn test_path_with_nested_dot_dot_to_escape_sandbox() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let relative_path = PathBuf::from("nested/../../../../file.txt");
        relative_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
    }

    #[test]
    #[should_panic(expected = "Path cannot escape the sandbox")]
    fn test_path_with_mixed_dots_and_slashes() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let relative_path = PathBuf::from("./././.././../file.txt");
        relative_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
    }

    #[test]
    fn test_path_with_trailing_slashes() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let relative_path = PathBuf::from("file.txt///");
        let absolute_path = relative_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
        assert!(absolute_path.is_absolute());
        assert!(absolute_path.starts_with(canonical_sandbox(&sandbox)));
        assert!(absolute_path.ends_with("file.txt"));
    }

    #[test]
    #[should_panic(expected = "Path cannot escape the sandbox")]
    fn test_path_with_leading_slashes() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let some_malicious_path = PathBuf::from("///file.txt");
        some_malicious_path
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
    }

    #[test]
    fn test_verbatim_disk_path_canonicalization() {
        // Verbatim disks should not be stripped during canonicalization
        let root_path = PathBuf::from(r"\\?\D:\path");

        assert_eq!(root_path, canonicalize_path(&root_path));
    }

    #[test]
    fn test_missing_file_inside_sandbox_resolves_inside() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let absolute_path = PathBuf::from("new.txt")
            .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
            .unwrap();
        assert_eq!(absolute_path, canonical_sandbox(&sandbox).join("new.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn test_sandbox_reached_through_symlink() {
        let root = tempfile::TempDir::new().unwrap();
        let real = root.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("file.txt"), "content").unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();

        let absolute_path = PathBuf::from("file.txt")
            .as_sandboxed_absolute(&alias, FinalSymlink::Follow)
            .unwrap();
        assert_eq!(
            absolute_path,
            fs::canonicalize(real.join("file.txt")).unwrap()
        );
    }

    #[cfg(unix)]
    mod symlinks {
        use super::*;
        use std::os::unix::fs::symlink;

        #[test]
        fn test_follows_symlink_inside_sandbox() {
            let sandbox = tempfile::TempDir::new().unwrap();
            fs::write(sandbox.path().join("real.txt"), "real").unwrap();
            symlink("real.txt", sandbox.path().join("link")).unwrap();

            let resolved = PathBuf::from("link")
                .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
                .unwrap();
            assert_eq!(
                resolved,
                fs::canonicalize(sandbox.path().join("real.txt")).unwrap()
            );
        }

        #[test]
        fn test_rejects_symlink_outside_sandbox() {
            let sandbox = tempfile::TempDir::new().unwrap();
            let outside = tempfile::TempDir::new().unwrap();
            fs::write(outside.path().join("victim.txt"), "victim").unwrap();
            symlink(
                outside.path().join("victim.txt"),
                sandbox.path().join("escape"),
            )
            .unwrap();

            let result =
                PathBuf::from("escape").as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow);
            assert!(result.is_err());
        }

        #[test]
        fn test_rejects_file_below_symlinked_directory_outside() {
            let sandbox = tempfile::TempDir::new().unwrap();
            let outside = tempfile::TempDir::new().unwrap();
            fs::write(outside.path().join("config"), "victim").unwrap();
            symlink(outside.path(), sandbox.path().join("git-link")).unwrap();

            let result = PathBuf::from("git-link/config")
                .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow);
            assert!(result.is_err());
        }

        #[test]
        fn test_rejects_dangling_symlink_outside_sandbox() {
            let sandbox = tempfile::TempDir::new().unwrap();
            let outside = tempfile::TempDir::new().unwrap();
            symlink(
                outside.path().join("missing.txt"),
                sandbox.path().join("escape"),
            )
            .unwrap();

            let result =
                PathBuf::from("escape").as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow);
            assert!(result.is_err());
        }

        #[test]
        fn test_follows_absolute_symlink_target_inside_sandbox() {
            let sandbox = tempfile::TempDir::new().unwrap();
            fs::write(sandbox.path().join("real.txt"), "real").unwrap();
            symlink(sandbox.path().join("real.txt"), sandbox.path().join("link")).unwrap();

            let resolved = PathBuf::from("link")
                .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
                .unwrap();
            assert_eq!(
                resolved,
                fs::canonicalize(sandbox.path().join("real.txt")).unwrap()
            );
        }

        #[test]
        fn test_keep_does_not_follow_final_symlink() {
            let sandbox = tempfile::TempDir::new().unwrap();
            let outside = tempfile::TempDir::new().unwrap();
            fs::write(outside.path().join("victim.txt"), "victim").unwrap();
            symlink(
                outside.path().join("victim.txt"),
                sandbox.path().join("escape"),
            )
            .unwrap();

            let resolved = PathBuf::from("escape")
                .as_sandboxed_absolute(sandbox.path(), FinalSymlink::DontFollow)
                .unwrap();
            assert_eq!(resolved, canonical_sandbox(&sandbox).join("escape"));
        }

        #[test]
        fn test_keep_rejects_symlinked_parent_outside() {
            let sandbox = tempfile::TempDir::new().unwrap();
            let outside = tempfile::TempDir::new().unwrap();
            fs::write(outside.path().join("victim.txt"), "victim").unwrap();
            symlink(outside.path(), sandbox.path().join("dir-link")).unwrap();

            let result = PathBuf::from("dir-link/victim.txt")
                .as_sandboxed_absolute(sandbox.path(), FinalSymlink::DontFollow);
            assert!(result.is_err());
        }

        #[test]
        fn test_rejects_dot_dot_after_symlink_escape() {
            let root = tempfile::TempDir::new().unwrap();
            let sandbox = root.path().join("tpl");
            let inside = sandbox.join("sub");
            let sibling = root.path().join("tpl2");
            fs::create_dir_all(&inside).unwrap();
            fs::create_dir(&sibling).unwrap();
            fs::write(root.path().join("outside.txt"), "outside").unwrap();
            symlink(&sibling, inside.join("out")).unwrap();

            let result = PathBuf::from("sub/out/../outside.txt")
                .as_sandboxed_absolute(&sandbox, FinalSymlink::Follow);
            assert!(result.is_err());
        }

        #[test]
        fn test_allows_dot_dot_after_symlink_inside_sandbox() {
            let sandbox = tempfile::TempDir::new().unwrap();
            fs::create_dir(sandbox.path().join("sub")).unwrap();
            fs::write(sandbox.path().join("file.txt"), "content").unwrap();
            symlink("sub", sandbox.path().join("link")).unwrap();

            let resolved = PathBuf::from("link/../file.txt")
                .as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow)
                .unwrap();
            assert_eq!(
                resolved,
                fs::canonicalize(sandbox.path().join("file.txt")).unwrap()
            );
        }

        #[test]
        fn test_rejects_symlink_loop() {
            let sandbox = tempfile::TempDir::new().unwrap();
            symlink("b", sandbox.path().join("a")).unwrap();
            symlink("a", sandbox.path().join("b")).unwrap();

            let result =
                PathBuf::from("a").as_sandboxed_absolute(sandbox.path(), FinalSymlink::Follow);
            assert!(result.is_err());
        }

        #[test]
        fn test_keep_empty_path_resolves_to_sandbox() {
            let sandbox = tempfile::TempDir::new().unwrap();
            let resolved = PathBuf::new()
                .as_sandboxed_absolute(sandbox.path(), FinalSymlink::DontFollow)
                .unwrap();
            assert_eq!(resolved, canonical_sandbox(&sandbox));
        }
    }
}
