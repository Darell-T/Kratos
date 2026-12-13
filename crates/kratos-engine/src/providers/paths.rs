use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtectedFolders {
    kratos_home: PathBuf,
    read_only: Vec<PathBuf>,
    home: Option<PathBuf>,
}

const CREDENTIAL_FOLDERS: [&str; 4] = [".ssh", ".gnupg", ".aws", ".config/gh"];

impl ProtectedFolders {
    pub fn new(kratos_home: PathBuf, codex_home: Option<PathBuf>, home: Option<PathBuf>) -> Self {
        let mut read_only: Vec<PathBuf> = codex_home.into_iter().collect();
        if let Some(home) = &home {
            read_only.push(home.join(".claude"));
            read_only.extend(CREDENTIAL_FOLDERS.iter().map(|folder| home.join(folder)));
        }
        ProtectedFolders {
            kratos_home,
            read_only,
            home,
        }
    }

    pub(crate) fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    pub fn kratos_home(&self) -> &Path {
        &self.kratos_home
    }

    pub(crate) fn containing(&self, path: &Path) -> io::Result<Option<&Path>> {
        let path = resolve_destination(path)?;
        for folder in std::iter::once(&self.kratos_home).chain(&self.read_only) {
            if is_within(&path, &resolve_destination(folder)?) {
                return Ok(Some(folder));
            }
        }
        Ok(None)
    }

    pub(crate) fn overlaps(&self, path: &Path) -> io::Result<bool> {
        let path = resolve_destination(path)?;
        for folder in std::iter::once(&self.kratos_home).chain(&self.read_only) {
            let folder = resolve_destination(folder)?;
            if is_within(&path, &folder) || is_within(&folder, &path) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(crate) fn temp_folder() -> PathBuf {
    std::env::temp_dir()
}

pub(crate) fn sandbox_may_write(path: &Path, folder: &Path) -> io::Result<bool> {
    let path = resolve_destination(path)?;
    for root in [folder, &temp_folder()] {
        let root = resolve_destination(root)?;
        let inside = if cfg!(windows) {
            is_within(&path, &root)
        } else {
            path.starts_with(&root)
        };
        if inside {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn toml_key(path: &Path) -> String {
    let mut key = String::from("\"");
    for character in path.to_string_lossy().chars() {
        match character {
            '"' => key.push_str("\\\""),
            '\\' => key.push_str("\\\\"),
            character if character.is_control() => {
                key.push_str(&format!("\\u{:04X}", u32::from(character)));
            }
            character => key.push(character),
        }
    }
    key.push('"');
    key
}

#[cfg(windows)]
fn reject_remote_prefix(path: &Path) -> io::Result<()> {
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && matches!(
            prefix.kind(),
            std::path::Prefix::UNC(..)
                | std::path::Prefix::VerbatimUNC(..)
                | std::path::Prefix::DeviceNS(..)
                | std::path::Prefix::Verbatim(..)
        )
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "a remote or device patch path needs user review",
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn reject_remote_prefix(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn check_unresolved_part(part: &OsStr, suffix_empty: bool) -> io::Result<()> {
    let name = part.as_encoded_bytes();
    let invalid_folder =
        !suffix_empty && (!name.is_ascii() || matches!(name.last(), Some(b'.' | b' ')));
    if name.contains(&b':') || invalid_folder {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "an unresolved patch name may have a filesystem alias",
        ));
    }
    Ok(())
}

pub(crate) fn resolve_destination(path: &Path) -> io::Result<PathBuf> {
    reject_remote_prefix(path)?;
    let mut ancestor = path.to_path_buf();
    let mut suffix = Vec::new();
    loop {
        match std::fs::canonicalize(&ancestor) {
            Ok(mut resolved) => {
                resolved.extend(suffix.iter().rev());
                return Ok(resolved);
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && std::fs::symlink_metadata(&ancestor).is_err() =>
            {
                let Some(Component::Normal(part)) = ancestor.components().next_back() else {
                    return Err(error);
                };
                check_unresolved_part(part, suffix.is_empty())?;
                suffix.push(part.to_os_string());
                ancestor.pop();
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_within(path: &Path, folder: &Path) -> bool {
    let lower = |path: &Path| path.to_string_lossy().to_lowercase().replace('/', "\\");
    let (path, folder) = (lower(path), lower(folder));
    let folder = folder.trim_end_matches('\\');
    path == folder || path.starts_with(&format!("{folder}\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn network_patch_paths_are_refused_before_filesystem_resolution() {
        let error = resolve_destination(Path::new(r"\\untrusted.invalid\share\file")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }

    #[test]
    fn a_path_that_climbs_back_into_a_protected_folder_is_still_inside_it() {
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap();
        std::fs::create_dir(home.join("work")).unwrap();
        let folders = ProtectedFolders::new(home.join(".kratos"), None, Some(home.clone()));

        let climbing = home.join("work").join("..").join(".ssh").join("config");
        let lookalike = home.join(".sshkeys").join("config");

        assert_eq!(
            folders.containing(&climbing).unwrap(),
            Some(home.join(".ssh").as_path())
        );
        assert_eq!(folders.containing(&lookalike).unwrap(), None);
        assert_eq!(
            folders
                .containing(&home.join(".kratos").join("client-token"))
                .unwrap(),
            Some(home.join(".kratos").as_path())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_differs_only_in_case_is_not_the_sandbox_scope() {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        std::fs::create_dir_all(&target).unwrap();
        let root = tempfile::Builder::new()
            .prefix("sandbox-case-")
            .tempdir_in(target)
            .unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        assert!(
            !base.starts_with(std::fs::canonicalize(temp_folder()).unwrap()),
            "the fixture must be outside the temp folder"
        );
        let (folder, other) = (base.join("proj"), base.join("PROJ"));
        std::fs::create_dir(&folder).unwrap();
        if other.exists() {
            return;
        }
        std::fs::create_dir(&other).unwrap();

        assert!(sandbox_may_write(&folder.join("a.txt"), &folder).unwrap());
        assert!(!sandbox_may_write(&other.join("a.txt"), &folder).unwrap());
    }

    #[test]
    fn a_windows_path_becomes_an_escaped_toml_key() {
        assert_eq!(
            toml_key(Path::new("C:\\Users\\a \"b\"")),
            "\"C:\\\\Users\\\\a \\\"b\\\"\""
        );
    }
}
