use std::ops::ControlFlow;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::extract::State;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use kratos_protocol::{ClientMessage, LiveUpdate, Seq, ServerMessage, ThreadEvent, ThreadId};
use kratos_store::StoreError;
use tokio::sync::watch;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{StreamExt, StreamMap};

use super::json::parse_json;
use super::{ApiError, MAX_SOCKET_MESSAGE_BYTES, ServerState};
use crate::hub::{EventPages, FollowError, Hub, LiveStream};
use crate::usage::UsageTracker;

const BUFFERED_MESSAGE_BYTES: usize = 1024 * 1024;

pub(super) async fn events(
    State(state): State<ServerState>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let Ok(upgrade) = upgrade else {
        return ApiError::not_found().into_response();
    };
    upgrade
        .max_message_size(BUFFERED_MESSAGE_BYTES)
        .max_frame_size(BUFFERED_MESSAGE_BYTES)
        .on_upgrade(move |socket| Connection::new(socket, state.hub, state.usage).run())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum FollowKey {
    Page(ThreadId),
    Live(ThreadId),
}

enum FollowStream {
    Page(EventPages),
    Live(LiveStream),
}

impl Stream for FollowStream {
    type Item = FollowItem;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.get_mut() {
            FollowStream::Page(pages) => Pin::new(pages)
                .poll_next(cx)
                .map(|item| item.map(FollowItem::Page)),
            FollowStream::Live(live) => Pin::new(live)
                .poll_next(cx)
                .map(|item| item.map(FollowItem::Live)),
        }
    }
}

enum FollowItem {
    Page(Result<Vec<ThreadEvent>, StoreError>),
    Live(Result<LiveUpdate, BroadcastStreamRecvError>),
}

struct Connection {
    socket: WebSocket,
    hub: Hub,
    follows: StreamMap<FollowKey, FollowStream>,
    usage: UsageTracker,
    usage_changes: Option<watch::Receiver<u64>>,
}

impl Connection {
    fn new(socket: WebSocket, hub: Hub, usage: UsageTracker) -> Connection {
        Connection {
            socket,
            hub,
            follows: StreamMap::new(),
            usage,
            usage_changes: None,
        }
    }

    async fn run(mut self) {
        loop {
            let flow = tokio::select! {
                frame = self.socket.recv() => self.on_frame(frame).await,
                update = next_follow(&mut self.follows) => self.on_follow(update).await,
                () = usage_changed(&mut self.usage_changes) => self.send_usage().await,
            };
            if flow.is_break() {
                return;
            }
        }
    }

    async fn on_follow(&mut self, (key, item): (FollowKey, FollowItem)) -> ControlFlow<()> {
        match (key, item) {
            (FollowKey::Page(thread_id), FollowItem::Page(page)) => {
                self.on_page(thread_id, page).await
            }
            (FollowKey::Live(thread_id), FollowItem::Live(update)) => {
                self.on_live(thread_id, update).await
            }
            _ => ControlFlow::Continue(()),
        }
    }

    async fn on_frame(&mut self, frame: Option<Result<Message, axum::Error>>) -> ControlFlow<()> {
        match frame {
            Some(Ok(Message::Text(text))) => self.on_message(text.as_bytes()).await,
            Some(Ok(Message::Binary(bytes))) => self.on_message(&bytes).await,
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => ControlFlow::Continue(()),
            Some(Ok(Message::Close(_)) | Err(_)) | None => ControlFlow::Break(()),
        }
    }

    async fn on_message(&mut self, message: &[u8]) -> ControlFlow<()> {
        if message.len() > MAX_SOCKET_MESSAGE_BYTES {
            self.close_too_big().await;
            return ControlFlow::Break(());
        }
        match parse_json::<ClientMessage>(message) {
            Err(error) => {
                self.send_error(error.message("Message must be valid JSON"))
                    .await
            }
            Ok(ClientMessage::Subscribe { thread_id, after }) => {
                self.subscribe(thread_id, after).await
            }
            Ok(ClientMessage::Unsubscribe { thread_id }) => {
                self.remove_follow(&thread_id);
                ControlFlow::Continue(())
            }
            Ok(ClientMessage::WatchUsage) => {
                let mut changes = self.usage.watch();
                changes.mark_unchanged();
                self.usage_changes = Some(changes);
                self.send_usage().await
            }
            Ok(ClientMessage::UnwatchUsage) => {
                self.usage_changes = None;
                ControlFlow::Continue(())
            }
        }
    }

    fn remove_follow(&mut self, thread_id: &ThreadId) {
        self.follows.remove(&FollowKey::Page(thread_id.clone()));
        self.follows.remove(&FollowKey::Live(thread_id.clone()));
    }

    async fn send_usage(&mut self) -> ControlFlow<()> {
        let report = self.usage.report();
        self.send(&ServerMessage::Usage { report }).await
    }

    async fn subscribe(&mut self, thread_id: ThreadId, after: Seq) -> ControlFlow<()> {
        match self.hub.follow(thread_id.clone(), after).await {
            Ok(pages) => {
                let (snapshot, updates) = self.hub.watch_live(&thread_id);
                self.follows.insert(
                    FollowKey::Page(thread_id.clone()),
                    FollowStream::Page(pages),
                );
                self.follows.insert(
                    FollowKey::Live(thread_id.clone()),
                    FollowStream::Live(updates.into_stream()),
                );
                self.send_snapshot(thread_id, snapshot).await
            }
            Err(error) => self.send_error(follow_error_message(error)).await,
        }
    }

    async fn send_snapshot(
        &mut self,
        thread_id: ThreadId,
        snapshot: Option<LiveUpdate>,
    ) -> ControlFlow<()> {
        match snapshot {
            Some(update) => self.send(&ServerMessage::Live { thread_id, update }).await,
            None => ControlFlow::Continue(()),
        }
    }

    async fn on_live(
        &mut self,
        thread_id: ThreadId,
        update: Result<LiveUpdate, BroadcastStreamRecvError>,
    ) -> ControlFlow<()> {
        match update {
            Ok(update) => self.send(&ServerMessage::Live { thread_id, update }).await,
            Err(BroadcastStreamRecvError::Lagged(_)) => {
                if !self
                    .follows
                    .contains_key(&FollowKey::Page(thread_id.clone()))
                {
                    return ControlFlow::Continue(());
                }
                let (snapshot, updates) = self.hub.watch_live(&thread_id);
                self.follows.insert(
                    FollowKey::Live(thread_id.clone()),
                    FollowStream::Live(updates.into_stream()),
                );
                self.send_snapshot(thread_id, snapshot).await
            }
        }
    }

    async fn on_page(
        &mut self,
        thread_id: ThreadId,
        page: Result<Vec<ThreadEvent>, StoreError>,
    ) -> ControlFlow<()> {
        match page {
            Ok(events) => {
                for event in events {
                    self.send(&ServerMessage::Event { event }).await?;
                }
                ControlFlow::Continue(())
            }
            Err(error) => {
                self.remove_follow(&thread_id);
                self.send_error(ApiError::from(error).message().to_owned())
                    .await
            }
        }
    }

    async fn send_error(&mut self, message: String) -> ControlFlow<()> {
        self.send(&ServerMessage::Error { message }).await
    }

    async fn send(&mut self, message: &ServerMessage) -> ControlFlow<()> {
        let text = serde_json::to_string(message).expect("a server message serializes");
        match self.socket.send(Message::Text(text.into())).await {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        }
    }

    async fn close_too_big(&mut self) {
        let frame = CloseFrame {
            code: close_code::SIZE,
            reason: "Message too big".into(),
        };
        let _ = self.socket.send(Message::Close(Some(frame))).await;
    }
}

async fn next_follow(follows: &mut StreamMap<FollowKey, FollowStream>) -> (FollowKey, FollowItem) {
    if follows.is_empty() {
        return std::future::pending().await;
    }
    match follows.next().await {
        Some(item) => item,
        None => std::future::pending().await,
    }
}

fn follow_error_message(error: FollowError) -> String {
    match error {
        FollowError::Store(error) => ApiError::from(error).message().to_owned(),
        cursor_ahead @ FollowError::CursorAhead { .. } => cursor_ahead.to_string(),
    }
}

async fn usage_changed(changes: &mut Option<watch::Receiver<u64>>) {
    let changed = match changes {
        Some(changes) => changes.changed().await.is_ok(),
        None => false,
    };
    if !changed {
        std::future::pending::<()>().await;
    }
}
