//! Running the `git` and `gh` programs the way a window app must: with no console window flashing up, and with what
//! they said when they fail kept for the user.

use std::{
    fmt, io,
    path::Path,
    process::{Command, Output},
};

/// Why a git or gh call failed, in words to show the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommandError {
    /// The program is not installed, or not on the PATH.
    Missing(&'static str),
    /// It ran and refused, with what it printed.
    Failed(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(program) => write!(f, "{program} isn't installed or isn't on your PATH"),
            Self::Failed(said) => f.write_str(said),
        }
    }
}

impl std::error::Error for CommandError {}

/// Runs `program` with `args` in `folder` and returns what it printed, or what it said when it failed.
pub(crate) fn run(
    program: &'static str,
    folder: &Path,
    args: &[&str],
) -> Result<String, CommandError> {
    let mut command = command(program);
    command.current_dir(folder).args(args);
    let Output {
        status,
        stdout,
        stderr,
    } = command
        .output()
        .map_err(|error| start_error(program, &error))?;
    if status.success() {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        let said = String::from_utf8_lossy(&stderr).trim().to_owned();
        Err(CommandError::Failed(if said.is_empty() {
            format!("{program} stopped with {status}")
        } else {
            said
        }))
    }
}

/// `program`, set to start with no console window.
pub(crate) fn command(program: &str) -> Command {
    let command = Command::new(program);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = command;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    command
}

/// What failed to start `program` means for the user.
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
    fn a_missing_program_says_so() {
        let error = run("kratos-no-such-program", Path::new("."), &[]).unwrap_err();
        assert_eq!(error, CommandError::Missing("kratos-no-such-program"));
    }
}
