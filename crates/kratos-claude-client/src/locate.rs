use std::ffi::OsStr;
use std::path::PathBuf;

use kratos_process::is_runnable;

pub fn locate_claude(
    claude_exe: Option<&OsStr>,
    path: Option<&OsStr>,
) -> Result<PathBuf, LocateError> {
    if let Some(value) = claude_exe.filter(|value| !value.is_empty()) {
        return locate_override(PathBuf::from(value));
    }
    let searched: Vec<PathBuf> = path.into_iter().flat_map(std::env::split_paths).collect();
    for folder in &searched {
        let candidate = folder.join(if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        });
        if is_runnable(&candidate) {
            return Ok(candidate);
        }
        if cfg!(windows) {
            let launcher = folder.join("claude.cmd");
            if launcher.is_file() {
                return Err(LocateError::Launcher(launcher));
            }
        }
    }
    Err(LocateError::NotOnPath { searched })
}

fn locate_override(path: PathBuf) -> Result<PathBuf, LocateError> {
    let is_script = cfg!(windows)
        && path.extension().is_some_and(|extension| {
            ["cmd", "bat", "ps1"]
                .iter()
                .any(|script| extension.eq_ignore_ascii_case(script))
        });
    if is_script {
        return Err(LocateError::Launcher(path));
    }
    is_runnable(&path)
        .then_some(path.clone())
        .ok_or(LocateError::InvalidOverride(path))
}

#[derive(Debug, thiserror::Error)]
pub enum LocateError {
    #[error("CLAUDE_EXE names {}, which is not a runnable file", .0.display())]
    InvalidOverride(PathBuf),
    #[error("found npm launcher {}; install the native Claude CLI or set CLAUDE_EXE to its executable", .0.display())]
    Launcher(PathBuf),
    #[error("cannot find claude on PATH; searched {}; install the native Claude CLI or set CLAUDE_EXE", searched.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join("; "))]
    NotOnPath { searched: Vec<PathBuf> },
}
