use std::{
    env,
    ffi::OsStr,
    fmt, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommandError {
    Missing(&'static str),
    Failed(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(program) => write!(f, "{program} isn't installed or isn't on your PATH"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for CommandError {}

pub(crate) fn run(
    program: &'static str,
    directory: &Path,
    args: &[&str],
) -> Result<String, CommandError> {
    run_resolved(OsStr::new(program), program, directory, args)
}

pub(crate) fn run_first(
    primary: &'static str,
    fallbacks: &[&'static str],
    args: &[&str],
) -> Result<String, CommandError> {
    let path_env = env::var_os("PATH");
    run_first_with_path(primary, fallbacks, args, path_env.as_deref())
}

fn run_first_with_path(
    primary: &'static str,
    fallbacks: &[&'static str],
    args: &[&str],
    path_env: Option<&OsStr>,
) -> Result<String, CommandError> {
    let working_dir = env::temp_dir();
    for program in std::iter::once(primary).chain(fallbacks.iter().copied()) {
        let Some(executable) = resolve_in_path(program, path_env) else {
            continue;
        };
        match run_resolved(executable.as_os_str(), program, &working_dir, args) {
            Err(CommandError::Missing(_)) => continue,
            outcome => return outcome,
        }
    }
    Err(CommandError::Missing(primary))
}

fn run_resolved(
    executable: &OsStr,
    display_name: &'static str,
    directory: &Path,
    args: &[&str],
) -> Result<String, CommandError> {
    let mut process = command(executable);
    process.current_dir(directory).args(args);
    let Output {
        status,
        stdout,
        stderr,
    } = process
        .output()
        .map_err(|error| start_error(display_name, &error))?;
    if status.success() {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        let stderr_text = String::from_utf8_lossy(&stderr).trim().to_owned();
        Err(CommandError::Failed(if stderr_text.is_empty() {
            format!("{display_name} stopped with {status}")
        } else {
            stderr_text
        }))
    }
}

fn resolve_in_path(program: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    for dir in env::split_paths(path_env) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = executable_candidate(&dir, program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn executable_candidate(dir: &Path, program: &str) -> PathBuf {
    #[cfg(windows)]
    {
        if Path::new(program).extension().is_none() {
            return dir.join(format!("{program}.exe"));
        }
    }
    dir.join(program)
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(windows)]
    {
        path.is_file()
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
}

pub(crate) fn command(program: impl AsRef<OsStr>) -> Command {
    let process = Command::new(program);
    #[cfg(windows)]
    let process = {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut process = process;
        process.creation_flags(CREATE_NO_WINDOW);
        process
    };
    process
}

pub(crate) fn start_error(program: &'static str, error: &io::Error) -> CommandError {
    match error.kind() {
        io::ErrorKind::NotFound => CommandError::Missing(program),
        _ => CommandError::Failed(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_program_reports_error() {
        let error = run("kratos-no-such-program", Path::new("."), &[]).unwrap_err();
        assert_eq!(error, CommandError::Missing("kratos-no-such-program"));
    }

    #[test]
    fn missing_program_with_fallbacks_reports_primary_name() {
        let error = run_first("kratos-no-such", &["kratos-no-such.cmd"], &[]).unwrap_err();
        assert_eq!(error, CommandError::Missing("kratos-no-such"));
    }

    #[test]
    fn run_first_uses_temp_dir_instead_of_process_cwd() {
        #[cfg(windows)]
        let (primary, fallbacks, args): (&str, &[&str], &[&str]) = ("cmd", &[], &["/C", "cd"]);
        #[cfg(not(windows))]
        let (primary, fallbacks, args): (&str, &[&str], &[&str]) = ("pwd", &[], &[]);

        let output = run_first(primary, fallbacks, args).expect("shell builtin runs");
        let observed = std::fs::canonicalize(output.trim()).expect("canonical output dir");
        let expected = std::fs::canonicalize(env::temp_dir()).expect("canonical temp dir");
        assert_eq!(observed, expected);
    }

    #[test]
    fn resolve_in_path_rejects_relative_dirs_and_matches_absolute_entries() {
        let temp = tempfile::tempdir().expect("temp dir");
        #[cfg(windows)]
        let file_name = "kratos-probe.cmd";
        #[cfg(not(windows))]
        let file_name = "kratos-probe";
        let script = temp.path().join(file_name);
        std::fs::write(&script, "@echo ok\n").expect("write probe");
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                .expect("chmod probe");
        }

        assert_eq!(resolve_in_path(file_name, Some(OsStr::new("."))), None);
        assert_eq!(
            resolve_in_path(file_name, Some(temp.path().as_os_str())),
            Some(script)
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolve_in_path_ignores_extensionless_posix_shim_on_windows() {
        let temp = tempfile::tempdir().expect("temp dir");
        std::fs::write(temp.path().join("claude"), "#!/bin/sh\n").expect("write shim");
        let cmd_path = temp.path().join("claude.cmd");
        std::fs::write(&cmd_path, "@echo 1.0.0\r\n").expect("write cmd");

        assert_eq!(
            resolve_in_path("claude", Some(temp.path().as_os_str())),
            None
        );
        assert_eq!(
            resolve_in_path("claude.cmd", Some(temp.path().as_os_str())),
            Some(cmd_path)
        );
    }
}
