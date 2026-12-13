use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use fake_agents::codex_control::{self, ControlRequest};
use kratos_command_safety::DangerousCommandPlatform;
use kratos_engine::clock::{Clock, SystemClock};
use kratos_engine::hub::Hub;
use kratos_engine::mcp::McpServer;
use kratos_engine::providers::Providers;
use kratos_engine::providers::Sent;
use kratos_engine::providers::codex::{self, CodexProvider, CodexSettings, ProtectedFolders};
use kratos_engine::scheduler::SchedulerHandle;
use kratos_engine::store_thread::StoreThread;
use kratos_engine::usage::UsageTracker;
use kratos_protocol::{
    Continuation, Message, MessageOrigin, Seq, ThreadDetails, ThreadEvent, ThreadEventBody,
    ThreadId, ThreadSettings,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use super::common::{
    EventFeed, SchedulerState, TestEnv, another_thread as create_another_thread, fake_rpc,
    poll_until, poll_until_ctx, stored_message, thread_details, wait_store_stopped,
};
pub use super::common::{WAIT, message_id, text_input};

pub struct Options {
    pub stop_timeout: Duration,
    pub settings: ThreadSettings,
    pub fake_args: Vec<OsString>,
    pub mcp: Option<McpServer>,
    pub platform: DangerousCommandPlatform,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            stop_timeout: Duration::from_secs(5),
            settings: ThreadSettings::default(),
            fake_args: Vec::new(),
            mcp: None,
            platform: DangerousCommandPlatform::Posix,
        }
    }
}

pub struct Harness {
    pub root: TempDir,
    pub hub: Hub,
    pub store: StoreThread,
    pub usage: UsageTracker,
    clock: Arc<SwitchClock>,
    pub provider: CodexProvider,
    pub scheduler: SchedulerState,
    pub thread_id: ThreadId,
    store_runner: std::thread::JoinHandle<()>,
    events: EventFeed,
    control: Option<Control>,
    pub control_file: PathBuf,
    next_control_id: u64,
}

pub struct SwitchClock(Mutex<Arc<dyn Clock>>);

impl Default for SwitchClock {
    fn default() -> SwitchClock {
        SwitchClock(Mutex::new(Arc::new(SystemClock)))
    }
}

impl SwitchClock {
    fn current(&self) -> Arc<dyn Clock> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Clock for SwitchClock {
    fn now(&self) -> SystemTime {
        self.current().now()
    }

    fn sleep_until(&self, at: SystemTime) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.current().sleep_until(at)
    }
}

impl Harness {
    pub fn use_clock(&self, clock: Arc<dyn Clock>) {
        *self.clock.0.lock().unwrap_or_else(PoisonError::into_inner) = clock;
    }
}

pub fn codex_only(codex: CodexProvider) -> Providers {
    Providers {
        codex: Ok(codex),
        claude: Err("Claude is not running in this test".to_owned()),
    }
}

struct Control {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

impl Harness {
    pub async fn start(options: Options) -> Harness {
        let root = tempfile::tempdir().unwrap();
        Self::start_in(root, options, None).await
    }

    pub async fn start_in(root: TempDir, options: Options, thread_id: Option<ThreadId>) -> Harness {
        let env = TestEnv::open(root, thread_id, "codex", options.settings.clone());
        let clock = Arc::new(SwitchClock::default());
        let usage = UsageTracker::with_clock(clock.clone());
        let control_file = env.root.path().join(format!("control-{}", uuid_like()));
        let server_folder = env.root.path().join("server");
        std::fs::create_dir_all(&server_folder).unwrap();
        let mut extra_args = vec!["--control-file".into(), control_file.clone().into()];
        extra_args.extend(options.fake_args);
        let settings = CodexSettings {
            program: fake_agents::executable("fake-codex"),
            extra_args,
            env_set: Vec::new(),
            server_folder,
            protected: ProtectedFolders::new(env.root.path().join("kratos"), None, None),
            stop_timeout: options.stop_timeout,
            request_timeout: Duration::from_secs(10),
            platform: options.platform,
            mcp: options.mcp,
        };
        let (limit_stops, stops) = mpsc::unbounded_channel();
        let provider = codex::start(
            settings,
            env.hub.clone(),
            env.store.clone(),
            usage.clone(),
            limit_stops,
        )
        .await
        .unwrap();
        let events = EventFeed::new(
            env.hub
                .follow(env.thread_id.clone(), Seq::BEFORE_FIRST)
                .await
                .unwrap(),
        );
        Harness {
            root: env.root,
            hub: env.hub,
            store: env.store,
            usage,
            clock,
            provider,
            scheduler: SchedulerState::Stopped(stops),
            thread_id: env.thread_id,
            store_runner: env.store_runner,
            events,
            control: None,
            control_file,
            next_control_id: 0,
        }
    }

    pub async fn stop(self) -> (TempDir, ThreadId) {
        self.provider.shutdown().await;
        let Harness {
            root,
            hub,
            store,
            provider,
            scheduler,
            thread_id,
            store_runner,
            events,
            ..
        } = self;
        drop(provider);
        wait_store_stopped(hub, store, events, scheduler, store_runner).await;
        (root, thread_id)
    }

    pub fn folder(&self) -> PathBuf {
        self.root.path().join("project")
    }

    pub async fn send(&self, id: &str, text: &str) -> Sent {
        self.send_as(id, text, MessageOrigin::User).await
    }

    pub async fn send_as(&self, id: &str, text: &str, origin: MessageOrigin) -> Sent {
        self.provider
            .send(
                self.thread_id.clone(),
                message_id(id),
                text_input(text),
                origin,
            )
            .await
            .unwrap()
    }

    pub async fn start_scheduler(&mut self, clock: Arc<dyn Clock>) -> SchedulerHandle {
        self.use_clock(clock);
        self.scheduler
            .start(
                self.hub.clone(),
                self.store.clone(),
                self.usage.clone(),
                codex_only(self.provider.clone()),
            )
            .await
    }

    pub async fn another_thread(&self, name: &str) -> ThreadId {
        create_another_thread(&self.store, self.root.path(), "codex", name).await
    }

    pub async fn control(&mut self, method: &str, params: Value) -> Value {
        let answer = self.try_control(method, params).await;
        match answer.get("error") {
            Some(error) => panic!("{method} failed: {error}"),
            None => answer["result"].clone(),
        }
    }

    async fn control_request(&mut self, request: ControlRequest) {
        self.control(request.method, request.params).await;
    }

    pub async fn try_control(&mut self, method: &str, params: Value) -> Value {
        self.next_control_id += 1;
        let id = self.next_control_id;
        let control = self.connect().await;
        let line = format!(
            "{}\n",
            json!({ "id": id, "method": method, "params": params })
        );
        control.writer.write_all(line.as_bytes()).await.unwrap();
        let mut answer = String::new();
        tokio::time::timeout(WAIT, control.reader.read_line(&mut answer))
            .await
            .expect("the fake answers its control requests")
            .unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    pub async fn exit_fake(&mut self, code: i32) {
        let control = self.connect().await;
        let line = format!(
            "{}\n",
            json!({ "id": 0, "method": "test/exit", "params": { "code": code } })
        );
        control.writer.write_all(line.as_bytes()).await.unwrap();
        let mut rest = String::new();
        let closed = tokio::time::timeout(WAIT, control.reader.read_line(&mut rest)).await;
        let disconnected = match &closed {
            Ok(Ok(0)) => true,
            Ok(Err(error)) => error.kind() == std::io::ErrorKind::ConnectionReset,
            _ => false,
        };
        assert!(disconnected, "the fake exits without answering: {closed:?}");
        assert!(rest.is_empty(), "the fake unexpectedly answered: {rest}");
        self.control = None;
    }

    async fn connect(&mut self) -> &mut Control {
        if self.control.is_none() {
            let control_file = self.control_file.clone();
            let port = tokio::task::spawn_blocking(move || {
                codex_control::wait_for_port(&control_file, WAIT)
            })
            .await
            .expect("the port wait task finishes")
            .expect("fake-codex never started");
            let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let (reader, writer) = stream.into_split();
            self.control = Some(Control {
                reader: BufReader::new(reader),
                writer,
            });
        }
        self.control.as_mut().expect("connected above")
    }

    async fn on_fake(port: u16, method: &str, params: Value) -> Option<Value> {
        fake_rpc(port, method, params).await
    }

    pub async fn turn_requests(&mut self) -> Vec<Value> {
        let mut requests = Vec::new();
        for port in codex_control::every_port(&self.control_file) {
            if let Some(Value::Array(held)) =
                Self::on_fake(port, "test/turnRequests", json!({})).await
            {
                requests.extend(held);
            }
        }
        requests.sort_by_key(|request| {
            request["receivedAt"]
                .as_str()
                .and_then(|at| at.parse::<u128>().ok())
                .unwrap_or_default()
        });
        requests
    }

    pub async fn held(&mut self, method: &str, count: usize) -> Vec<Value> {
        poll_until_ctx(self, async |harness| {
            let matching: Vec<Value> = harness
                .turn_requests()
                .await
                .into_iter()
                .filter(|request| request["method"] == method)
                .collect();
            if matching.len() >= count {
                Ok(matching)
            } else {
                Err(format!(
                    "the fakes hold {} {method} requests, not {count}",
                    matching.len()
                ))
            }
        })
        .await
    }

    pub async fn fake_of(&self, message_id: &str) -> u16 {
        poll_until(|| async {
            for port in codex_control::every_port(&self.control_file) {
                let held = Self::on_fake(port, "test/turnRequests", json!({})).await;
                let started = held.as_ref().and_then(Value::as_array).is_some_and(|held| {
                    held.iter().any(|request| {
                        request["method"] == "turn/start"
                            && request["params"]["clientUserMessageId"] == message_id
                    })
                });
                if started {
                    return Ok(port);
                }
            }
            Err(format!("no fake holds the start of {message_id}"))
        })
        .await
    }

    pub async fn control_at(&self, port: u16, request: ControlRequest) -> Value {
        Self::on_fake(port, request.method, request.params)
            .await
            .expect("the fake answers")
    }

    pub async fn settle_start_everywhere(&mut self, turn_id: &str, status: &str) {
        let arrived = |request: &Value| {
            request["receivedAt"]
                .as_str()
                .and_then(|at| at.parse::<u128>().ok())
                .unwrap_or_default()
        };
        let mut oldest: Option<(u128, u16)> = None;
        for port in codex_control::every_port(&self.control_file) {
            let held = Self::on_fake(port, "test/heldNow", json!({})).await;
            let first = held.as_ref().and_then(Value::as_array).and_then(|held| {
                held.iter()
                    .filter(|request| request["method"] == "turn/start")
                    .map(arrived)
                    .min()
            });
            if let Some(at) = first
                && oldest.is_none_or(|(oldest_at, _)| at < oldest_at)
            {
                oldest = Some((at, port));
            }
        }
        let (_, port) = oldest.expect("a fake still holds a turn/start");
        let request = codex_control::settle_start(turn_id, status, None);
        Self::on_fake(port, request.method, request.params).await;
    }

    pub async fn settle_start(&mut self, turn_id: &str, status: &str) {
        let request = codex_control::settle_start(turn_id, status, None);
        self.control_request(request).await;
    }

    pub async fn settle(&mut self, method: &str, result: Value) {
        let request = codex_control::settle(method, result, None);
        self.control_request(request).await;
    }

    pub async fn refuse(&mut self, method: &str, code: i64, error: &str) {
        let request = codex_control::refuse(method, code, error);
        self.control_request(request).await;
    }

    pub async fn running_turn(&mut self, id: &str, turn_id: &str) {
        self.running_turn_as(id, turn_id, MessageOrigin::User).await;
    }

    pub async fn running_turn_as(&mut self, id: &str, turn_id: &str, origin: MessageOrigin) {
        self.send_as(id, "work", origin).await;
        poll_until_ctx(self, async |harness| {
            let started = harness
                .turn_requests()
                .await
                .iter()
                .any(|request| request["params"]["clientUserMessageId"] == id);
            if started {
                Ok(())
            } else {
                Err(format!("{id} never started"))
            }
        })
        .await;
        self.settle_start(turn_id, "inProgress").await;
        self.wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
            .await;
    }

    pub async fn ask(&mut self, request_id: &str, method: &str, params: Value) {
        let request = codex_control::ask(Some(request_id.into()), method, params);
        self.control_request(request).await;
    }

    pub async fn emit(&mut self, method: &str, params: Value) {
        self.control_request(codex_control::emit(method, params))
            .await;
    }

    pub async fn complete(&mut self, native_id: &str, turn_id: &str, status: &str) {
        let request = codex_control::complete(native_id, turn_id, status);
        self.control_request(request).await;
    }

    pub async fn next_event(&mut self) -> ThreadEvent {
        self.events.next_event().await
    }

    pub async fn wait_for(
        &mut self,
        wanted: impl FnMut(&ThreadEventBody) -> bool,
    ) -> ThreadEventBody {
        self.events.wait_for(wanted).await
    }

    pub async fn next_continuation(&mut self) -> Continuation {
        self.events.next_continuation().await
    }

    pub async fn details(&self) -> ThreadDetails {
        thread_details(&self.store, &self.thread_id).await
    }

    pub async fn message(&self, id: &str) -> Message {
        stored_message(&self.store, &self.thread_id, id).await
    }

    pub async fn answers(&mut self) -> Vec<Value> {
        self.control("test/answers", json!({}))
            .await
            .as_array()
            .unwrap()
            .clone()
    }

    pub async fn answered(&mut self, count: usize) -> Vec<Value> {
        poll_until_ctx(self, async |harness| {
            let answers = harness.answers().await;
            if answers.len() >= count {
                Ok(answers)
            } else {
                Err(format!("{} answers, not {count}", answers.len()))
            }
        })
        .await
    }
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[tokio::test]
async fn an_exited_fake_leaves_no_control_port_to_read() {
    let mut harness = Harness::start(Options::default()).await;
    harness.send("a", "first").await;
    harness.held("turn/start", 1).await;

    harness.exit_fake(1).await;

    let left = codex_control::read_port(&harness.control_file);
    assert!(
        left.is_err(),
        "the dead fake's port is still readable: {left:?}"
    );
}
