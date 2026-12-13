use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use kratos_process::is_runnable;

const PLATFORM: Option<(&str, &str)> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some(("codex-win32-x64", "x86_64-pc-windows-msvc"))
} else if cfg!(all(windows, target_arch = "aarch64")) {
    Some(("codex-win32-arm64", "aarch64-pc-windows-msvc"))
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    Some(("codex-darwin-x64", "x86_64-apple-darwin"))
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some(("codex-darwin-arm64", "aarch64-apple-darwin"))
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some(("codex-linux-x64", "x86_64-unknown-linux-musl"))
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some(("codex-linux-arm64", "aarch64-unknown-linux-musl"))
} else {
    None
};

const BINARY: &str = if cfg!(windows) { "codex.exe" } else { "codex" };

pub(crate) const INSTALL_COMMAND: &str = "npm install -g @openai/codex";

#[derive(Debug, thiserror::Error)]
pub enum LocateError {
    #[error(
        "Could not find codex on PATH. Install Codex with \"{INSTALL_COMMAND}\" or set CODEX_EXE."
    )]
    NotOnPath,
    #[error(
        "Found the npm launcher {} but not the Codex binary it starts. Reinstall Codex with \"{INSTALL_COMMAND}\" or set CODEX_EXE.",
        .0.display()
    )]
    NoBinaryBehindLauncher(PathBuf),
    #[error("CODEX_EXE names {}, which is not a file", .0.display())]
    NotAFile(PathBuf),
}

pub fn locate_codex(
    codex_exe: Option<&OsStr>,
    path: Option<&OsStr>,
) -> Result<PathBuf, LocateError> {
    if let Some(codex_exe) = codex_exe.filter(|value| !value.is_empty()) {
        let codex_exe = PathBuf::from(codex_exe);
        return if is_runnable(&codex_exe) {
            Ok(codex_exe)
        } else {
            Err(LocateError::NotAFile(codex_exe))
        };
    }
    let found = path
        .into_iter()
        .flat_map(std::env::split_paths)
        .find_map(|folder| on_path(&folder))
        .ok_or(LocateError::NotOnPath)?;
    match found {
        Found::Binary(binary) => Ok(binary),
        Found::Launcher(launcher) => {
            behind_launcher(&launcher).ok_or(LocateError::NoBinaryBehindLauncher(launcher))
        }
    }
}

enum Found {
    Binary(PathBuf),
    Launcher(PathBuf),
}

fn on_path(folder: &Path) -> Option<Found> {
    let binary = folder.join(BINARY);
    if cfg!(windows) {
        if is_runnable(&binary) {
            return Some(Found::Binary(binary));
        }
        let launcher = folder.join("codex.cmd");
        return launcher.is_file().then_some(Found::Launcher(launcher));
    }
    if !is_runnable(&binary) {
        return None;
    }
    let target = std::fs::canonicalize(&binary).unwrap_or_else(|_| binary.clone());
    if target.extension() == Some(OsStr::new("js")) {
        Some(Found::Launcher(target))
    } else {
        Some(Found::Binary(binary))
    }
}

fn behind_launcher(launcher: &Path) -> Option<PathBuf> {
    let (platform_package, target) = PLATFORM?;
    let folder = launcher.parent()?;
    let package = if cfg!(windows) {
        folder.join("node_modules").join("@openai").join("codex")
    } else {
        folder.parent()?.to_path_buf()
    };
    let candidates = [
        package
            .join("node_modules")
            .join("@openai")
            .join(platform_package),
        package.parent()?.join(platform_package),
        package.clone(),
    ];
    candidates
        .iter()
        .map(|root| root.join("vendor").join(target).join("bin").join(BINARY))
        .find(|binary| is_runnable(binary))
}
