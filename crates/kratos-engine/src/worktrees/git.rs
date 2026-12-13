use std::io;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

pub(super) const QUICK: Duration = Duration::from_secs(30);

pub(super) const CHECKOUT: Duration = Duration::from_secs(600);

const MAX_STDERR_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub(super) struct Git {
    hooks_off: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum GitError {
    #[error("Kratos could not run git. Install git and put it on PATH. ({0})")]
    Missing(io::Error),
    #[error("Kratos could not read what git wrote: {0}")]
    Read(io::Error),
    #[error("`git {command}` failed: {stderr}")]
    Failed {
        command: String,
        code: Option<i32>,
        stderr: String,
    },
    #[error("`git {command}` took longer than {} seconds, so Kratos stopped it", .budget.as_secs())]
    TimedOut { command: String, budget: Duration },
}

impl GitError {
    pub(super) fn exited_with(&self, wanted: i32) -> bool {
        matches!(self, GitError::Failed { code: Some(code), .. } if *code == wanted)
    }
}

pub(super) struct Capped {
    pub text: String,
    pub is_cut: bool,
}

pub(super) struct LsFileEntry<'a> {
    pub tag: u8,
    pub mode: Option<&'a [u8]>,
    pub path: &'a [u8],
}

pub(super) fn ls_files_entries(listed: &[u8]) -> impl Iterator<Item = LsFileEntry<'_>> {
    listed.split(|&byte| byte == 0).filter_map(|record| {
        let (&tag, rest) = record.split_first()?;
        let rest = rest.strip_prefix(b" ")?;
        let (mode, path) = match split_stage_header(rest) {
            Some((mode, path)) => (Some(mode), path),
            None => (None, rest),
        };
        (!path.is_empty()).then_some(LsFileEntry { tag, mode, path })
    })
}

fn split_stage_header(rest: &[u8]) -> Option<(&[u8], &[u8])> {
    const TAB: u8 = 0x09;
    const SPACE: u8 = 0x20;
    const OCTAL_MIN: u8 = 0x30;
    const OCTAL_MAX: u8 = 0x37;
    let tab = rest.iter().position(|&byte| byte == TAB)?;
    let mut fields = rest[..tab].split(|&byte| byte == SPACE);
    let mode = fields.next()?;
    let _oid = fields.next()?;
    let _stage = fields.next()?;
    if fields.next().is_some()
        || mode.len() != 6
        || !mode
            .iter()
            .all(|byte| (OCTAL_MIN..=OCTAL_MAX).contains(byte))
    {
        return None;
    }
    Some((mode, &rest[tab + 1..]))
}

#[cfg(unix)]
pub(super) fn file_in(folder: &Path, path: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Some(folder.join(std::ffi::OsStr::from_bytes(path)))
}

#[cfg(not(unix))]
pub(super) fn file_in(folder: &Path, path: &[u8]) -> Option<PathBuf> {
    std::str::from_utf8(path).ok().map(|path| folder.join(path))
}

impl Git {
    pub(super) fn new(hooks_off: PathBuf) -> Git {
        Git { hooks_off }
    }

    pub(super) async fn run(
        &self,
        folder: &Path,
        args: &[&str],
        budget: Duration,
    ) -> Result<String, GitError> {
        Ok(text_of(&self.output(folder, args, budget, None).await?))
    }

    pub(super) async fn run_bytes(
        &self,
        folder: &Path,
        args: &[&str],
        budget: Duration,
    ) -> Result<Vec<u8>, GitError> {
        self.output(folder, args, budget, None).await
    }

    pub(super) async fn run_in_index(
        &self,
        folder: &Path,
        args: &[&str],
        budget: Duration,
        index: &Path,
    ) -> Result<String, GitError> {
        Ok(text_of(
            &self.output(folder, args, budget, Some(index)).await?,
        ))
    }

    pub(super) async fn run_in_index_with_input(
        &self,
        folder: &Path,
        args: &[&str],
        input: Vec<u8>,
        budget: Duration,
        index: &Path,
    ) -> Result<String, GitError> {
        let command = args.join(" ");
        let mut git = self.command(folder, args, Some(index));
        git.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = git.spawn().map_err(GitError::Missing)?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let write = async move { stdin.write_all(&input).await };
        let ran = tokio::time::timeout(budget, async {
            tokio::join!(write, child.wait_with_output())
        });
        let (written, output) = ran.await.map_err(|_| GitError::TimedOut {
            command: command.clone(),
            budget,
        })?;
        let stdout = succeeded(command, output.map_err(GitError::Read)?)?;
        written.map_err(GitError::Read)?;
        Ok(text_of(&stdout))
    }

    async fn output(
        &self,
        folder: &Path,
        args: &[&str],
        budget: Duration,
        index: Option<&Path>,
    ) -> Result<Vec<u8>, GitError> {
        let command = args.join(" ");
        let mut git = self.command(folder, args, index);
        match tokio::time::timeout(budget, git.output()).await {
            Err(_) => Err(GitError::TimedOut { command, budget }),
            Ok(Err(error)) => Err(GitError::Missing(error)),
            Ok(Ok(output)) => succeeded(command, output),
        }
    }

    pub(super) async fn read_in_index(
        &self,
        folder: &Path,
        args: &[&str],
        budget: Duration,
        index: &Path,
        max_bytes: usize,
    ) -> Result<Capped, GitError> {
        let command = args.join(" ");
        let mut git = self.command(folder, args, Some(index));
        git.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = git.spawn().map_err(GitError::Missing)?;
        let (output, is_cut) =
            match tokio::time::timeout(budget, read_child(child, max_bytes)).await {
                Err(_) => return Err(GitError::TimedOut { command, budget }),
                Ok(Err(error)) => return Err(GitError::Read(error)),
                Ok(Ok(read)) => read,
            };
        let stdout = if is_cut {
            output.stdout
        } else {
            succeeded(command, output)?
        };
        Ok(capped_text(&stdout, is_cut, max_bytes))
    }

    fn command(&self, folder: &Path, args: &[&str], index: Option<&Path>) -> Command {
        let mut git = Command::new("git");
        if let Some(index) = index {
            git.env("GIT_INDEX_FILE", index);
        }
        git.arg("-c")
            .arg(format!("core.hooksPath={}", self.hooks_off.display()))
            .arg("-C")
            .arg(folder)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        git
    }
}

fn succeeded(command: String, output: Output) -> Result<Vec<u8>, GitError> {
    if !output.status.success() {
        return Err(GitError::Failed {
            command,
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(output.stdout)
}

fn text_of(stdout: &[u8]) -> String {
    let text = String::from_utf8_lossy(stdout);
    text.trim_end_matches(['\r', '\n']).to_owned()
}

async fn read_child(mut child: Child, max_bytes: usize) -> io::Result<(Output, bool)> {
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let out = async {
        let mut stdout = stdout;
        let read = read_capped(&mut stdout, max_bytes).await?;
        drop(stdout);
        if read.1 {
            child.start_kill()?;
        }
        io::Result::Ok(read)
    };
    let err = async {
        let (kept, is_cut) = read_capped(&mut stderr, MAX_STDERR_BYTES).await?;
        if is_cut {
            tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await?;
        }
        io::Result::Ok(kept)
    };
    let ((stdout, is_cut), stderr) = tokio::try_join!(out, err)?;
    let status = child.wait().await?;
    Ok((
        Output {
            status,
            stdout,
            stderr,
        },
        is_cut,
    ))
}

fn capped_text(bytes: &[u8], is_cut: bool, max_bytes: usize) -> Capped {
    const NEWLINE: u8 = 0x0a;
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    let is_cut = is_cut || text.len() > max_bytes;
    if is_cut {
        let within = &text.as_bytes()[..text.len().min(max_bytes)];
        let whole_lines = within
            .iter()
            .rposition(|&byte| byte == NEWLINE)
            .map_or(0, |end| end + 1);
        text.truncate(whole_lines);
    }
    Capped { text, is_cut }
}

async fn read_capped(
    reader: &mut (impl AsyncRead + Unpin),
    max_bytes: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let mut kept = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            return Ok((kept, false));
        }
        let room = max_bytes - kept.len();
        if read > room {
            kept.extend_from_slice(&chunk[..room]);
            return Ok((kept, true));
        }
        kept.extend_from_slice(&chunk[..read]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reading_stops_at_the_limit_however_much_more_there_is() {
        const FILL_X: u8 = 0x78;
        let mut endless = tokio::io::repeat(FILL_X);
        let read = tokio::time::timeout(Duration::from_secs(10), read_capped(&mut endless, 1000))
            .await
            .expect("reading an endless stream stops at the limit")
            .unwrap();

        assert_eq!((read.0.len(), read.1), (1000, true));
    }

    #[tokio::test]
    async fn a_child_started_through_a_launcher_still_stops_at_the_limit() {
        let repository = tempfile::TempDir::new().unwrap();
        let folder = repository.path();
        std::fs::write(folder.join("big.txt"), "x".repeat(1024 * 1024)).unwrap();
        let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        for args in [
            &["init", "--quiet"][..],
            &["add", "big.txt"],
            &[&identity[..], &["commit", "--quiet", "--message", "big"]].concat(),
        ] {
            let mut setup = std::process::Command::new("git");
            setup.arg("-C").arg(folder).args(args);
            assert!(setup.status().unwrap().success(), "git {args:?}");
        }
        let mut launcher = launcher_of(folder);
        launcher.stdout(Stdio::piped()).stderr(Stdio::piped());

        let child = launcher.spawn().unwrap();
        let (output, is_cut) =
            tokio::time::timeout(Duration::from_secs(10), read_child(child, 1000))
                .await
                .expect("reading stops once the launcher's git wrote past the limit")
                .unwrap();

        assert_eq!((output.stdout.len(), is_cut), (1000, true));
    }

    fn launcher_of(folder: &Path) -> Command {
        if cfg!(windows) {
            let mut shell = Command::new("cmd");
            shell
                .args(["/C", "git", "-C"])
                .arg(folder)
                .args(["cat-file", "blob", "HEAD:big.txt"]);
            shell
        } else {
            let mut shell = Command::new("sh");
            shell
                .args(["-c", "git -C \"$0\" cat-file blob HEAD:big.txt; :"])
                .arg(folder);
            shell
        }
    }

    #[tokio::test]
    async fn output_at_the_limit_is_kept_whole() {
        const FILL_X: u8 = 0x78;
        let mut exact: &[u8] = &[FILL_X; 1000];
        let read = read_capped(&mut exact, 1000).await.unwrap();

        assert_eq!((read.0.len(), read.1), (1000, false));
    }

    #[tokio::test]
    async fn input_larger_than_a_pipe_reaches_a_git_that_answers_while_it_reads() {
        let repository = tempfile::TempDir::new().unwrap();
        let folder = repository.path();
        let mut init = std::process::Command::new("git");
        init.arg("-C").arg(folder).args(["init", "--quiet"]);
        assert!(init.status().unwrap().success());
        let lines = 100_000;
        let input = "0000000000000000000000000000000000000000\n".repeat(lines);
        let git = Git::new(folder.join("no-hooks"));

        let answered = git
            .run_in_index_with_input(
                folder,
                &["cat-file", "--batch-check"],
                input.into_bytes(),
                Duration::from_secs(20),
                &folder.join("private-index"),
            )
            .await
            .unwrap();

        assert_eq!(answered.lines().count(), lines);
    }
}
