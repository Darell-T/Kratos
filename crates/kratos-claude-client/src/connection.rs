use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use kratos_process::OwnedChild;
use kratos_process::output::{self, Line};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::launch::spawn;
use crate::{
    ControlRequest, Initialize, Initialized, Launch, ParseError, StreamMessage, UsageRead,
};

const LINE_CLAUDE_SENT_FOR_AN_EDIT_OF_A_3_MB_FILE: usize = 3_082_014;
pub const MAX_LINE_BYTES: usize = 256 * 1024 * 1024;
const _: () = assert!(MAX_LINE_BYTES > LINE_CLAUDE_SENT_FOR_AN_EDIT_OF_A_3_MB_FILE);
const QUEUE_CAPACITY: usize = 256;
const STDERR_BYTES_KEPT: usize = 16 * 1024;
const STDERR_LINES_KEPT: usize = 20;

#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Control {
    Initialize(Initialize),
    Interrupt,
    GetUsage,
    #[cfg(feature = "test-util")]
    Raw(Value),
}

impl Control {
    fn subtype(&self) -> &str {
        match self {
            Self::Initialize(_) => "initialize",
            Self::Interrupt => "interrupt",
            Self::GetUsage => "get_usage",
            #[cfg(feature = "test-util")]
            Self::Raw(body) => body["subtype"].as_str().unwrap_or("unknown"),
        }
    }

    fn into_wire(self) -> Value {
        let subtype = self.subtype().to_owned();
        let mut body = match self {
            Self::Initialize(initialize) => {
                serde_json::to_value(initialize).expect("initialize fields serialize")
            }
            Self::Interrupt => json!({}),
            Self::GetUsage => json!({ "skip_behaviors": true }),
            #[cfg(feature = "test-util")]
            Self::Raw(body) => body,
        };
        body["subtype"] = json!(subtype);
        body
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExitCause {
    ReplyQueueFull,
}

impl std::fmt::Display for ExitCause {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReplyQueueFull => {
                formatter.write_str("too many reverse controls were waiting for an answer")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    pub stderr: Vec<String>,
    pub cause: Option<ExitCause>,
}

impl std::fmt::Display for Exit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(code) => write!(formatter, "Claude exited (code {code})")?,
            None => formatter.write_str("Claude exited (code unknown)")?,
        }
        if let Some(cause) = self.cause {
            write!(formatter, " after Kratos ended it, because {cause}")?;
        }
        if let Some(last) = self.stderr.last() {
            write!(formatter, ": {last}")?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum Incoming {
    Message(StreamMessage),
    Control(IncomingControl),
    Cancelled { id: String },
    Oversized { bytes: usize },
    Unreadable(ParseError),
    Exited(Exit),
}

#[derive(Debug)]
pub struct IncomingControl {
    pub id: String,
    pub request: ControlRequest,
    responder: Option<Responder>,
}

impl IncomingControl {
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.responder
            .as_ref()
            .is_some_and(|responder| responder.shared.state().awaiting_answer.contains(&self.id))
    }
    #[must_use]
    pub fn answer(mut self, body: Value) -> bool {
        self.respond(Ok(body))
    }

    #[must_use]
    pub fn fail(mut self, error: &str) -> bool {
        self.respond(Err(error.to_owned()))
    }

    fn respond(&mut self, outcome: Result<Value, String>) -> bool {
        let responder = self
            .responder
            .take()
            .expect("each incoming control is consumed once");
        responder.send(&self.id, outcome)
    }
}

impl Drop for IncomingControl {
    fn drop(&mut self) {
        if let Some(responder) = self.responder.take() {
            let outcome = if matches!(self.request, ControlRequest::HookCallback(_)) {
                Ok(json!({ "continue": false, "stopReason": "Kratos dropped the hook unanswered" }))
            } else {
                Err("Kratos dropped the control unanswered".to_owned())
            };
            responder.send(&self.id, outcome);
        }
    }
}

#[derive(Debug)]
struct Responder {
    shared: Arc<Shared>,
    permit: mpsc::OwnedPermit<String>,
}

impl Responder {
    fn send(self, id: &str, outcome: Result<Value, String>) -> bool {
        if !self.shared.state().awaiting_answer.remove(id) {
            return false;
        }
        let response = match outcome {
            Ok(body) => json!({"subtype":"success", "request_id":id, "response":body}),
            Err(error) => json!({"subtype":"error", "request_id":id, "error":error}),
        };
        self.permit
            .send(json!({"type":"control_response", "response":response}).to_string());
        true
    }
}

#[derive(Clone, Debug)]
pub struct Claude {
    shared: Arc<Shared>,
    _lease: Arc<Lease>,
}

#[derive(Debug)]
struct Lease {
    shared: Arc<Shared>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.shared.shutdown(Duration::ZERO);
    }
}

#[derive(Debug)]
struct Shared {
    writer: mpsc::Sender<String>,
    next_id: AtomicU64,
    state: Mutex<State>,
    control_slots: Arc<Semaphore>,
    close: watch::Sender<Option<Duration>>,
    exited: watch::Receiver<Option<Exit>>,
    control_timeout: Duration,
    close_timeout: Duration,
    max_line_bytes: usize,
}

#[derive(Debug)]
enum Lifecycle {
    Starting {
        startup: mpsc::UnboundedSender<IncomingControl>,
    },
    Running,
    Closing {
        cause: Option<ExitCause>,
    },
    Exited(Exit),
}

#[derive(Debug)]
struct State {
    lifecycle: Lifecycle,
    pending: HashMap<String, oneshot::Sender<Result<Value, RequestError>>>,
    awaiting_answer: HashSet<String>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("Claude connection state lock poisoned")
    }

    fn running(state: &State) -> Result<(), RequestError> {
        match &state.lifecycle {
            Lifecycle::Starting { .. } | Lifecycle::Running => Ok(()),
            Lifecycle::Closing { .. } => Err(RequestError::Closing),
            Lifecycle::Exited(exit) => Err(RequestError::Exited(exit.clone())),
        }
    }

    fn shutdown(&self, timeout: Duration) {
        self.close_within(timeout, None);
    }

    fn end_because(&self, cause: ExitCause) {
        self.close_within(Duration::ZERO, Some(cause));
    }

    fn close_within(&self, timeout: Duration, cause: Option<ExitCause>) {
        let mut state = self.state();
        match &mut state.lifecycle {
            Lifecycle::Closing { cause: kept } => *kept = kept.or(cause),
            Lifecycle::Exited(_) => {}
            starting_or_running => *starting_or_running = Lifecycle::Closing { cause },
        }
        self.close.send_if_modified(|value| {
            if value.is_none() {
                *value = Some(timeout);
                true
            } else {
                false
            }
        });
    }

    fn finish(&self, code: Option<i32>, stderr: Vec<String>) -> Exit {
        self.control_slots.close();
        let (exit, pending) = {
            let mut state = self.state();
            let cause = match state.lifecycle {
                Lifecycle::Closing { cause } => cause,
                _ => None,
            };
            let exit = Exit {
                code,
                stderr,
                cause,
            };
            state.lifecycle = Lifecycle::Exited(exit.clone());
            state.awaiting_answer.clear();
            (exit, std::mem::take(&mut state.pending))
        };
        for sender in pending.into_values() {
            let _ = sender.send(Err(RequestError::Exited(exit.clone())));
        }
        exit
    }
}

struct PendingGuard {
    shared: Arc<Shared>,
    id: String,
    _slot: OwnedSemaphorePermit,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.shared.state().pending.remove(&self.id);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error("Claude {subtype} timed out after {} ms; outcome is unknown", .after.as_millis())]
    Timeout { subtype: String, after: Duration },
    #[error("Claude rejected the control: {0}")]
    Rejected(String),
    #[error("Claude connection is closing")]
    Closing,
    #[error("{0}")]
    Exited(Exit),
    #[error("invalid user message uuid: {0}")]
    InvalidUuid(#[source] uuid::Error),
    #[error("cannot read Claude response: {0}")]
    Unreadable(#[from] ParseError),
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("cannot start Claude executable {}: {source}", .program.display())]
    Spawn {
        program: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Claude did not complete initialization: {0}")]
    Initialize(#[source] RequestError),
}

pub async fn connect(
    launch: Launch,
    initialize: Initialize,
    mut on_startup_control: impl FnMut(IncomingControl),
) -> Result<(Claude, mpsc::Receiver<Incoming>, Initialized), ConnectError> {
    let mut child = spawn(&launch)?;
    let stdin = child.take_stdin().expect("stdin was piped");
    let stdout = child.take_stdout().expect("stdout was piped");
    let stderr = child.take_stderr().expect("stderr was piped");
    let (writer, writes) = mpsc::channel(QUEUE_CAPACITY);
    let (incoming_sender, incoming) = mpsc::channel(QUEUE_CAPACITY);
    let (startup_sender, mut startup) = mpsc::unbounded_channel();
    let (close, close_requested) = watch::channel(None);
    let (exit_sender, exited) = watch::channel(None);
    let shared = Arc::new(Shared {
        writer,
        next_id: AtomicU64::new(1),
        state: Mutex::new(State {
            lifecycle: Lifecycle::Starting {
                startup: startup_sender,
            },
            pending: HashMap::new(),
            awaiting_answer: HashSet::new(),
        }),
        control_slots: Arc::new(Semaphore::new(QUEUE_CAPACITY)),
        close,
        exited,
        control_timeout: launch.control_timeout,
        close_timeout: launch.close_timeout,
        max_line_bytes: launch.max_line_bytes,
    });
    let claude = Claude {
        shared: shared.clone(),
        _lease: Arc::new(Lease {
            shared: shared.clone(),
        }),
    };
    let stderr = tokio::spawn(keep_stderr(stderr));
    tokio::spawn(write_lines(
        shared.clone(),
        stdin,
        writes,
        close_requested.clone(),
    ));
    tokio::spawn(keep(
        shared.clone(),
        child,
        stderr,
        close_requested,
        exit_sender,
    ));
    tokio::spawn(read(shared.clone(), stdout, incoming_sender));
    let initialized = {
        let reply = claude.control(Control::Initialize(initialize));
        tokio::pin!(reply);
        loop {
            tokio::select! {
                reply = &mut reply => break reply.and_then(|raw| Initialized::parse(raw).map_err(RequestError::from)),
                Some(control) = startup.recv() => on_startup_control(control),
            }
        }
    };
    {
        let mut state = shared.state();
        if matches!(state.lifecycle, Lifecycle::Starting { .. }) {
            state.lifecycle = Lifecycle::Running;
        }
    }
    while let Ok(control) = startup.try_recv() {
        on_startup_control(control);
    }
    match initialized {
        Ok(initialized) => Ok((claude, incoming, initialized)),
        Err(error) => {
            claude.close().await;
            Err(ConnectError::Initialize(error))
        }
    }
}

impl Claude {
    pub async fn send(&self, uuid: &str, content: Value) -> Result<(), RequestError> {
        uuid::Uuid::parse_str(uuid).map_err(RequestError::InvalidUuid)?;
        let permit = self
            .shared
            .writer
            .reserve()
            .await
            .map_err(|_| self.ended())?;
        Shared::running(&self.shared.state())?;
        permit.send(json!({"type":"user", "uuid":uuid, "message":{"role":"user", "content":content}, "parent_tool_use_id":null}).to_string());
        Ok(())
    }

    pub async fn control(&self, control: Control) -> Result<Value, RequestError> {
        self.control_within(control, self.shared.control_timeout)
            .await
    }

    pub async fn control_within(
        &self,
        control: Control,
        timeout: Duration,
    ) -> Result<Value, RequestError> {
        let subtype = control.subtype().to_owned();
        match tokio::time::timeout_at(Instant::now() + timeout, self.request(control.into_wire()))
            .await
        {
            Ok(reply) => reply,
            Err(_) => Err(RequestError::Timeout {
                subtype,
                after: timeout,
            }),
        }
    }

    async fn request(&self, request: Value) -> Result<Value, RequestError> {
        let slot = self
            .shared
            .control_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| self.ended())?;
        let permit = self
            .shared
            .writer
            .reserve()
            .await
            .map_err(|_| self.ended())?;
        let id = format!(
            "kratos-{}",
            self.shared.next_id.fetch_add(1, Ordering::Relaxed)
        );
        let (sender, reply) = oneshot::channel();
        {
            let mut state = self.shared.state();
            Shared::running(&state)?;
            state.pending.insert(id.clone(), sender);
        }
        let _guard = PendingGuard {
            shared: self.shared.clone(),
            id: id.clone(),
            _slot: slot,
        };
        permit.send(
            json!({"type":"control_request", "request_id":id, "request":request}).to_string(),
        );
        reply.await.unwrap_or_else(|_| Err(self.ended()))
    }

    pub async fn usage(&self) -> Result<UsageRead, RequestError> {
        let answer = self.control(Control::GetUsage).await?;
        serde_json::from_value(answer)
            .map_err(|error| RequestError::Unreadable(ParseError::Json(error)))
    }

    pub async fn interrupt(&self) -> Result<Value, RequestError> {
        self.control(Control::Interrupt).await
    }

    fn ended(&self) -> RequestError {
        match &self.shared.state().lifecycle {
            Lifecycle::Exited(exit) => RequestError::Exited(exit.clone()),
            _ => RequestError::Closing,
        }
    }

    pub async fn close(&self) {
        self.shared.shutdown(self.shared.close_timeout);
        let mut exited = self.shared.exited.clone();
        let _ = exited.wait_for(Option::is_some).await;
    }
}

async fn write_lines(
    shared: Arc<Shared>,
    mut stdin: ChildStdin,
    mut writes: mpsc::Receiver<String>,
    mut close: watch::Receiver<Option<Duration>>,
) {
    loop {
        let line = tokio::select! {
            biased;
            _ = close.wait_for(Option::is_some) => return,
            line = writes.recv() => match line { Some(line) => line, None => return },
        };
        let write = async {
            stdin.write_all(line.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await
        };
        tokio::select! {
            biased;
            _ = close.wait_for(Option::is_some) => return,
            result = write => if result.is_err() { shared.shutdown(Duration::ZERO); return; },
        }
    }
}

async fn keep_stderr(mut stderr: ChildStderr) -> Vec<String> {
    let mut kept = VecDeque::with_capacity(STDERR_BYTES_KEPT);
    let mut buffer = [0; 4096];
    loop {
        match stderr.read(&mut buffer).await {
            Ok(0) => break,
            Ok(count) => {
                kept.extend(&buffer[..count]);
                let excess = kept.len().saturating_sub(STDERR_BYTES_KEPT);
                kept.drain(..excess);
            }
            Err(error) => {
                let message = format!("cannot read Claude stderr: {error}");
                kept.extend(message.bytes());
                break;
            }
        }
    }
    let bytes: Vec<u8> = kept.into_iter().collect();
    let mut lines: Vec<String> = String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .take(STDERR_LINES_KEPT)
        .map(str::to_owned)
        .collect();
    lines.reverse();
    lines
}

async fn keep(
    shared: Arc<Shared>,
    mut child: OwnedChild,
    stderr: tokio::task::JoinHandle<Vec<String>>,
    mut close: watch::Receiver<Option<Duration>>,
    exited: watch::Sender<Option<Exit>>,
) {
    let status = tokio::select! {
        status = child.wait() => status,
        _ = async { let _ = close.wait_for(Option::is_some).await; } => {
            let timeout = (*close.borrow()).unwrap_or(Duration::ZERO);
            match tokio::time::timeout(timeout, child.wait()).await {
                Ok(status) => status,
                Err(_) => { let _ = child.end_tree(); child.wait().await }
            }
        }
    };
    let _ = child.end_tree();
    let mut stderr = stderr
        .await
        .unwrap_or_else(|error| vec![format!("Claude stderr task failed: {error}")]);
    let code = match status {
        Ok(status) => status.code(),
        Err(error) => {
            stderr.push(format!("cannot wait for Claude: {error}"));
            None
        }
    };
    let exit = shared.finish(code, stderr);
    shared.close.send_replace(Some(Duration::ZERO));
    exited.send_replace(Some(exit));
}

async fn read(shared: Arc<Shared>, stdout: ChildStdout, incoming: mpsc::Sender<Incoming>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let event = match output::read_line(&mut reader, shared.max_line_bytes).await {
            Ok(Line::Eof) => break,
            Ok(Line::Oversized(bytes)) => Some(Incoming::Oversized { bytes }),
            Ok(Line::Data(line)) => match serde_json::from_slice::<Value>(&line) {
                Ok(message) => dispatch(&shared, message).await,
                Err(error) => Some(Incoming::Unreadable(ParseError::Json(error))),
            },
            Err(error) => {
                shared.shutdown(Duration::ZERO);
                eprintln!("Claude stdout failed: {error}");
                break;
            }
        };
        if let Some(event) = event
            && incoming.send(event).await.is_err()
        {
            shared.shutdown(Duration::ZERO);
            return;
        }
    }
    shared.shutdown(shared.close_timeout);
    let mut exited = shared.exited.clone();
    let exit = exited
        .wait_for(Option::is_some)
        .await
        .ok()
        .and_then(|exit| exit.clone());
    if let Some(exit) = exit {
        let _ = incoming.send(Incoming::Exited(exit)).await;
    }
}

async fn dispatch(shared: &Arc<Shared>, message: Value) -> Option<Incoming> {
    match message["type"].as_str() {
        Some("control_response") => {
            settle(shared, &message["response"]);
            None
        }
        Some("control_cancel_request") => {
            let id = message["request_id"].as_str()?;
            shared
                .state()
                .awaiting_answer
                .remove(id)
                .then(|| Incoming::Cancelled { id: id.to_owned() })
        }
        Some("control_request") => reverse_control(shared, message),
        _ => Some(match StreamMessage::parse(message) {
            Ok(message) => Incoming::Message(message),
            Err(error) => Incoming::Unreadable(error),
        }),
    }
}

fn settle(shared: &Shared, response: &Value) {
    let Some(id) = response["request_id"].as_str() else {
        return;
    };
    let Some(sender) = shared.state().pending.remove(id) else {
        return;
    };
    let result = match response["subtype"].as_str() {
        Some("success") => Ok(response.get("response").cloned().unwrap_or(Value::Null)),
        Some("error") => Err(RequestError::Rejected(
            response["error"]
                .as_str()
                .unwrap_or("unreadable Claude control error")
                .to_owned(),
        )),
        _ => Err(RequestError::Rejected(
            "unreadable Claude control response subtype".to_owned(),
        )),
    };
    let _ = sender.send(result);
}

fn reverse_control(shared: &Arc<Shared>, message: Value) -> Option<Incoming> {
    let Some(id) = message["request_id"].as_str().map(str::to_owned) else {
        return Some(Incoming::Unreadable(ParseError::MissingRequestId));
    };
    let permit = match shared.writer.clone().try_reserve_owned() {
        Ok(permit) => permit,
        Err(_) => {
            shared.end_because(ExitCause::ReplyQueueFull);
            return None;
        }
    };
    let request = ControlRequest::parse(message["request"].clone());
    let mut state = shared.state();
    if Shared::running(&state).is_err() || !state.awaiting_answer.insert(id.clone()) {
        return None;
    }
    let request =
        match request {
            Ok(request) => request,
            Err(error) => {
                drop(state);
                Responder {
                shared: shared.clone(),
                permit,
            }
            .send(&id, if message["request"]["subtype"] == "hook_callback" {
                Ok(json!({ "continue": false, "stopReason": "Kratos could not read the hook" }))
            } else { Err(error.to_string()) });
                return Some(Incoming::Unreadable(error));
            }
        };
    let control = IncomingControl {
        id,
        request,
        responder: Some(Responder {
            shared: shared.clone(),
            permit,
        }),
    };
    if let ControlRequest::Unsupported { subtype } = &control.request {
        let error = format!("unsupported Claude control subtype: {subtype}");
        drop(state);
        let _ = control.fail(&error);
        return None;
    }
    if let Lifecycle::Starting { startup } = &state.lifecycle {
        let _ = startup.send(control);
        return None;
    }
    drop(state);
    Some(Incoming::Control(control))
}
