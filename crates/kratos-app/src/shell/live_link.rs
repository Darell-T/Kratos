//! The shell's link to the engine: it looks for the engine once at start, sends a thread whose agent the engine
//! drives there, and folds what the engine reports into the thread's live turns as it arrives.

use gpui::{AppContext as _, Context, SharedString};
use kratos_api_client::Followed;
use kratos_protocol::ApprovalId;

use super::Shell;
use crate::{
    agent::{Answer, Turn},
    attached,
    engine::{self, Engine},
    threads::{Entry, Thread, ThreadId},
};

impl Shell {
    /// Looks for the engine off the window's thread. Until it answers, threads run the sample turn.
    pub(super) fn find_engine(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |shell, cx| {
            let engine = cx.background_spawn(async { Engine::local() }).await;
            shell
                .update(cx, |shell, cx| {
                    shell.engine = engine;
                    shell.engine_looked = true;
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Whether `thread`'s next turn runs on the engine.
    pub(super) fn runs_live(&self, thread: &Thread) -> bool {
        self.engine.is_some() && engine::order(thread).is_some()
    }

    /// Sends thread `id`'s latest message and what is attached to it to the engine, starting its engine thread the
    /// first time, and follows it.
    pub(super) fn send_live(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(thread)) = (self.engine.clone(), self.thread(id)) else {
            return;
        };
        let Some(text) = thread.entries.iter().rev().find_map(|entry| match entry {
            Entry::You { text, files } => Some(attached::prompt(text, files)),
            Entry::Agent(_) => None,
        }) else {
            return;
        };
        let Some(order) = engine::order(thread) else {
            return;
        };
        let existing = thread.engine.clone();
        let title = thread.title.to_string();
        let folder = self.project.clone();
        cx.spawn(async move |shell, cx| {
            let sent = cx
                .background_spawn({
                    let engine = engine.clone();
                    async move {
                        match existing {
                            Some(thread) => engine.send(&thread, &text).map(|()| None),
                            None => engine.start(&folder, &title, order, &text).map(Some),
                        }
                    }
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    match sent {
                        Ok(Some(started)) => {
                            if let Some(thread) = shell.thread_mut(id) {
                                thread.engine = Some(started.clone());
                            }
                            let followed = engine.follow(started);
                            shell.follow(id, followed, cx);
                        }
                        Ok(None) => {}
                        Err(error) => shell.fail_live(id, error.to_string().into()),
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Folds what the engine reports for thread `id` into its turns. Pieces that arrived together land in one redraw.
    fn follow(
        &mut self,
        id: ThreadId,
        followed: async_channel::Receiver<Followed>,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |shell, cx| {
            while let Ok(first) = followed.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = followed.try_recv() {
                    batch.push(more);
                }
                let landed = shell.update(cx, |shell, cx| {
                    shell.land(id, batch);
                    cx.notify();
                });
                if landed.is_err() {
                    return;
                }
            }
        });
        self.following.insert(id, task);
    }

    fn land(&mut self, id: ThreadId, batch: Vec<Followed>) {
        let on_screen = self.current().is_some_and(|thread| thread.id == id);
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let mut moved = false;
        for followed in batch {
            // The engine runs a thread's messages one at a time, so what it reports belongs to the oldest turn still
            // going.
            if let Some(live) = thread.entries.iter_mut().find_map(|entry| match entry {
                Entry::Agent(Turn {
                    live: Some(live), ..
                }) if live.end.is_none() => Some(live),
                _ => None,
            }) {
                moved |= live.apply(followed);
            }
        }
        if moved && on_screen {
            self.transcript.scroll_to_bottom();
        }
    }

    /// Ends thread `id`'s oldest running live turn, as when the engine refused the message.
    fn fail_live(&mut self, id: ThreadId, reason: SharedString) {
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        if let Some(live) = thread.entries.iter_mut().find_map(|entry| match entry {
            Entry::Agent(Turn {
                live: Some(live), ..
            }) if live.end.is_none() => Some(live),
            _ => None,
        }) {
            live.fail(reason);
        }
    }

    /// Asks the engine to stop thread `id`'s turn.
    pub(super) fn stop_live(&self, id: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(thread)) = (
            self.engine.clone(),
            self.thread(id).and_then(|thread| thread.engine.clone()),
        ) else {
            return;
        };
        cx.background_spawn(async move {
            engine.stop(&thread).ok();
        })
        .detach();
    }

    /// Sends the user's answer to `request`, the one a live turn waits on.
    pub(super) fn answer_live(
        &self,
        request: Option<ApprovalId>,
        answer: Answer,
        cx: &mut Context<Self>,
    ) {
        let (Some(engine), Some(approval)) = (self.engine.clone(), request) else {
            return;
        };
        let decision = match answer {
            Answer::Allow => kratos_protocol::ApprovalDecision::Accept,
            Answer::AlwaysAllow => kratos_protocol::ApprovalDecision::AcceptForSession,
            Answer::Deny => kratos_protocol::ApprovalDecision::Decline,
        };
        cx.background_spawn(async move {
            engine.decide(&approval, decision).ok();
        })
        .detach();
    }
}
