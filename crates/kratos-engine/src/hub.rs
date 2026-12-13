use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use futures_util::stream::{self, Stream};
use kratos_protocol::{
    ContinuationId, LiveUpdate, ReplySoFar, Seq, ThreadEvent, ThreadEventBody, ThreadId, TurnId,
};
use kratos_store::{Store, StoreError, ThreadWrite};
use tokio::sync::{broadcast, watch};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use crate::store_thread::StoreThread;

pub(crate) const PAGE_BYTES: usize = 64 * 1024;
const LIVE_BACKLOG: usize = 256;

pub type EventPages = Pin<Box<dyn Stream<Item = Result<Vec<ThreadEvent>, StoreError>> + Send>>;

#[derive(Clone)]
pub struct Hub {
    store: StoreThread,
    channels: Channels,
}

#[derive(Debug)]
pub struct Written<T> {
    pub value: T,
    pub events: Vec<ThreadEvent>,
}

pub struct LiveWatch {
    receiver: broadcast::Receiver<LiveUpdate>,
    guard: WatchGuard,
}

impl LiveWatch {
    pub(crate) fn into_stream(self) -> LiveStream {
        LiveStream {
            stream: BroadcastStream::new(self.receiver),
            _guard: self.guard,
        }
    }
}

impl Deref for LiveWatch {
    type Target = broadcast::Receiver<LiveUpdate>;

    fn deref(&self) -> &Self::Target {
        &self.receiver
    }
}

impl DerefMut for LiveWatch {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.receiver
    }
}

pub(crate) struct LiveStream {
    stream: BroadcastStream<LiveUpdate>,
    _guard: WatchGuard,
}

impl Stream for LiveStream {
    type Item = Result<LiveUpdate, BroadcastStreamRecvError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.stream).poll_next(cx)
    }
}

struct WatchGuard {
    channels: Channels,
    thread_id: ThreadId,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.channels.release_live(&self.thread_id);
    }
}

impl Hub {
    pub fn new(store: StoreThread) -> Hub {
        Hub {
            store,
            channels: Channels::default(),
        }
    }

    pub async fn write<T, F>(&self, thread_id: ThreadId, job: F) -> Result<Written<T>, StoreError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        let channels = self.channels.clone();
        self.store
            .call(move |store| write_and_notify(&channels, store, &thread_id, job))
            .await
    }

    pub(crate) async fn write_for_continuation<T, F>(
        &self,
        continuation_id: ContinuationId,
        job: F,
    ) -> Result<Option<Written<T>>, StoreError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        let channels = self.channels.clone();
        self.store
            .call(move |store| {
                let Some((thread_id, _)) = store.continuation(&continuation_id)? else {
                    return Ok(None);
                };
                write_and_notify(&channels, store, &thread_id, job).map(Some)
            })
            .await
    }

    pub async fn append(
        &self,
        thread_id: ThreadId,
        body: ThreadEventBody,
    ) -> Result<ThreadEvent, StoreError> {
        let written = self
            .write(thread_id, move |write| {
                write.append(body)?;
                Ok(())
            })
            .await?;
        Ok(written
            .events
            .into_iter()
            .next()
            .expect("the write appended one event"))
    }

    pub(crate) fn publish(&self, thread_id: &ThreadId, update: LiveUpdate) {
        self.channels.publish(thread_id, update);
    }

    pub fn watch_live(&self, thread_id: &ThreadId) -> (Option<LiveUpdate>, LiveWatch) {
        self.channels.watch(thread_id)
    }

    pub async fn follow(&self, thread_id: ThreadId, after: Seq) -> Result<EventPages, FollowError> {
        let lookup = thread_id.clone();
        let last = self
            .store
            .call(move |store| store.last_seq(&lookup))
            .await?;
        if after > last {
            return Err(FollowError::CursorAhead {
                thread_id,
                after,
                last,
            });
        }
        let doorbell = self.channels.listen(&thread_id);
        let follower = Follower {
            hub: self.clone(),
            thread_id,
            cursor: after,
            doorbell,
        };
        Ok(Box::pin(stream::unfold(
            follower,
            |mut follower| async move {
                let page = follower.next_page().await;
                Some((page, follower))
            },
        )))
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "the engine's one call to Store::write_thread; clippy.toml bans every other"
)]
fn write_and_notify<T, F>(
    channels: &Channels,
    store: &mut Store,
    thread_id: &ThreadId,
    job: F,
) -> Result<Written<T>, StoreError>
where
    F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError>,
{
    let mut write = store.write_thread(thread_id)?;
    let value = job(&mut write)?;
    let events = write.commit()?;
    channels.after_commit(thread_id, &events);
    Ok(Written { value, events })
}

#[derive(Debug, thiserror::Error)]
pub enum FollowError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(
        "Cursor {} is ahead of thread {thread_id}, which ends at {}",
        .after.get(), .last.get()
    )]
    CursorAhead {
        thread_id: ThreadId,
        after: Seq,
        last: Seq,
    },
}

#[derive(Clone, Default)]
struct Channels(Arc<Mutex<HashMap<ThreadId, ThreadChannel>>>);

struct ThreadChannel {
    bell: watch::Sender<()>,
    followers: usize,
    live: Option<LiveState>,
}

impl Default for ThreadChannel {
    fn default() -> ThreadChannel {
        ThreadChannel {
            bell: watch::channel(()).0,
            followers: 0,
            live: None,
        }
    }
}

impl ThreadChannel {
    fn has_activity(&self) -> bool {
        self.followers > 0
            || self
                .live
                .as_ref()
                .is_some_and(|live| live.watchers > 0 || live.running.is_some())
    }
}

struct LiveState {
    sender: broadcast::Sender<LiveUpdate>,
    watchers: usize,
    running: Option<RunningReplies>,
}

struct RunningReplies {
    turn_id: TurnId,
    replies: Vec<ReplySoFar>,
}

impl Channels {
    fn publish(&self, thread_id: &ThreadId, update: LiveUpdate) {
        let mut channels = self.lock();
        let channel = channels.entry(thread_id.clone()).or_default();
        let live = channel.live.get_or_insert_with(LiveState::new);
        if let LiveUpdate::ReplyDelta {
            turn_id,
            item_id,
            delta,
        } = &update
        {
            live.extend_reply(turn_id, item_id, delta);
        }
        let _ = live.sender.send(update);
        if !channel.has_activity() {
            channels.remove(thread_id);
        }
    }

    fn after_commit(&self, thread_id: &ThreadId, events: &[ThreadEvent]) {
        if events.is_empty() {
            return;
        }
        let mut channels = self.lock();
        let Some(channel) = channels.get_mut(thread_id) else {
            return;
        };
        if let Some(live) = &mut channel.live {
            for event in events {
                if let ThreadEventBody::TurnCompleted { turn_id, .. } = &event.event {
                    live.end_turn(turn_id);
                }
            }
            if !live.is_active() {
                channel.live = None;
            }
        }
        if channel.followers > 0 {
            channel.bell.send_replace(());
        }
        if !channel.has_activity() {
            channels.remove(thread_id);
        }
    }

    fn watch(&self, thread_id: &ThreadId) -> (Option<LiveUpdate>, LiveWatch) {
        let mut channels = self.lock();
        let live = channels
            .entry(thread_id.clone())
            .or_default()
            .live
            .get_or_insert_with(LiveState::new);
        live.watchers += 1;
        let snapshot = live.running.as_ref().map(|running| LiveUpdate::Snapshot {
            turn_id: running.turn_id.clone(),
            replies: running.replies.clone(),
        });
        let watch = LiveWatch {
            receiver: live.sender.subscribe(),
            guard: WatchGuard {
                channels: self.clone(),
                thread_id: thread_id.clone(),
            },
        };
        (snapshot, watch)
    }

    fn release_live(&self, thread_id: &ThreadId) {
        let mut channels = self.lock();
        let Some(channel) = channels.get_mut(thread_id) else {
            return;
        };
        if let Some(live) = &mut channel.live {
            live.watchers = live.watchers.saturating_sub(1);
            if !live.is_active() {
                channel.live = None;
            }
        }
        if !channel.has_activity() {
            channels.remove(thread_id);
        }
    }

    fn listen(&self, thread_id: &ThreadId) -> watch::Receiver<()> {
        let mut channels = self.lock();
        let channel = channels.entry(thread_id.clone()).or_default();
        channel.followers += 1;
        channel.bell.subscribe()
    }

    fn release_follower(&self, thread_id: &ThreadId) {
        let mut channels = self.lock();
        let Some(channel) = channels.get_mut(thread_id) else {
            return;
        };
        channel.followers = channel.followers.saturating_sub(1);
        if !channel.has_activity() {
            channels.remove(thread_id);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ThreadId, ThreadChannel>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl LiveState {
    fn new() -> LiveState {
        LiveState {
            sender: broadcast::channel(LIVE_BACKLOG).0,
            watchers: 0,
            running: None,
        }
    }

    fn is_active(&self) -> bool {
        self.watchers > 0 || self.running.is_some()
    }

    fn end_turn(&mut self, turn_id: &TurnId) {
        if self
            .running
            .as_ref()
            .is_some_and(|running| &running.turn_id == turn_id)
        {
            self.running = None;
        }
    }

    fn extend_reply(&mut self, turn_id: &TurnId, item_id: &str, delta: &str) {
        if self
            .running
            .as_ref()
            .is_some_and(|running| running.turn_id != *turn_id)
        {
            self.running = None;
        }
        let running = self.running.get_or_insert_with(|| RunningReplies {
            turn_id: turn_id.clone(),
            replies: Vec::new(),
        });
        match running
            .replies
            .iter_mut()
            .find(|reply| reply.item_id == item_id)
        {
            Some(reply) => reply.text.push_str(delta),
            None => running.replies.push(ReplySoFar {
                item_id: item_id.to_owned(),
                text: delta.to_owned(),
            }),
        }
    }
}

struct Follower {
    hub: Hub,
    thread_id: ThreadId,
    cursor: Seq,
    doorbell: watch::Receiver<()>,
}

impl Follower {
    async fn next_page(&mut self) -> Result<Vec<ThreadEvent>, StoreError> {
        loop {
            self.doorbell.mark_unchanged();
            let (thread_id, after) = (self.thread_id.clone(), self.cursor);
            let page = self
                .hub
                .store
                .call(move |store| store.events_after(&thread_id, after, PAGE_BYTES))
                .await?;
            if let Some(last) = page.last() {
                self.cursor = last.seq;
                return Ok(page);
            }
            self.doorbell
                .changed()
                .await
                .expect("the hub keeps a doorbell while it has followers");
        }
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.hub.channels.release_follower(&self.thread_id);
    }
}

#[cfg(test)]
mod tests {
    use std::future::{Future, poll_fn};
    use std::pin::Pin;
    use std::task::Poll;
    use std::time::Duration;

    use futures_util::StreamExt;
    use kratos_protocol::{CreateThread, CreateWorkspace};
    use kratos_store::{NewPlace, Store};
    use serde_json::json;

    use super::*;
    use crate::store_thread;

    fn hub_with_a_thread(home: &std::path::Path) -> (Hub, ThreadId) {
        let mut store = Store::open(home).unwrap();
        let workspace: CreateWorkspace =
            serde_json::from_value(json!({ "name": "repo", "path": home })).unwrap();
        let workspace = store.create_workspace(&workspace).unwrap();
        let thread: CreateThread = serde_json::from_value(
            json!({ "workspaceId": workspace.id, "title": "chat", "provider": "codex" }),
        )
        .unwrap();
        let thread = store
            .create_thread(
                &thread,
                &NewPlace::ProjectFolder {
                    folder: workspace.path.clone(),
                },
            )
            .unwrap();
        let (store_thread, store_jobs) = store_thread::channel();
        std::thread::spawn(move || store_jobs.run(store));
        (Hub::new(store_thread), thread.id)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_committed_completion_clears_its_live_reply_even_if_the_writer_is_cancelled() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());
        hub.publish(
            &thread_id,
            LiveUpdate::ReplyDelta {
                turn_id: TurnId::new("finished".into()),
                item_id: "reply".into(),
                delta: "hello".into(),
            },
        );
        let mut append = Box::pin(hub.append(
            thread_id.clone(),
            ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("finished".into()),
                outcome: kratos_protocol::TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
            },
        ));
        assert!(poll_once(&mut append).await.is_pending());
        drop(append);

        let live = hub.clone();
        let snapshot = hub.store.call(move |_| live.watch_live(&thread_id).0).await;
        assert!(
            snapshot.is_none(),
            "completion must be visible after live state is cleared"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_append_that_lands_after_a_follower_reads_but_before_it_waits_is_not_lost() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());
        let mut pages = hub
            .follow(thread_id.clone(), Seq::BEFORE_FIRST)
            .await
            .unwrap();
        let mut next = pages.next();
        assert!(poll_once(&mut next).await.is_pending());

        let body = ThreadEventBody::UserMessage { text: "one".into() };
        hub.append(thread_id, body).await.unwrap();

        let page = tokio::time::timeout(Duration::from_secs(10), next)
            .await
            .expect("the follower slept on an event it had not read")
            .expect("a follow never ends")
            .unwrap();
        assert_eq!(
            page.iter().map(|event| event.seq.get()).collect::<Vec<_>>(),
            [1]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_append_whose_request_is_dropped_after_it_queues_still_wakes_the_followers() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());
        let mut pages = hub
            .follow(thread_id.clone(), Seq::BEFORE_FIRST)
            .await
            .unwrap();
        let mut next = pages.next();
        assert!(poll_once(&mut next).await.is_pending());

        let body = ThreadEventBody::UserMessage { text: "one".into() };
        let mut append = Box::pin(hub.append(thread_id, body));
        assert!(poll_once(&mut append).await.is_pending());
        drop(append);

        let page = tokio::time::timeout(Duration::from_secs(10), next)
            .await
            .expect("the follower slept on an event that was committed")
            .expect("a follow never ends")
            .unwrap();
        assert_eq!(
            page.iter().map(|event| event.seq.get()).collect::<Vec<_>>(),
            [1]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn idle_and_finished_live_watches_clean_up_channel_entries_on_drop() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());

        let (snapshot, watch) = hub.watch_live(&thread_id);
        assert!(snapshot.is_none());
        assert_eq!(hub.channels.lock().len(), 1);
        drop(watch);
        assert_eq!(
            hub.channels.lock().len(),
            0,
            "dropping an idle watch must remove the channel entry"
        );

        let watch = hub.watch_live(&thread_id).1.into_stream();
        hub.publish(
            &thread_id,
            LiveUpdate::ReplyDelta {
                turn_id: TurnId::new("t1".into()),
                item_id: "r1".into(),
                delta: "hi".into(),
            },
        );
        hub.append(
            thread_id.clone(),
            ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("t1".into()),
                outcome: kratos_protocol::TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(hub.channels.lock().len(), 1);
        drop(watch);
        assert_eq!(
            hub.channels.lock().len(),
            0,
            "dropping the last watcher after turn completion must remove the channel entry"
        );
    }

    async fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
        poll_fn(|cx| Poll::Ready(Pin::new(&mut *future).poll(cx))).await
    }
}
