#[cfg(windows)]
use std::io::Write;
use std::io::{BufRead, BufReader, Read};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use fake_agents::codex_control::{self, ControlRequest};
use kratos_api_client::{Client, EventSocket, Incoming};
use kratos_protocol::{
    CLIENT_TOKEN_FILE, CreateThread, CreateWorkspace, Message, Provider, RequiredText, Seq,
    ServerMessage, Thread, ThreadEvent, ThreadEventBody, ThreadId, Workspace,
};
use serde_json::json;

const ENGINE: &str = env!("CARGO_BIN_EXE_kratos-engine");

pub const WAIT: Duration = Duration::from_secs(10);

pub const QUIET: Duration = Duration::from_millis(300);

#[cfg(windows)]
pub enum ShutdownSignal {
    CtrlC,
    CtrlBreak,
}

pub struct RunningEngine {
    child: Child,
    port: u16,
    home: PathBuf,
}

const FAKE_CODEX_CONTROL: &str = "fake-codex-control";

const FAKE_CLAUDE_LOG: &str = "fake-claude.log";

const FAKE_GH_LOG: &str = "fake-gh.log";

#[derive(Clone, Copy)]
pub enum Gate {
    Gh,
    Git,
}

impl Gate {
    fn folder(self) -> &'static str {
        match self {
            Gate::Gh => "fake-gh-gate",
            Gate::Git => "fake-git-gate",
        }
    }
}

impl RunningEngine {
    pub fn start(home: &Path) -> RunningEngine {
        RunningEngine::start_on(home, 0)
    }

    pub fn start_on(home: &Path, port: u16) -> RunningEngine {
        Self::from_child(home, spawn(home, port))
    }

    pub fn start_holding_git(home: &Path, on: &str) -> RunningEngine {
        let shim = home.join("fake-git");
        std::fs::create_dir_all(&shim).unwrap();
        let git = format!("git{}", std::env::consts::EXE_SUFFIX);
        std::fs::copy(fake_agents::executable("fake-git"), shim.join(&git)).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let real = std::env::split_paths(&path)
            .map(|folder| folder.join(&git))
            .find(|candidate| candidate.is_file())
            .expect("git is on PATH");
        let searched = std::iter::once(shim).chain(std::env::split_paths(&path));
        let mut command = command(home, "0");
        command
            .env("PATH", std::env::join_paths(searched).unwrap())
            .env("FAKE_GIT_REAL", real)
            .env("FAKE_GIT_HOLD_ON", on)
            .env("FAKE_GIT_GATE", home.join(Gate::Git.folder()));
        Self::from_child(home, command.spawn().unwrap())
    }

    pub fn start_with_answering_claude(home: &Path) -> RunningEngine {
        let mut command = command(home, "0");
        command.env_remove("FAKE_CLAUDE_SILENT");
        Self::from_child(home, command.spawn().unwrap())
    }

    pub fn start_with_claude(home: &Path, claude_exe: &Path) -> RunningEngine {
        let mut command = command(home, "0");
        command.env("CLAUDE_EXE", claude_exe);
        Self::from_child(home, command.spawn().unwrap())
    }

    pub fn start_with_codex(home: &Path, codex_exe: &Path) -> RunningEngine {
        let mut command = command(home, "0");
        command.env("CODEX_EXE", codex_exe);
        Self::from_child(home, command.spawn().unwrap())
    }

    pub fn fake_gh_runs(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.home.join(FAKE_GH_LOG))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn fake_claude_log(&self) -> PathBuf {
        self.home.join(FAKE_CLAUDE_LOG)
    }

    #[cfg(windows)]
    pub fn start_for_shutdown(home: &Path, signal: ShutdownSignal) -> RunningEngine {
        Self::from_child(
            home,
            Self::spawn_for_shutdown(home, include_str!("windows_shutdown.ps1"), signal),
        )
    }

    #[cfg(windows)]
    fn spawn_for_shutdown(home: &Path, script: &str, signal: ShutdownSignal) -> Child {
        Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                script,
            ])
            .env("KRATOS_SHUTDOWN_ENGINE", ENGINE)
            .env(
                "KRATOS_SHUTDOWN_SIGNAL",
                match signal {
                    ShutdownSignal::CtrlC => "0",
                    ShutdownSignal::CtrlBreak => "1",
                },
            )
            .env("KRATOS_HOME", home)
            .env("KRATOS_PORT", "0")
            .env("CODEX_EXE", fake_agents::executable("fake-codex"))
            .env("FAKE_CODEX_CONTROL_FILE", home.join(FAKE_CODEX_CONTROL))
            .env("CLAUDE_EXE", fake_agents::executable("fake-claude"))
            .env("FAKE_CLAUDE_LOG", home.join(FAKE_CLAUDE_LOG))
            .env("FAKE_CLAUDE_SILENT", "1")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn from_child(home: &Path, mut child: Child) -> RunningEngine {
        let stdout = child.stdout.take().expect("the engine's stdout is piped");
        let (announced, listening_port) = mpsc::channel();
        let (prepared, helper_ready) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line == "Kratos shutdown helper ready" {
                    let _ = prepared.send(());
                }
                if let Some(port) = listening_port_of(&line) {
                    let _ = announced.send(port);
                }
            }
        });
        let preparation = if child.stdin.is_some() {
            helper_ready
                .recv_timeout(Duration::from_secs(60))
                .map_err(|error| format!("the shutdown helper was not ready ({error})"))
        } else {
            Ok(())
        };
        let started = preparation.and_then(|()| {
            listening_port
                .recv_timeout(WAIT)
                .map_err(|error| format!("the engine printed no listening line ({error})"))
        });
        match started {
            Ok(port) => RunningEngine {
                child,
                port,
                home: home.to_path_buf(),
            },
            Err(error) => {
                if child.stdin.take().is_none() {
                    let _ = child.kill();
                }
                let _ = child.wait();
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                panic!("{error}; stderr: {stderr}");
            }
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> String {
        std::fs::read_to_string(self.home.join(CLIENT_TOKEN_FILE)).unwrap()
    }

    pub fn fake_codex_control_file(&self) -> PathBuf {
        self.home.join(FAKE_CODEX_CONTROL)
    }

    pub fn fake_codex(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let control = self.fake_codex_control_file();
        let port = codex_control::wait_for_port(&control, WAIT)
            .expect("the engine never started fake-codex");
        let answer = fake_codex_at(port, method, params).expect("the fake answers");
        assert!(answer.get("error").is_none(), "{method} failed: {answer}");
        answer["result"].clone()
    }

    fn every_fake_codex(&self, method: &str) -> Vec<serde_json::Value> {
        codex_control::every_port(&self.fake_codex_control_file())
            .into_iter()
            .filter_map(|port| fake_codex_at(port, method, json!({})))
            .collect()
    }

    pub fn fake_codex_thread_requests(&self) -> Vec<serde_json::Value> {
        self.every_fake_codex("test/threadRequests")
            .into_iter()
            .filter_map(|answer| answer["result"].as_array().cloned())
            .flatten()
            .collect()
    }

    pub fn fake_codex_request(&self, request: ControlRequest) {
        self.fake_codex(request.method, request.params);
    }

    pub fn fake_codex_held(&self, method: &str, count: usize) -> Vec<serde_json::Value> {
        let deadline = Instant::now() + WAIT;
        loop {
            let held: Vec<serde_json::Value> = self
                .every_fake_codex("test/turnRequests")
                .into_iter()
                .filter_map(|answer| answer["result"].as_array().cloned())
                .flatten()
                .filter(|request| request["method"] == method)
                .collect();
            if held.len() >= count {
                return held;
            }
            assert!(
                Instant::now() < deadline,
                "fake-codex holds {} {method}, not {count}",
                held.len()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn start_turn(&self) {
        self.fake_codex_held("turn/start", 1);
        let settle = codex_control::settle_start("turn-1", "inProgress", None);
        let settled = codex_control::every_port(&self.fake_codex_control_file())
            .into_iter()
            .filter_map(|port| fake_codex_at(port, settle.method, settle.params.clone()))
            .any(|answer| answer.get("error").is_none());
        assert!(settled, "no fake held a turn/start to settle");
    }

    pub fn fake_codex_answers(&self, count: usize) -> Vec<serde_json::Value> {
        let deadline = Instant::now() + WAIT;
        loop {
            let answers = self.fake_codex("test/answers", json!({}));
            let answers = answers.as_array().unwrap();
            if answers.len() >= count {
                return answers.clone();
            }
            assert!(
                Instant::now() < deadline,
                "{} answers, not {count}",
                answers.len()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn create_workspace(&self) -> Workspace {
        let request = CreateWorkspace {
            name: RequiredText::new("repo").unwrap(),
            path: RequiredText::new(&self.home.to_string_lossy()).unwrap(),
        };
        self.client().create_workspace(&request).unwrap()
    }

    pub fn create_thread_of(&self, provider: Provider) -> Thread {
        let request = CreateThread {
            workspace_id: self.create_workspace().id,
            title: RequiredText::new("chat").unwrap(),
            provider,
            settings: None,
            place: None,
        };
        self.client().create_thread(&request).unwrap()
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn hold(&self, gate: Gate) {
        let folder = self.home.join(gate.folder());
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("hold"), "").unwrap();
    }

    pub fn wait_until_held(&self, gate: Gate) {
        let held = self.home.join(gate.folder()).join("held");
        let deadline = Instant::now() + WAIT;
        while !held.exists() {
            assert!(
                Instant::now() < deadline,
                "nothing waited at {}",
                gate.folder()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn release(&self, gate: Gate) {
        std::fs::write(self.home.join(gate.folder()).join("open"), "").unwrap();
    }

    pub fn client(&self) -> Client {
        Client::new(&format!("http://127.0.0.1:{}", self.port))
            .unwrap()
            .with_token_from(&self.home)
    }

    pub fn create_thread(&self) -> Thread {
        self.create_thread_of(Provider::Claude)
    }

    pub fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    #[cfg(unix)]
    pub fn interrupt(mut self) -> ExitStatus {
        let sent = Command::new("kill")
            .args(["-INT", &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "the engine did not stop within {WAIT:?}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    pub fn shutdown(&mut self) {
        let started = Instant::now();
        self.child
            .stdin
            .take()
            .unwrap()
            .write_all(b"shutdown\n")
            .unwrap();
        let status = self.child.wait().unwrap();
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(
            status.success(),
            "the engine did not shut down cleanly: {stderr}"
        );
        assert!(started.elapsed() < WAIT, "shutdown exceeded {WAIT:?}");
    }
}

impl Drop for RunningEngine {
    fn drop(&mut self) {
        if self.child.stdin.take().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

pub fn run_until_exit(home: &Path, port: &str) -> (ExitStatus, String) {
    let mut child = spawn_with_port(home, port);
    let mut pipe = child.stderr.take().expect("the engine's stderr is piped");
    let stderr = thread::spawn(move || {
        let mut text = String::new();
        let _ = pipe.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return (status, stderr.join().unwrap());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("the engine did not exit within {WAIT:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn spawn(home: &Path, port: u16) -> Child {
    spawn_with_port(home, &port.to_string())
}

fn spawn_with_port(home: &Path, port: &str) -> Child {
    command(home, port).spawn().unwrap()
}

fn command(home: &Path, port: &str) -> Command {
    let mut command = Command::new(ENGINE);
    command
        .env("KRATOS_HOME", home)
        .env("KRATOS_PORT", port)
        .env("CODEX_EXE", fake_agents::executable("fake-codex"))
        .env("FAKE_CODEX_CONTROL_FILE", home.join(FAKE_CODEX_CONTROL))
        .env("CLAUDE_EXE", fake_agents::executable("fake-claude"))
        .env("FAKE_CLAUDE_LOG", home.join(FAKE_CLAUDE_LOG))
        .env("FAKE_CLAUDE_SILENT", "1")
        .env("GH_EXE", fake_agents::executable("fake-gh"))
        .env("FAKE_GH_LOG", home.join(FAKE_GH_LOG))
        .env("FAKE_GH_GATE", home.join(Gate::Gh.folder()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn listening_port_of(line: &str) -> Option<u16> {
    let rest = line.strip_prefix("Kratos engine listening on http://127.0.0.1:")?;
    rest.split_once(' ')?.0.parse().ok()
}

pub fn post(client: &Client, thread: &Thread, text: &str) -> Message {
    let path = format!("/api/threads/{}/messages", thread.id);
    let reply = client.post(&path, &json!({ "text": text })).unwrap();
    assert_eq!(reply.status, 201, "{}", reply.body);
    reply.parse().unwrap()
}

pub fn post_event(client: &Client, thread: &Thread, text: &str) -> ThreadEvent {
    let details = client.get(&format!("/api/threads/{}", thread.id)).unwrap();
    let last = details.body["lastSeq"].as_u64().unwrap();
    let message = post(client, thread, text);
    let log: Vec<ThreadEvent> = client
        .get(&format!("/api/threads/{}/events?after={last}", thread.id))
        .unwrap()
        .parse()
        .unwrap();
    log.into_iter()
        .find(|event| {
            matches!(&event.event, ThreadEventBody::MessageQueued { message_id, .. }
                if *message_id == message.id)
        })
        .expect("the message was recorded as queued")
}

pub fn change_model(client: &Client, thread: &Thread, model: &str) {
    let settings = json!({ "model": model, "permission": "askMe", "planMode": false,
                           "contextLimitTokens": null });
    let reply = client
        .put(&format!("/api/threads/{}/settings", thread.id), &settings)
        .unwrap();
    assert_eq!(reply.status, 200, "{}", reply.body);
}

pub fn changed_model(event: &ThreadEventBody) -> String {
    match event {
        ThreadEventBody::SettingsChanged { settings } => settings
            .model
            .as_ref()
            .expect("the change named a model")
            .as_str()
            .to_owned(),
        other => panic!("expected a settings change, got {other:?}"),
    }
}

pub fn subscribed(engine: &RunningEngine, thread_id: &ThreadId, after: u64) -> EventSocket {
    let mut socket = engine.client().connect_events(&[]).unwrap();
    socket.subscribe(thread_id, Seq::new(after)).unwrap();
    socket
}

pub fn next_text(socket: &mut EventSocket) -> String {
    match socket.next_incoming(WAIT).unwrap() {
        Some(Incoming::Text(text)) => text,
        other => panic!("expected a message, got {other:?}"),
    }
}

pub fn next_event(socket: &mut EventSocket) -> ThreadEvent {
    let text = next_text(socket);
    match serde_json::from_str(&text).unwrap() {
        ServerMessage::Event { event } => event,
        other => panic!("expected an event, got {other:?}"),
    }
}

pub fn next_seqs(socket: &mut EventSocket, count: usize) -> Vec<u64> {
    (0..count).map(|_| next_event(socket).seq.get()).collect()
}

pub fn expect_silence(socket: &mut EventSocket) {
    let incoming = socket.next_incoming(QUIET).unwrap();
    assert_eq!(incoming, None, "the socket should be quiet");
}

#[cfg(windows)]
#[test]
fn console_helper_preparation_does_not_use_the_engine_startup_deadline() {
    let home = tempfile::tempdir().unwrap();
    let script = format!(
        "Start-Sleep -Seconds {}\n{}",
        WAIT.as_secs() + 1,
        include_str!("windows_shutdown.ps1")
    );
    let child = RunningEngine::spawn_for_shutdown(home.path(), &script, ShutdownSignal::CtrlC);
    let mut engine = RunningEngine::from_child(home.path(), child);
    assert_eq!(engine.client().get("/api/health").unwrap().status, 200);
    engine.shutdown();
}

pub fn fake_codex_at(
    port: u16,
    method: &str,
    params: serde_json::Value,
) -> Option<serde_json::Value> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(WAIT)).ok()?;
    let request = json!({ "id": 1, "method": method, "params": params });
    std::io::Write::write_all(&mut stream, format!("{request}\n").as_bytes()).ok()?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).ok()?;
    serde_json::from_str(&answer).ok()
}

pub fn thread_details(client: &Client, thread: &Thread) -> kratos_protocol::ThreadDetails {
    client
        .get(&kratos_protocol::routes::thread(&thread.id))
        .unwrap()
        .parse()
        .unwrap()
}

pub fn wait_for_turn(client: &Client, thread: &Thread, running: bool) {
    let deadline = Instant::now() + WAIT;
    while thread_details(client, thread).running_turn.is_some() != running {
        assert!(Instant::now() < deadline, "running stayed {}", !running);
        std::thread::yield_now();
    }
}
