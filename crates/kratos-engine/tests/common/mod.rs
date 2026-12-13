#![allow(dead_code)]

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use futures_util::StreamExt;
use kratos_engine::clock::Clock;
use kratos_engine::hub::{EventPages, Hub};
use kratos_engine::providers::Providers;
use kratos_engine::scheduler::{self, SchedulerHandle};
use kratos_engine::store_thread::{self, StoreThread};
use kratos_engine::usage::{LimitStop, UsageTracker};
use kratos_protocol::{
    Continuation, CreateThread, CreateWorkspace, Message, MessageId, MessageInput, RequiredText,
    ThreadDetails, ThreadEvent, ThreadEventBody, ThreadId, ThreadSettings,
};
use kratos_store::{NewPlace, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

pub const WAIT: Duration = Duration::from_secs(20);
pub const RESET: u64 = 4_102_444_800;
pub const MINUTE: u64 = 60;
pub const HOUR: u64 = 3_600;

pub fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

pub async fn poll_until<T, Fut>(mut probe: impl FnMut() -> Fut) -> T
where
    Fut: Future<Output = Result<T, String>>,
{
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match probe().await {
            Ok(value) => return value,
            Err(reason) => {
                assert!(tokio::time::Instant::now() < deadline, "{reason}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
}

pub async fn poll_until_ctx<C, T>(
    ctx: &mut C,
    mut probe: impl AsyncFnMut(&mut C) -> Result<T, String>,
) -> T {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match probe(ctx).await {
            Ok(value) => return value,
            Err(reason) => {
                assert!(tokio::time::Instant::now() < deadline, "{reason}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
}

pub struct ManualClock {
    now: watch::Sender<SystemTime>,
    pub asked: Mutex<Vec<SystemTime>>,
    waiting: Arc<Mutex<Vec<SystemTime>>>,
}

struct Waiting {
    waiting: Arc<Mutex<Vec<SystemTime>>>,
    wake: SystemTime,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = waiting.iter().position(|wake| *wake == self.wake) {
            waiting.swap_remove(index);
        }
    }
}

impl ManualClock {
    pub fn starting_at(now: SystemTime) -> Arc<ManualClock> {
        Arc::new(ManualClock {
            now: watch::channel(now).0,
            asked: Mutex::default(),
            waiting: Arc::default(),
        })
    }

    pub fn advance_to(&self, now: SystemTime) {
        self.now.send_replace(now);
    }

    pub async fn wait_for_wake_up_at(&self, wake: SystemTime) {
        poll_until(|| async {
            if self
                .asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&wake)
            {
                Ok(())
            } else {
                Err(format!("the scheduler never asked to wake at {wake:?}"))
            }
        })
        .await;
    }

    pub async fn wait_until_nothing_waits_for(&self, wake: SystemTime) {
        poll_until(|| async {
            if !self
                .waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&wake)
            {
                Ok(())
            } else {
                Err(format!("a timer still waits for {wake:?}"))
            }
        })
        .await;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> SystemTime {
        *self.now.borrow()
    }

    fn sleep_until(&self, wake: SystemTime) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(wake);
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(wake);
        let waiting = Waiting {
            waiting: self.waiting.clone(),
            wake,
        };
        let mut now = self.now.subscribe();
        Box::pin(async move {
            let _waiting = waiting;
            while *now.borrow_and_update() < wake {
                if now.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        })
    }
}

pub enum SchedulerState {
    Stopped(mpsc::UnboundedReceiver<LimitStop>),
    Running { _handle: SchedulerHandle },
}

impl SchedulerState {
    pub fn stops_mut(&mut self) -> Option<&mut mpsc::UnboundedReceiver<LimitStop>> {
        match self {
            Self::Stopped(stops) => Some(stops),
            Self::Running { .. } => None,
        }
    }

    pub async fn start(
        &mut self,
        hub: Hub,
        store: StoreThread,
        usage: UsageTracker,
        providers: Providers,
    ) -> SchedulerHandle {
        let (_, dummy) = mpsc::unbounded_channel();
        let prev = std::mem::replace(self, Self::Stopped(dummy));
        let Self::Stopped(stops) = prev else {
            *self = prev;
            panic!("the scheduler starts once");
        };
        self.start_with_stops(hub, store, usage, providers, stops)
            .await
    }

    pub async fn start_with_stops(
        &mut self,
        hub: Hub,
        store: StoreThread,
        usage: UsageTracker,
        providers: Providers,
        stops: mpsc::UnboundedReceiver<LimitStop>,
    ) -> SchedulerHandle {
        let handle = scheduler::start(hub, store, usage, providers, stops)
            .await
            .unwrap();
        *self = Self::Running {
            _handle: handle.clone(),
        };
        handle
    }
}

pub struct EventFeed {
    events: EventPages,
    seen: Vec<ThreadEvent>,
}

impl EventFeed {
    pub fn new(events: EventPages) -> Self {
        Self {
            events,
            seen: Vec::new(),
        }
    }

    pub async fn next_event(&mut self) -> ThreadEvent {
        if self.seen.is_empty() {
            let page = tokio::time::timeout(WAIT, self.events.next())
                .await
                .expect("an event arrives")
                .expect("a follow never ends")
                .unwrap();
            self.seen = page;
        }
        self.seen.remove(0)
    }

    pub async fn wait_for(
        &mut self,
        mut wanted: impl FnMut(&ThreadEventBody) -> bool,
    ) -> ThreadEventBody {
        loop {
            let event = self.next_event().await;
            if wanted(&event.event) {
                return event.event;
            }
        }
    }

    pub async fn next_continuation(&mut self) -> Continuation {
        let changed = self
            .wait_for(|event| matches!(event, ThreadEventBody::ContinuationChanged { .. }))
            .await;
        let ThreadEventBody::ContinuationChanged { continuation } = changed else {
            unreachable!("wait_for picked a continuation change");
        };
        continuation
    }
}

pub struct TestEnv {
    pub root: TempDir,
    pub store: StoreThread,
    pub hub: Hub,
    pub thread_id: ThreadId,
    pub store_runner: std::thread::JoinHandle<()>,
}

impl TestEnv {
    pub fn open(
        root: TempDir,
        thread_id: Option<ThreadId>,
        provider: &str,
        settings: ThreadSettings,
    ) -> Self {
        #[cfg(windows)]
        kratos_process::contain_current_process().unwrap();
        let folder = root.path().join("project");
        std::fs::create_dir_all(&folder).unwrap();
        let mut store = Store::open(&root.path().join("kratos")).unwrap();
        let thread_id = match thread_id {
            Some(thread_id) => thread_id,
            None => create_thread(&mut store, &folder, provider, settings),
        };
        let (store_thread, jobs) = store_thread::channel();
        let store_runner = std::thread::spawn(move || jobs.run(store));
        let hub = Hub::new(store_thread.clone());
        Self {
            root,
            store: store_thread,
            hub,
            thread_id,
            store_runner,
        }
    }
}

pub async fn another_thread(
    store: &StoreThread,
    root: &Path,
    provider: &'static str,
    name: &str,
) -> ThreadId {
    let folder = root.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    store
        .call(move |store| create_thread(store, &folder, provider, ThreadSettings::default()))
        .await
}

pub async fn thread_details(store: &StoreThread, thread_id: &ThreadId) -> ThreadDetails {
    let thread_id = thread_id.clone();
    store
        .call(move |store| store.thread_details(&thread_id))
        .await
        .unwrap()
}

pub async fn stored_message(store: &StoreThread, thread_id: &ThreadId, id: &str) -> Message {
    let (thread_id, id) = (thread_id.clone(), message_id(id));
    store
        .call(move |store| store.message(&thread_id, &id))
        .await
        .unwrap()
        .expect("the message is stored")
}

pub async fn fake_rpc(port: u16, method: &str, params: Value) -> Option<Value> {
    let stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
    let (reader, mut writer) = stream.into_split();
    let line = format!(
        "{}\n",
        json!({ "id": 1, "method": method, "params": params })
    );
    writer.write_all(line.as_bytes()).await.ok()?;
    let mut answer = String::new();
    tokio::time::timeout(WAIT, BufReader::new(reader).read_line(&mut answer))
        .await
        .ok()?
        .ok()?;
    let answer: Value = serde_json::from_str(&answer).ok()?;
    Some(answer["result"].clone())
}

pub fn message_id(id: &str) -> MessageId {
    MessageId::new(id.to_owned())
}

pub fn text_input(text: &str) -> Vec<MessageInput> {
    vec![MessageInput::Text {
        text: RequiredText::new(text).unwrap(),
    }]
}

pub fn create_thread(
    store: &mut Store,
    folder: &Path,
    provider: &str,
    settings: ThreadSettings,
) -> ThreadId {
    let workspace: CreateWorkspace =
        serde_json::from_value(json!({ "name": "project", "path": folder })).unwrap();
    let workspace = store.create_workspace(&workspace).unwrap();
    let mut request: CreateThread = serde_json::from_value(
        json!({ "workspaceId": workspace.id, "title": "chat", "provider": provider }),
    )
    .unwrap();
    request.settings = Some(settings);
    store
        .create_thread(
            &request,
            &NewPlace::ProjectFolder {
                folder: workspace.path.clone(),
            },
        )
        .unwrap()
        .id
}

pub async fn wait_store_stopped(
    hub: Hub,
    store: StoreThread,
    events: EventFeed,
    scheduler: SchedulerState,
    store_runner: std::thread::JoinHandle<()>,
) {
    drop((hub, store, events, scheduler));
    let deadline = tokio::time::Instant::now() + WAIT;
    while !store_runner.is_finished() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the store never closed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
