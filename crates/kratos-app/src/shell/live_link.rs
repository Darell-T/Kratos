use std::{path::PathBuf, time::Duration};

use gpui::{AppContext as _, AsyncApp, Context, SharedString, WeakEntity};
use kratos_api_client::{ClientError, Followed};
use kratos_protocol::{ApprovalDecision, ApprovalId, UsageReport};

use super::{EngineState, Shell};
use crate::{
    agent::Answer,
    attached,
    engine::{self, Engine},
    sample_data,
    threads::{Entry, Thread, ThreadId},
    usage,
};

const USAGE_EVERY: Duration = Duration::from_secs(60);

impl Shell {
    pub(super) fn find_engine(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |shell, cx| {
            let found = cx
                .background_spawn(async {
                    let engine = Engine::local_or_launched()?;
                    let saved = engine.saved_threads();
                    Some((engine, saved))
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    match found {
                        Some((engine, saved)) => {
                            shell.watch_usage(engine.clone(), cx);
                            shell.engine = EngineState::Connected(engine);
                            match saved {
                                Ok(saved) if sample_data::uses_engine() => {
                                    shell.show_saved_threads(saved, cx);
                                }
                                Ok(_) => {}
                                Err(error) => {
                                    eprintln!(
                                        "kratos: the engine's threads were not loaded: {error}"
                                    );
                                }
                            }
                        }
                        None => shell.engine = EngineState::Unavailable,
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    fn watch_usage(&mut self, engine: Engine, cx: &mut Context<Self>) {
        let cache = self.settings_path.as_deref().map(usage::cache_path);
        let stream_engine = engine.clone();
        let stream_cache = cache.clone();
        cx.spawn(async move |shell, cx| {
            let Some(mut socket) = cx
                .background_spawn(async move { stream_engine.open_usage_watch() })
                .await
            else {
                return;
            };
            loop {
                let (next_socket, next) = cx
                    .background_spawn(async move {
                        let next = Engine::next_usage(&mut socket);
                        (socket, next)
                    })
                    .await;
                socket = next_socket;
                match next {
                    engine::UsageStep::Report(report) => {
                        if !apply_usage_report(&shell, report, stream_cache.as_ref(), cx) {
                            return;
                        }
                    }
                    engine::UsageStep::Quiet => {
                        if shell.upgrade().is_none() {
                            return;
                        }
                    }
                    engine::UsageStep::Closed => return,
                }
            }
        })
        .detach();
        cx.spawn(async move |shell, cx| {
            loop {
                let engine = engine.clone();
                let report = cx.background_spawn(async move { engine.usage() }).await;
                match report {
                    Ok(report) => {
                        if !apply_usage_report(&shell, report, cache.as_ref(), cx) {
                            return;
                        }
                    }
                    Err(error) => eprintln!("kratos: the engine's usage was not read: {error}"),
                }
                cx.background_executor().timer(USAGE_EVERY).await;
            }
        })
        .detach();
    }

    fn show_saved_threads(&mut self, saved: Vec<engine::Saved>, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let samples: Vec<ThreadId> = self
            .threads
            .iter()
            .filter(|thread| thread.engine.is_none())
            .map(|thread| thread.id)
            .collect();
        self.threads.retain(|thread| thread.engine.is_some());
        for tab in &mut self.tabs {
            for &id in &samples {
                tab.forget(id);
            }
        }
        for saved in saved {
            let id = self.next_id;
            self.next_id += 1;
            let mut thread = engine::saved_thread(id, saved);
            if let Some(look) = thread
                .engine
                .as_ref()
                .and_then(|remote| self.looks.get(remote.as_str()))
            {
                thread.pinned = look.pinned;
                if let Some(title) = &look.title {
                    thread.title = title.clone().into();
                }
            }
            let followed = thread.engine.clone().map(|remote| engine.follow(remote));
            self.threads.push(thread);
            if let Some(followed) = followed {
                self.follow_live(id, followed, cx);
            }
        }
        let folders: Vec<_> = self
            .threads
            .iter()
            .map(|thread| thread.folder.clone())
            .collect();
        self.environment
            .update(cx, |environment, _| environment.remember_projects(folders));
    }

    pub(super) fn runner(&self, thread: &Thread) -> Runner {
        runner(&self.engine, thread)
    }

    pub(super) fn send_live(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let project = self.project.clone();
        let Some(thread) = self.thread_mut(id) else {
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
        thread.sent_to_engine();
        let existing = thread.engine.clone();
        let title = thread.title.to_string();
        let folder = if !thread.folder.as_os_str().is_empty() {
            thread.folder.clone()
        } else if !project.as_os_str().is_empty() {
            project
        } else {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(std::path::PathBuf::from)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default()
        };
        cx.spawn(async move |shell, cx| {
            let sent = cx
                .background_spawn({
                    let engine = engine.clone();
                    async move {
                        match existing {
                            Some(thread) => engine
                                .keep_settings(&thread, &order.settings)
                                .and_then(|()| engine.send(&thread, &text))
                                .map(|()| None),
                            None => engine.start(&folder, &title, order, &text).map(Some),
                        }
                    }
                })
                .await;
            shell
                .update(cx, |shell, cx| shell.sent_live(id, &engine, sent, cx))
                .ok();
        })
        .detach();
    }

    fn sent_live(
        &mut self,
        id: ThreadId,
        engine: &Engine,
        sent: Result<Option<kratos_protocol::ThreadId>, ClientError>,
        cx: &mut Context<Self>,
    ) {
        match sent {
            Ok(Some(started)) => {
                if let Some(thread) = self.thread_mut(id) {
                    thread.engine = Some(started.clone());
                }
                let followed = engine.follow(started);
                self.follow_live(id, followed, cx);
            }
            Ok(None) => {}
            Err(error) => {
                if let Some(thread) = self.thread_mut(id) {
                    thread.send_failed(error.to_string().into());
                }
            }
        }
        cx.notify();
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
        let changed = batch
            .into_iter()
            .fold(false, |changed, event| thread.follow(event) | changed);
        if changed && on_screen {
            self.transcript.scroll_to_bottom();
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

pub(super) enum Runner {
    Engine,
    Samples,
    Missing(SharedString),
}

fn apply_usage_report(
    shell: &WeakEntity<Shell>,
    report: UsageReport,
    cache: Option<&PathBuf>,
    cx: &mut AsyncApp,
) -> bool {
    let found = usage::subscriptions(&report);
    if !found.is_empty()
        && let Some(path) = cache.cloned()
    {
        cx.background_spawn(async move { usage::save_cached(&path, &report) })
            .detach();
    }
    shell
        .update(cx, |_, cx| {
            let keep_cached = found.is_empty()
                && cx
                    .try_global::<usage::Subscriptions>()
                    .is_some_and(|existing| !existing.0.is_empty());
            if !keep_cached {
                cx.set_global(usage::Subscriptions(found));
                cx.refresh_windows();
            }
        })
        .is_ok()
}

pub(super) fn runner(engine: &EngineState, thread: &Thread) -> Runner {
    if !sample_data::uses_engine() {
        return Runner::Samples;
    }
    if engine::order(thread).is_none() {
        let provider = thread.model.subscription.name();
        return Runner::Missing(
            format!("Kratos cannot run {provider} threads yet. Pick a Claude or OpenAI model.")
                .into(),
        );
    }
    match engine {
        EngineState::Connected(_) => Runner::Engine,
        EngineState::Checking => Runner::Missing(
            "Kratos is still starting the engine. Send again in a moment.".into(),
        ),
        EngineState::Unavailable => Runner::Missing(
            "The engine is off, so nothing ran. Kratos could not start it. Run kratos-engine, then reopen Kratos.".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Model, Provider};

    fn missing(engine: &EngineState, model: Model) -> Option<String> {
        let thread = Thread::new(0, "t".into(), model);
        match runner(engine, &thread) {
            Runner::Missing(reason) => Some(reason.to_string()),
            Runner::Engine | Runner::Samples => None,
        }
    }

    #[test]
    fn a_message_that_cannot_run_says_why_instead_of_playing_a_sample() {
        let claude = Provider::Claude.default_model();
        let off = missing(&EngineState::Unavailable, claude).expect("nothing runs");
        assert!(off.contains("engine is off"), "{off}");
        let grok = missing(
            &EngineState::Unavailable,
            Provider::GrokBuild.default_model(),
        )
        .expect("nothing runs");
        assert!(grok.contains("cannot run Grok"), "{grok}");
        assert!(missing(&EngineState::Checking, claude).is_some());
    }
}
