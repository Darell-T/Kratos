use gpui::{AppContext as _, Context, SharedString};
use kratos_api_client::Followed;
use kratos_protocol::{ApprovalDecision, ApprovalId};

use super::{EngineState, Shell};
use crate::{
    agent::{Answer, Turn},
    attached,
    engine::{self, Engine},
    live::{self, Live},
    threads::{Entry, Thread, ThreadId},
};

impl Shell {
    pub(super) fn find_engine(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |shell, cx| {
            let engine = cx.background_spawn(async { Engine::local() }).await;
            shell
                .update(cx, |shell, cx| {
                    shell.engine = match engine {
                        Some(engine) => EngineState::Connected(engine),
                        None => EngineState::Unavailable,
                    };
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn runs_live(&self, thread: &Thread) -> bool {
        self.engine.is_connected() && engine::order(thread).is_some()
    }

    pub(super) fn send_live(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(thread)) = (self.engine.connected().cloned(), self.thread(id))
        else {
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
                            shell.follow_live(id, followed, cx);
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

    fn follow_live(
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
                let updated = shell.update(cx, |shell, cx| {
                    shell.apply_live_events(id, batch);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        self.following.insert(id, task);
    }

    fn apply_live_events(&mut self, id: ThreadId, batch: Vec<Followed>) {
        let on_screen = self.current().is_some_and(|thread| thread.id == id);
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let mut changed = false;
        for event in batch {
            if let Some(used) = live::context_used(&event) {
                thread.context = Some(used);
            }
            if let Some(live) = active_live_turn(thread) {
                changed |= live.apply(event);
            }
        }
        if changed && on_screen {
            self.transcript.scroll_to_bottom();
        }
    }

    fn fail_live(&mut self, id: ThreadId, reason: SharedString) {
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        if let Some(live) = active_live_turn(thread) {
            live.fail(reason);
        }
    }

    pub(super) fn stop_live(&self, id: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(thread)) = (
            self.engine.connected().cloned(),
            self.thread(id).and_then(|thread| thread.engine.clone()),
        ) else {
            return;
        };
        cx.background_spawn(async move {
            engine.stop(&thread).ok();
        })
        .detach();
    }

    pub(super) fn answer_live(
        &self,
        request: Option<ApprovalId>,
        answer: Answer,
        cx: &mut Context<Self>,
    ) {
        let (Some(engine), Some(approval)) = (self.engine.connected().cloned(), request) else {
            return;
        };
        let decision = match answer {
            Answer::Allow => ApprovalDecision::Accept,
            Answer::AlwaysAllow => ApprovalDecision::AcceptForSession,
            Answer::Deny => ApprovalDecision::Decline,
        };
        cx.background_spawn(async move {
            engine.decide(&approval, decision).ok();
        })
        .detach();
    }
}

fn active_live_turn(thread: &mut Thread) -> Option<&mut Live> {
    thread.entries.iter_mut().find_map(|entry| match entry {
        Entry::Agent(Turn {
            live: Some(live), ..
        }) if live.end.is_none() => Some(live),
        _ => None,
    })
}
