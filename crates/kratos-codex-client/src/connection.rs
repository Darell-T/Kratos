use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kratos_process::OwnedChild;
use kratos_process::output::{self, Line};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot, watch};

use crate::locate::INSTALL_COMMAND;
use crate::protocol::{Method, Notification, ServerRequest, ServerResponse, Unhandled, methods};
use crate::{INTERNAL_ERROR, INVALID_PARAMS, METHOD_NOT_FOUND, types};

const INCOMING_CAPACITY: usize = 256;
const STDERR_LINES_KEPT: usize = 20;

#[derive(Clone, Debug)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env_remove: Vec<OsString>,
    pub env_set: Vec<(OsString, OsString)>,
    pub client_info: types::ClientInfo,
    pub request_timeout: Duration,
    pub close_timeout: Duration,
    pub max_line_bytes: usize,
}

const HISTORY_REPLY_CODEX_SENT_FOR_A_13_MB_SESSION: usize = 3_195_219;
pub const MAX_LINE_BYTES: usize = 256 * 1024 * 1024;
const _: () = assert!(MAX_LINE_BYTES > HISTORY_REPLY_CODEX_SENT_FOR_A_13_MB_SESSION);

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(i64),
    Text(String),
}

impl fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RequestId::Number(number) => write!(formatter, "{number}"),
            RequestId::Text(text) => formatter.write_str(text),
        }
    }
}

impl From<&types::RequestId> for RequestId {
    fn from(id: &types::RequestId) -> RequestId {
        match id {
            types::RequestId::Int64(number) => RequestId::Number(*number),
            types::RequestId::String(text) => RequestId::Text(text.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    pub stderr: Vec<String>,
}

impl fmt::Display for Exit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(formatter, "Codex exited (code {code})")?,
            None => formatter.write_str("Codex exited (code unknown)")?,
        }
        if let Some(last) = self.stderr.last() {
            write!(formatter, ": {last}")?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum Incoming {
    Notification(Notification),
    Request(IncomingRequest),
    Exited(Exit),
}

#[derive(Debug)]
pub struct IncomingRequest {
    pub id: RequestId,
    pub request: ServerRequest,
    responder: Option<Responder>,
}

impl IncomingRequest {
    pub fn answer(mut self, response: ServerResponse) -> bool {
        let responder = self.responder.take().expect("answered at most once");
        if response.method() != self.request.method() {
            let message = format!(
                "Kratos answered {} with an answer to {}",
                self.request.method(),
                response.method()
            );
            responder.send(&self.id, Err((INTERNAL_ERROR, message)));
            return false;
        }
        let result = serde_json::to_value(&response).expect("answer types serialize");
        responder.send(&self.id, Ok(result))
    }

    pub fn fail(mut self, code: i64, message: &str) -> bool {
        let responder = self.responder.take().expect("answered at most once");
        responder.send(&self.id, Err((code, message.to_owned())))
    }
}

impl Drop for IncomingRequest {
    fn drop(&mut self) {
        if let Some(responder) = self.responder.take() {
            responder.send(
                &self.id,
                Err((
                    INTERNAL_ERROR,
                    "Kratos dropped the request unanswered".to_owned(),
                )),
            );
        }
    }
}

#[derive(Debug)]
struct Responder {
    shared: Arc<Shared>,
}

impl Responder {
    fn send(&self, id: &RequestId, outcome: Result<Value, (i64, String)>) -> bool {
        if !self.shared.state().awaiting_answer.remove(id) {
            return false;
        }
        let message = match outcome {
            Ok(result) => json!({ "id": id, "result": result }),
            Err((code, message)) => error_reply(id, code, &message),
        };
        self.shared.write(&message)
    }
}

fn error_reply(id: &RequestId, code: i64, message: &str) -> Value {
    json!({ "id": id, "error": { "code": code, "message": message } })
}

#[derive(Clone, Debug)]
pub struct Codex {
    shared: Arc<Shared>,
    close: Arc<Mutex<Option<oneshot::Sender<Duration>>>>,
}

#[derive(Debug)]
struct Shared {
    writer: mpsc::UnboundedSender<Write>,
    next_id: AtomicI64,
    state: Mutex<State>,
    request_timeout: Duration,
    close_timeout: Duration,
    tree_ended: watch::Receiver<bool>,
}

#[derive(Debug, Default)]
struct State {
    awaiting_reply: HashMap<i64, oneshot::Sender<Result<Value, RequestError>>>,
    awaiting_answer: HashSet<RequestId>,
    ended: Option<Exit>,
}

#[derive(Debug)]
enum Write {
    Line(String),
    Close,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self, message: &Value) -> bool {
        let line = serde_json::to_string(message).expect("a JSON value serializes");
        self.writer.send(Write::Line(line)).is_ok()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error("{message}")]
    Rpc { code: i64, message: String },
    #[error("Codex {method} timed out after {} ms", .after.as_millis())]
    Timeout { method: String, after: Duration },
    #[error("{0}")]
    Exited(Exit),
    #[error("Codex answered {method} with a result this build cannot read: {error}")]
    Unreadable { method: String, error: String },
}

impl RequestError {
    pub fn is_missing_rollout(&self) -> bool {
        matches!(self, Self::Rpc { code: crate::INVALID_REQUEST, message }
            if message.strip_prefix("no rollout found for thread id ").is_some_and(|id|
                !id.is_empty() && !id.contains(char::is_whitespace)))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error(
        "Could not find {}. Install Codex with \"{INSTALL_COMMAND}\" or set CODEX_EXE.",
        .0.display()
    )]
    NotFound(PathBuf),
    #[error("cannot start {}: {source}", .program.display())]
    Spawn {
        program: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Codex did not complete the handshake: {0}")]
    Handshake(#[source] RequestError),
}

pub async fn connect(
    launch: Launch,
    capabilities: types::InitializeCapabilities,
) -> Result<(Codex, mpsc::Receiver<Incoming>), ConnectError> {
    let mut child = spawn(&launch)?;
    let stdin = child.take_stdin().expect("stdin is piped");
    let stdout = child.take_stdout().expect("stdout is piped");
    let stderr = child.take_stderr().expect("stderr is piped");

    let (writer, writes) = mpsc::unbounded_channel();
    let (tree_ended_sender, tree_ended) = watch::channel(false);
    let (close_sender, close_requested) = oneshot::channel();
    let (incoming_sender, incoming) = mpsc::channel(INCOMING_CAPACITY);
    let shared = Arc::new(Shared {
        writer,
        next_id: AtomicI64::new(1),
        state: Mutex::new(State::default()),
        request_timeout: launch.request_timeout,
        close_timeout: launch.close_timeout,
        tree_ended,
    });
    let stderr_lines = Arc::new(Mutex::new(VecDeque::new()));

    tokio::spawn(write_lines(stdin, writes));
    tokio::spawn(keep_stderr(stderr, stderr_lines.clone()));
    let (exited_sender, exited) = oneshot::channel();
    let (unreadable_sender, unreadable) = oneshot::channel();
    tokio::spawn(keep(
        child,
        Ending {
            close_requested,
            unreadable,
        },
        tree_ended_sender,
        exited_sender,
    ));
    tokio::spawn(read(
        Reader {
            shared: shared.clone(),
            incoming: incoming_sender,
            stderr_lines,
        },
        stdout,
        Keeper {
            unreadable: unreadable_sender,
            exited,
        },
        launch.max_line_bytes,
    ));

    let codex = Codex {
        shared,
        close: Arc::new(Mutex::new(Some(close_sender))),
    };
    let params = types::InitializeParams {
        capabilities: Some(capabilities),
        client_info: launch.client_info.clone(),
    };
    match codex.request::<methods::Initialize>(&params).await {
        Ok(_) => {
            codex.shared.write(&json!({ "method": "initialized" }));
            Ok((codex, incoming))
        }
        Err(error) => {
            codex.close().await;
            Err(ConnectError::Handshake(error))
        }
    }
}

fn spawn(launch: &Launch) -> Result<OwnedChild, ConnectError> {
    let mut command = Command::new(&launch.program);
    command
        .args(&launch.args)
        .current_dir(&launch.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in &launch.env_remove {
        command.env_remove(name);
    }
    for (name, value) in &launch.env_set {
        command.env(name, value);
    }
    OwnedChild::spawn(command).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => ConnectError::NotFound(launch.program.clone()),
        _ => ConnectError::Spawn {
            program: launch.program.clone(),
            source,
        },
    })
}

impl Codex {
    pub async fn request<M: Method>(
        &self,
        params: &M::Params,
    ) -> Result<M::Response, RequestError> {
        self.request_within::<M>(params, self.shared.request_timeout)
            .await
    }

    pub async fn request_within<M: Method>(
        &self,
        params: &M::Params,
        timeout: Duration,
    ) -> Result<M::Response, RequestError> {
        let params = serde_json::to_value(params).expect("request parameters serialize");
        let result = self.request_value(M::NAME, params, timeout).await?;
        serde_json::from_value(result).map_err(|error| RequestError::Unreadable {
            method: M::NAME.to_owned(),
            error: error.to_string(),
        })
    }

    pub async fn request_value(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RequestError> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (settle, settled) = oneshot::channel();
        {
            let mut state = self.shared.state();
            if let Some(exit) = &state.ended {
                return Err(RequestError::Exited(exit.clone()));
            }
            state.awaiting_reply.insert(id, settle);
        }
        let message = json!({ "id": id, "method": method, "params": params });
        if !self.shared.write(&message) {
            self.shared.state().awaiting_reply.remove(&id);
            return Err(self.ended());
        }
        match tokio::time::timeout(timeout, settled).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_dropped)) => Err(self.ended()),
            Err(_elapsed) => {
                self.shared.state().awaiting_reply.remove(&id);
                Err(RequestError::Timeout {
                    method: method.to_owned(),
                    after: timeout,
                })
            }
        }
    }

    fn ended(&self) -> RequestError {
        let exit = self.shared.state().ended.clone().unwrap_or(Exit {
            code: None,
            stderr: Vec::new(),
        });
        RequestError::Exited(exit)
    }

    pub async fn close(&self) {
        self.close_within(self.shared.close_timeout).await;
    }

    pub async fn terminate(&self) {
        self.close_within(Duration::ZERO).await;
    }

    async fn close_within(&self, timeout: Duration) {
        let close = self
            .close
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(close) = close {
            let _ = self.shared.writer.send(Write::Close);
            let _ = close.send(timeout);
        }
        let mut tree_ended = self.shared.tree_ended.clone();
        let _ = tree_ended.wait_for(|ended| *ended).await;
    }
}

async fn write_lines(mut stdin: ChildStdin, mut writes: mpsc::UnboundedReceiver<Write>) {
    while let Some(write) = writes.recv().await {
        let Write::Line(mut line) = write else { return };
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            return;
        }
    }
}

async fn keep_stderr(stderr: ChildStderr, kept: Arc<Mutex<VecDeque<String>>>) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        eprintln!("codex: {line}");
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.len() == STDERR_LINES_KEPT {
            kept.pop_front();
        }
        kept.push_back(line);
    }
}

struct Ending {
    close_requested: oneshot::Receiver<Duration>,
    unreadable: oneshot::Receiver<()>,
}

async fn keep(
    mut child: OwnedChild,
    ending: Ending,
    tree_ended: watch::Sender<bool>,
    exited: oneshot::Sender<Option<i32>>,
) {
    let Ending {
        close_requested,
        unreadable,
    } = ending;
    let status = tokio::select! {
        status = child.wait() => status,
        Ok(()) = unreadable => {
            let _ = child.end_tree();
            child.wait().await
        }
        requested = close_requested => {
            match requested {
                Ok(timeout) => match tokio::time::timeout(timeout, child.wait()).await {
                    Ok(status) => status,
                    Err(_elapsed) => {
                        let _ = child.end_tree();
                        child.wait().await
                    }
                },
                Err(_) => {
                    let _ = child.end_tree();
                    child.wait().await
                }
            }
        }
    };
    let _ = child.end_tree();
    tree_ended.send_replace(true);
    let _ = exited.send(status.ok().and_then(|status| status.code()));
}

struct Reader {
    shared: Arc<Shared>,
    incoming: mpsc::Sender<Incoming>,
    stderr_lines: Arc<Mutex<VecDeque<String>>>,
}

struct Keeper {
    unreadable: oneshot::Sender<()>,
    exited: oneshot::Receiver<Option<i32>>,
}

async fn read(reader: Reader, stdout: ChildStdout, keeper: Keeper, max_line_bytes: usize) {
    let mut stdout = BufReader::new(stdout);
    loop {
        match Next::of(output::read_line(&mut stdout, max_line_bytes).await) {
            Next::Message(message) => reader.dispatch(message).await,
            Next::NotJson => {}
            Next::Unreadable(why) => {
                eprintln!("codex: {why}");
                let _ = keeper.unreadable.send(());
                break;
            }
            Next::End => break,
        }
    }
    let code = keeper.exited.await.unwrap_or(None);
    reader.finish(code).await;
}

enum Next {
    Message(Value),
    NotJson,
    End,
    Unreadable(String),
}

impl Next {
    fn of(line: io::Result<Line>) -> Next {
        let line = match line {
            Ok(Line::Data(line)) => line,
            Ok(Line::Eof) => return Next::End,
            Ok(Line::Oversized(bytes)) => {
                return Next::Unreadable(format!(
                    "the server wrote a line of {bytes} bytes, more than Kratos reads"
                ));
            }
            Err(error) => {
                return Next::Unreadable(format!("cannot read the server's output: {error}"));
            }
        };
        match std::str::from_utf8(&line) {
            Err(error) => Next::Unreadable(format!(
                "the server wrote a line that is not UTF-8: {error}"
            )),
            Ok(text) => serde_json::from_str(text).map_or(Next::NotJson, Next::Message),
        }
    }
}

impl Reader {
    async fn dispatch(&self, mut message: Value) {
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id = message
            .get("id")
            .and_then(|id| serde_json::from_value::<RequestId>(id.clone()).ok());
        let params = message
            .get_mut("params")
            .map(Value::take)
            .unwrap_or(Value::Null);
        match (method, id) {
            (Some(method), Some(id)) => self.server_request(id, &method, params).await,
            (Some(method), None) => self.notification(&method, params).await,
            (None, Some(RequestId::Number(id))) => self.settle(id, message),
            (None, _) => {}
        }
    }

    async fn server_request(&self, id: RequestId, method: &str, params: Value) {
        match ServerRequest::parse(method, params) {
            Ok(request) => {
                self.shared.state().awaiting_answer.insert(id.clone());
                let request = IncomingRequest {
                    id,
                    request,
                    responder: Some(Responder {
                        shared: self.shared.clone(),
                    }),
                };
                let _ = self.incoming.send(Incoming::Request(request)).await;
            }
            Err(Unhandled::UnknownMethod) => {
                let message = format!("Method not handled by Kratos: {method}");
                self.shared
                    .write(&error_reply(&id, METHOD_NOT_FOUND, &message));
            }
            Err(Unhandled::BadParams(error)) => {
                eprintln!("codex: cannot read the parameters of {method}: {error}");
                let message = format!("Kratos cannot read the parameters of {method}: {error}");
                self.shared
                    .write(&error_reply(&id, INVALID_PARAMS, &message));
            }
        }
    }

    async fn notification(&self, method: &str, params: Value) {
        let notification = Notification::parse(method, params);
        if let Notification::ServerRequestResolved(resolved) = &notification {
            self.shared
                .state()
                .awaiting_answer
                .remove(&RequestId::from(&resolved.request_id));
        }
        let _ = self
            .incoming
            .send(Incoming::Notification(notification))
            .await;
    }

    fn settle(&self, id: i64, message: Value) {
        let Some(settle) = self.shared.state().awaiting_reply.remove(&id) else {
            return;
        };
        let outcome = match message.get("error") {
            Some(error) => Err(RequestError::Rpc {
                code: error
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or(INTERNAL_ERROR),
                message: error
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| error.to_string(), str::to_owned),
            }),
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = settle.send(outcome);
    }

    async fn finish(self, code: Option<i32>) {
        let stderr = self
            .stderr_lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect();
        let exit = Exit { code, stderr };
        let pending = {
            let mut state = self.shared.state();
            state.ended = Some(exit.clone());
            state.awaiting_answer.clear();
            std::mem::take(&mut state.awaiting_reply)
        };
        for settle in pending.into_values() {
            let _ = settle.send(Err(RequestError::Exited(exit.clone())));
        }
        let _ = self.shared.writer.send(Write::Close);
        let _ = self.incoming.send(Incoming::Exited(exit)).await;
    }
}
