use std::io;
use std::time::Duration;

use tokio::io::BufReader;
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::output::{self, Line};
use crate::{OwnedChild, wait_with_shutdown};

const STDERR_BYTES_KEPT: usize = 16 * 1024;
const STDERR_LINES_KEPT: usize = 20;

pub enum WriteQueue {
    Bounded(mpsc::Receiver<String>),
    Unbounded(mpsc::UnboundedReceiver<String>),
}

impl WriteQueue {
    async fn recv(&mut self) -> Option<String> {
        match self {
            Self::Bounded(receiver) => receiver.recv().await,
            Self::Unbounded(receiver) => receiver.recv().await,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildExit {
    pub code: Option<i32>,
    pub stderr: Vec<String>,
}

pub struct StdoutReader {
    reader: BufReader<ChildStdout>,
    max_line_bytes: usize,
}

impl StdoutReader {
    pub async fn next_line(&mut self) -> io::Result<Line> {
        output::read_line(&mut self.reader, self.max_line_bytes).await
    }
}

#[derive(Clone, Debug)]
pub struct Transport {
    close: watch::Sender<Option<Duration>>,
    exited: watch::Receiver<Option<ChildExit>>,
}

pub struct TransportStarter {
    close: watch::Sender<Option<Duration>>,
    close_requested: watch::Receiver<Option<Duration>>,
    exit_sender: watch::Sender<Option<ChildExit>>,
}

#[derive(Debug)]
pub struct TransportLease(pub Transport);

impl Drop for TransportLease {
    fn drop(&mut self) {
        self.0.shutdown(Duration::ZERO);
    }
}

impl Transport {
    pub fn prepare() -> (Transport, TransportStarter) {
        let (close, close_requested) = watch::channel(None);
        let (exit_sender, exited) = watch::channel(None);
        (
            Self {
                close: close.clone(),
                exited,
            },
            TransportStarter {
                close,
                close_requested,
                exit_sender,
            },
        )
    }

    pub fn shutdown(&self, timeout: Duration) {
        request_shutdown(&self.close, timeout);
    }

    pub async fn wait_exit(&self) -> ChildExit {
        let mut exited = self.exited.clone();
        exited
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|exit| exit.clone())
            .unwrap_or(ChildExit {
                code: None,
                stderr: Vec::new(),
            })
    }
}

impl TransportStarter {
    pub fn start(
        self,
        mut child: OwnedChild,
        writes: WriteQueue,
        max_line_bytes: usize,
        on_exit: impl FnOnce(ChildExit) + Send + 'static,
    ) -> io::Result<StdoutReader> {
        let (stdin, stdout, stderr) = take_pipes(&mut child)?;
        let stderr = tokio::spawn(output::read_tail_lines(
            stderr,
            STDERR_BYTES_KEPT,
            STDERR_LINES_KEPT,
        ));
        tokio::spawn(write_lines(
            stdin,
            writes,
            self.close_requested.clone(),
            self.close.clone(),
        ));
        tokio::spawn(keep(
            child,
            stderr,
            self.close_requested,
            self.close,
            self.exit_sender,
            on_exit,
        ));
        Ok(StdoutReader {
            reader: BufReader::new(stdout),
            max_line_bytes,
        })
    }
}

fn take_pipes(child: &mut OwnedChild) -> io::Result<(ChildStdin, ChildStdout, ChildStderr)> {
    let missing = || io::Error::new(io::ErrorKind::InvalidInput, "child stdio must be piped");
    let stdin = child.take_stdin().ok_or_else(missing)?;
    let stdout = child.take_stdout().ok_or_else(missing)?;
    let stderr = child.take_stderr().ok_or_else(missing)?;
    Ok((stdin, stdout, stderr))
}

fn request_shutdown(close: &watch::Sender<Option<Duration>>, timeout: Duration) {
    close.send_if_modified(|value| {
        if value.is_none() {
            *value = Some(timeout);
            true
        } else {
            false
        }
    });
}

async fn write_lines(
    mut stdin: ChildStdin,
    mut writes: WriteQueue,
    mut close_requested: watch::Receiver<Option<Duration>>,
    close: watch::Sender<Option<Duration>>,
) {
    while let Some(line) = next_write(&mut writes, &mut close_requested).await {
        if !write_one(&mut stdin, &line, &mut close_requested, &close).await {
            return;
        }
    }
}

async fn next_write(
    writes: &mut WriteQueue,
    close: &mut watch::Receiver<Option<Duration>>,
) -> Option<String> {
    tokio::select! {
        biased;
        _ = close.wait_for(Option::is_some) => None,
        line = writes.recv() => line,
    }
}

async fn write_one(
    stdin: &mut ChildStdin,
    line: &str,
    close_requested: &mut watch::Receiver<Option<Duration>>,
    close: &watch::Sender<Option<Duration>>,
) -> bool {
    tokio::select! {
        biased;
        _ = close_requested.wait_for(Option::is_some) => false,
        result = output::write_line(stdin, line) => {
            if result.is_err() {
                request_shutdown(close, Duration::ZERO);
                return false;
            }
            true
        }
    }
}

async fn keep(
    mut child: OwnedChild,
    stderr: JoinHandle<Vec<String>>,
    mut close_requested: watch::Receiver<Option<Duration>>,
    close: watch::Sender<Option<Duration>>,
    exited: watch::Sender<Option<ChildExit>>,
    on_exit: impl FnOnce(ChildExit),
) {
    let status = wait_with_shutdown(&mut child, async {
        let _ = close_requested.wait_for(Option::is_some).await;
        (*close_requested.borrow()).unwrap_or(Duration::ZERO)
    })
    .await;
    let mut stderr = stderr
        .await
        .unwrap_or_else(|error| vec![format!("stderr reader failed: {error}")]);
    let code = match status {
        Ok(status) => status.code(),
        Err(error) => {
            stderr.push(format!("cannot wait for child process: {error}"));
            None
        }
    };
    let exit = ChildExit { code, stderr };
    on_exit(exit.clone());
    request_shutdown(&close, Duration::ZERO);
    exited.send_replace(Some(exit));
}
