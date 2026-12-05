use std::{
    fmt, io,
    path::Path,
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
    let mut process = command(program);
    process.current_dir(directory).args(args);
    let Output {
        status,
        stdout,
        stderr,
    } = process
        .output()
        .map_err(|error| start_error(program, &error))?;
    if status.success() {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        let stderr_text = String::from_utf8_lossy(&stderr).trim().to_owned();
        Err(CommandError::Failed(if stderr_text.is_empty() {
            format!("{program} stopped with {status}")
        } else {
            stderr_text
        }))
    }
}

pub(crate) fn run_first(
    primary: &'static str,
    fallbacks: &[&'static str],
    args: &[&str],
) -> Result<String, CommandError> {
    for program in std::iter::once(primary).chain(fallbacks.iter().copied()) {
        match run(program, Path::new("."), args) {
            Err(CommandError::Missing(_)) => continue,
            outcome => return outcome,
        }
    }
    Err(CommandError::Missing(primary))
}

pub(crate) fn command(program: &str) -> Command {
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
}
