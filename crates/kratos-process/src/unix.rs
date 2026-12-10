use std::io;
use std::process::ExitStatus;

use tokio::process::{Child, Command};
use tokio::signal::unix::{SignalKind, signal};

#[derive(Debug)]
pub(crate) struct Tree {
    group: Option<libc::pid_t>,
}

impl Tree {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<(Tree, Child)> {
        command.process_group(0);
        let child = command.spawn()?;
        let id = child
            .id()
            .ok_or_else(|| io::Error::other("the child exited before its process id was read"))?;
        let group = libc::pid_t::try_from(id)
            .map_err(|_| io::Error::other(format!("process id {id} does not fit a pid_t")))?;
        Ok((Tree { group: Some(group) }, child))
    }

    pub(crate) fn end(&mut self) -> io::Result<()> {
        let Some(group) = self.group.take() else {
            return Ok(());
        };
        #[allow(unsafe_code, reason = "killpg has no safe wrapper in std")]
        let result = unsafe { libc::killpg(group, libc::SIGKILL) };
        if result == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ESRCH) => Ok(()),
            Some(libc::EPERM) if matches!(leader_exited(group), Ok(true)) => Ok(()),
            _ => Err(error),
        }
    }

    pub(crate) async fn wait(&mut self, child: &mut Child) -> io::Result<ExitStatus> {
        drop(child.stdin.take());
        let Some(group) = self.group else {
            return child.wait().await;
        };
        let mut sigchld_from_before_the_first_check = signal(SignalKind::child())?;
        loop {
            let done = leader_exited(group).inspect_err(|error| {
                if error.raw_os_error() == Some(libc::ECHILD) {
                    self.group = None;
                }
            })?;
            if done {
                break;
            }
            sigchld_from_before_the_first_check
                .recv()
                .await
                .ok_or_else(|| io::Error::other("the SIGCHLD listener closed"))?;
        }
        self.end()?;
        child.wait().await
    }
}

fn leader_exited(group: libc::pid_t) -> io::Result<bool> {
    let leader = libc::id_t::try_from(group)
        .map_err(|_| io::Error::other(format!("process group {group} does not fit an id_t")))?;
    #[allow(unsafe_code, reason = "waitid requires a siginfo_t output buffer")]
    let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
    loop {
        #[allow(unsafe_code, reason = "waitid has no safe wrapper in std")]
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                leader,
                &raw mut info,
                libc::WEXITED | libc::WSTOPPED | libc::WCONTINUED | libc::WNOWAIT | libc::WNOHANG,
            )
        };
        if result == 0 {
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    #[allow(
        unsafe_code,
        reason = "siginfo_t exposes si_pid through an unsafe accessor"
    )]
    Ok(unsafe { info.si_pid() } != 0
        && matches!(
            info.si_code,
            libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED
        ))
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use tokio::process::Command;

    use crate::OwnedChild;

    #[tokio::test]
    async fn a_stopped_leader_does_not_end_its_live_group() {
        use tokio::io::{AsyncBufReadExt, BufReader};

        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 300 & echo $!; wait"])
            .stdout(Stdio::piped());
        let mut owner = OwnedChild::spawn(command).unwrap();
        let leader = owner.child.id().unwrap();
        let stdout = owner.take_stdout().unwrap();
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).await.unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        assert!(
            Command::new("kill")
                .args(["-STOP", &leader.to_string()])
                .status()
                .await
                .unwrap()
                .success()
        );

        let waited =
            tokio::time::timeout(std::time::Duration::from_millis(300), owner.wait()).await;

        let alive = fake_agents::process_is_running(grandchild);
        owner.end_tree().unwrap();
        owner.wait().await.unwrap();
        assert!(
            waited.is_err(),
            "a stopped leader ended its group: {waited:?}"
        );
        assert!(
            alive,
            "the stopped leader's grandchild {grandchild} was killed"
        );
    }

    #[tokio::test]
    async fn waiting_closes_stdin_before_observing_exit() {
        let mut command = Command::new("sh");
        command.args(["-c", "cat >/dev/null"]).stdin(Stdio::piped());
        let mut owner = OwnedChild::spawn(command).unwrap();

        let status = tokio::time::timeout(std::time::Duration::from_secs(20), owner.wait())
            .await
            .expect("waiting closes stdin so cat can exit")
            .unwrap();
        assert!(status.success());
        drop(owner);
    }

    #[tokio::test]
    async fn ending_a_tree_whose_leader_already_exited_is_not_an_error() {
        let mut owner = OwnedChild::spawn(Command::new("true")).unwrap();
        let leader = libc::pid_t::try_from(owner.child.id().unwrap()).unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !super::leader_exited(leader).unwrap() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the leader exits");

        owner.end_tree().unwrap();
        assert!(owner.wait().await.unwrap().success());
    }
}
