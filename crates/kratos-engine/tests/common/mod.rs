use std::path::Path;
use std::time::Duration;

use kratos_engine::hub::{EventPages, Hub};
use kratos_engine::providers::Providers;
use kratos_engine::scheduler::{self, SchedulerHandle};
use kratos_engine::store_thread::StoreThread;
use kratos_engine::usage::{LimitStop, UsageTracker};
use kratos_protocol::{
    CreateThread, CreateWorkspace, MessageId, MessageInput, RequiredText, ThreadId, ThreadSettings,
};
use kratos_store::{NewPlace, Store};
use serde_json::json;
use tokio::sync::mpsc;

pub const WAIT: Duration = Duration::from_secs(20);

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
    events: EventPages,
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
