pub mod output;

use std::io;
use std::process::ExitStatus;

use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix::Tree;
#[cfg(windows)]
use windows::Tree;

#[cfg(windows)]
pub use windows::contain_current_process;

#[derive(Debug)]
pub struct OwnedChild {
    tree: Tree,
    child: Child,
}

impl OwnedChild {
    pub fn spawn(mut command: Command) -> io::Result<OwnedChild> {
        let (tree, child) = Tree::spawn(&mut command)?;
        Ok(OwnedChild { tree, child })
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    pub fn end_tree(&mut self) -> io::Result<()> {
        self.tree.end()
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.tree.wait(&mut self.child).await
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.end_tree();
    }
}

#[allow(dead_code, reason = "exists only to be type-checked")]
fn wait_future_is_send(child: &mut OwnedChild) {
    fn assert_send<T: Send>(_: T) {}
    assert_send(child.wait());
}
