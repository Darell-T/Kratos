use std::time::Instant;

use gpui::SharedString;
use kratos_api_client::Followed;
use kratos_protocol::{
    AgentItem, ApprovalDecision, ApprovalId, ApprovalRequest, ItemStatus, LiveUpdate,
    MessageStatus, PauseReason, ThreadEventBody, TurnOutcome,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Reply {
        id: String,
        text: String,
    },
    Command {
        id: String,
        command: SharedString,
        output: SharedString,
        done: bool,
    },
    Changes {
        id: String,
        files: SharedString,
        done: bool,
    },
    Ask {
        approval: ApprovalId,
        command: SharedString,
        reason: SharedString,
        decided: Option<ApprovalDecision>,
    },
    Used {
        id: String,
        tool: SharedString,
    },
    Trouble(SharedString),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Done,
    Stopped,
    Failed,
}

pub(crate) fn context_used(followed: &Followed) -> Option<f32> {
    let usage = match followed {
        Followed::Live(LiveUpdate::Context { usage, .. }) => usage,
        Followed::Event(event) => match &event.event {
            ThreadEventBody::TurnCompleted {
                context: Some(usage),
                ..
            } => usage,
            _ => return None,
        },
        Followed::Live(_) => return None,
    };
    let window = usage.context_window.filter(|window| *window > 0)?;
    Some(usage.total_tokens as f32 / window as f32)
}

pub(crate) struct Live {
    pub(crate) started: Instant,
    pub(crate) parts: Vec<Part>,
    pub(crate) end: Option<End>,
}

impl Live {
    pub(crate) fn new() -> Self {
        Self {
            started: Instant::now(),
            parts: Vec::new(),
            end: None,
        }
    }

    pub(crate) fn apply(&mut self, followed: Followed) -> bool {
        if self.end.is_some() {
            if let Followed::Event(event) = &followed
                && matches!(event.event, ThreadEventBody::ThreadResumed)
                && self.end == Some(End::Failed)
            {
                self.end = None;
                return true;
            }
            return false;
        }
        match followed {
            Followed::Live(update) => self.update(update),
            Followed::Event(event) => self.event(event.event),
        }
    }

    pub(crate) fn fail(&mut self, reason: SharedString) {
        self.parts.push(Part::Trouble(reason));
        self.end = Some(End::Failed);
    }

    pub(crate) fn waiting(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, Part::Ask { decided: None, .. }))
    }

    fn update(&mut self, update: LiveUpdate) -> bool {
        match update {
            LiveUpdate::ReplyDelta { item_id, delta, .. } => {
                self.push_reply_delta(item_id, &delta);
                true
            }
            LiveUpdate::Snapshot { replies, .. } => {
                for reply in replies {
                    self.put_reply(reply.item_id, reply.text);
                }
                true
            }
            LiveUpdate::ItemStarted { item, .. } => self.item(item, false),
            LiveUpdate::Context { .. } | LiveUpdate::Waiting { .. } => false,
        }
    }

    fn event(&mut self, event: ThreadEventBody) -> bool {
        match event {
            ThreadEventBody::ItemCompleted { item, .. } => self.item(item, true),
            ThreadEventBody::TurnCompleted { outcome, .. } => {
                self.finish(outcome);
                true
            }
            ThreadEventBody::ApprovalRequested { approval } => {
                let (command, reason) = asked(approval.request);
                self.parts.push(Part::Ask {
                    approval: approval.id,
                    command,
                    reason,
                    decided: None,
                });
                true
            }
            ThreadEventBody::ApprovalDecided {
                approval_id,
                decision,
            } => self.decide(&approval_id, decision),
            ThreadEventBody::ApprovalClosed { approval_id, .. } => {
                self.decide(&approval_id, ApprovalDecision::Cancel)
            }
            other => self.lifecycle_event(other),
        }
    }

    fn finish(&mut self, outcome: TurnOutcome) {
        match outcome {
            TurnOutcome::Completed => self.end = Some(End::Done),
            TurnOutcome::Interrupted => self.end = Some(End::Stopped),
            TurnOutcome::Failed { error } => self.fail(error.into()),
        }
    }

    fn lifecycle_event(&mut self, event: ThreadEventBody) -> bool {
        match event {
            ThreadEventBody::ProviderError {
                message,
                will_retry: false,
                ..
            } => self.parts.push(Part::Trouble(message.into())),
            ThreadEventBody::MessageStatusChanged {
                status: MessageStatus::Failed { error } | MessageStatus::Unknown { error },
                ..
            } => self.fail(error.into()),
            ThreadEventBody::ThreadPaused {
                reason: reason @ PauseReason::UsageLimit { .. },
            } => self.parts.push(Part::Trouble(paused(reason).into())),
            ThreadEventBody::ThreadPaused { reason } => self.fail(paused(reason).into()),
            ThreadEventBody::ThreadResumed => self.end = None,
            _ => return false,
        }
        true
    }

    fn push_reply_delta(&mut self, id: String, delta: &str) {
        if let Some(Part::Reply { text, .. }) = self
            .parts
            .iter_mut()
            .find(|part| matches!(part, Part::Reply { id: own, .. } if own == &id))
        {
            text.push_str(delta);
        } else {
            self.parts.push(Part::Reply {
                id,
                text: delta.to_owned(),
            });
        }
    }

    fn put_reply(&mut self, id: String, text: String) {
        self.put(Part::Reply { id, text });
    }

    fn put(&mut self, part: Part) {
        let id = part_id(&part).map(str::to_owned);
        let same = self
            .parts
            .iter_mut()
            .find(|old| id.is_some() && part_id(old) == id.as_deref());
        match same {
            Some(old) => *old = part,
            None => self.parts.push(part),
        }
    }

    fn item(&mut self, item: AgentItem, finished: bool) -> bool {
        let part = match item {
            AgentItem::Message { id, text } | AgentItem::Plan { id, text } => {
                Part::Reply { id, text }
            }
            AgentItem::Report { id, report } => Part::Reply {
                id,
                text: format!("```json\n{report:#}\n```"),
            },
            AgentItem::Command {
                id,
                command,
                status,
                output,
                ..
            } => Part::Command {
                id,
                command: command.into(),
                output: output.text.into(),
                done: finished || status != ItemStatus::InProgress,
            },
            AgentItem::FileChanges {
                id,
                status,
                changes,
            } => Part::Changes {
                id,
                files: changes
                    .iter()
                    .map(|change| change.path.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
                    .into(),
                done: finished || status != ItemStatus::InProgress,
            },
            AgentItem::Other { id, provider_type } => Part::Used {
                id,
                tool: provider_type
                    .strip_prefix("tool_use:")
                    .unwrap_or(&provider_type)
                    .to_owned()
                    .into(),
            },
        };
        self.put(part);
        true
    }

    fn decide(&mut self, id: &ApprovalId, decision: ApprovalDecision) -> bool {
        let Some(Part::Ask { decided, .. }) = self
            .parts
            .iter_mut()
            .find(|part| matches!(part, Part::Ask { approval, .. } if approval == id))
        else {
            return false;
        };
        decided.get_or_insert(decision);
        true
    }
}

fn part_id(part: &Part) -> Option<&str> {
    match part {
        Part::Reply { id, .. }
        | Part::Command { id, .. }
        | Part::Changes { id, .. }
        | Part::Used { id, .. } => Some(id),
        Part::Ask { .. } | Part::Trouble(_) => None,
    }
}

fn asked(request: ApprovalRequest) -> (SharedString, SharedString) {
    let (what, reason) = match request {
        ApprovalRequest::Command {
            command, reason, ..
        } => (command, reason),
        ApprovalRequest::FileChanges { changes, reason } => {
            let paths: Vec<&str> = changes.iter().map(|change| change.path.as_str()).collect();
            (format!("Change {}", paths.join(", ")), reason)
        }
        ApprovalRequest::Permissions { reason, .. } => {
            ("More access for this turn".to_owned(), reason)
        }
    };
    (what.into(), reason.unwrap_or_default().into())
}

fn paused(reason: PauseReason) -> String {
    match reason {
        PauseReason::TurnFailed { error, .. }
        | PauseReason::Refused { error, .. }
        | PauseReason::DeliveryUncertain { error, .. }
        | PauseReason::Unavailable { error } => error,
        PauseReason::TimedOut { .. } | PauseReason::Interrupted => {
            "The turn ended before it finished.".to_owned()
        }
        PauseReason::UsageLimit { .. } => {
            "The account reached its usage limit. Kratos picks the turn up again once it resets."
                .to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{ReplySoFar, TurnId};

    use super::*;

    fn turn() -> TurnId {
        TurnId::new("turn-1".into())
    }

    fn event(body: ThreadEventBody) -> Followed {
        Followed::Event(kratos_protocol::ThreadEvent {
            thread_id: kratos_protocol::ThreadId::new("t".into()),
            seq: kratos_protocol::Seq::new(1),
            at: kratos_protocol::Timestamp::now().expect("the clock reads"),
            event: body,
        })
    }

    fn usage(total_tokens: i64, context_window: Option<i64>) -> kratos_protocol::ContextUsage {
        kratos_protocol::ContextUsage {
            input_tokens: total_tokens,
            cached_input_tokens: 0,
            output_tokens: 0,
            reasoning_output_tokens: 0,
            total_tokens,
            context_window,
        }
    }

    #[test]
    fn context_use_is_read_from_live_updates_and_finished_turns() {
        let during = Followed::Live(LiveUpdate::Context {
            turn_id: turn(),
            usage: usage(50_000, Some(200_000)),
        });
        let after = event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: Some(usage(150_000, Some(200_000))),
        });
        let no_window = Followed::Live(LiveUpdate::Context {
            turn_id: turn(),
            usage: usage(50_000, None),
        });
        assert_eq!(
            [during, after, no_window, delta("a", "hi")].map(|followed| context_used(&followed)),
            [Some(0.25), Some(0.75), None, None]
        );
    }

    fn delta(item: &str, delta: &str) -> Followed {
        Followed::Live(LiveUpdate::ReplyDelta {
            turn_id: turn(),
            item_id: item.into(),
            delta: delta.into(),
        })
    }

    fn texts(live: &Live) -> Vec<&str> {
        live.parts
            .iter()
            .filter_map(|part| match part {
                Part::Reply { text, .. } => Some(text.as_ref()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_reply_grows_piece_by_piece_and_the_finished_item_has_the_last_word() {
        let mut live = Live::new();
        assert!(live.apply(delta("m1", "The side")));
        assert!(live.apply(delta("m1", "bar shrinks")));
        assert_eq!(texts(&live), ["The sidebar shrinks"]);
        live.apply(event(ThreadEventBody::ItemCompleted {
            turn_id: turn(),
            item: AgentItem::Message {
                id: "m1".into(),
                text: "The sidebar shrinks now.".into(),
            },
        }));
        assert_eq!(
            texts(&live),
            ["The sidebar shrinks now."],
            "a missed piece is mended"
        );
    }

    #[test]
    fn a_snapshot_replaces_what_a_late_follower_missed() {
        let mut live = Live::new();
        live.apply(delta("m1", "Hel"));
        live.apply(Followed::Live(LiveUpdate::Snapshot {
            turn_id: turn(),
            replies: vec![
                ReplySoFar {
                    item_id: "m1".into(),
                    text: "Hello there".into(),
                },
                ReplySoFar {
                    item_id: "m2".into(),
                    text: "Second".into(),
                },
            ],
        }));
        assert_eq!(texts(&live), ["Hello there", "Second"]);
    }

    #[test]
    fn a_request_waits_until_decided_and_the_turn_ends_once() {
        let mut live = Live::new();
        live.apply(event(ThreadEventBody::ApprovalRequested {
            approval: kratos_protocol::Approval {
                id: ApprovalId::new("a1".into()),
                turn_id: turn(),
                request: ApprovalRequest::Command {
                    command: "cargo test".into(),
                    cwd: None,
                    reason: Some("Check the change".into()),
                    access: Default::default(),
                },
                why: kratos_protocol::AskReason::AskEveryAction,
            },
        }));
        assert!(live.waiting());
        live.apply(event(ThreadEventBody::ApprovalDecided {
            approval_id: ApprovalId::new("a1".into()),
            decision: ApprovalDecision::Accept,
        }));
        assert!(!live.waiting());
        live.apply(event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: None,
        }));
        assert_eq!(live.end, Some(End::Done));
        assert!(
            !live.apply(delta("m9", "late")),
            "nothing lands after the end"
        );
    }

    #[test]
    fn usage_limit_pause_stays_resumable_and_thread_resumed_allows_continuation() {
        let mut live = Live::new();
        assert!(live.apply(event(ThreadEventBody::ThreadPaused {
            reason: PauseReason::UsageLimit {
                turn_id: turn(),
                resets_at: None,
            },
        })));
        assert_eq!(live.end, None);
        assert!(live.apply(event(ThreadEventBody::ThreadResumed)));
        assert!(live.apply(delta("m1", "After reset")));
        assert_eq!(texts(&live), ["After reset"]);
        assert!(live.apply(event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: None,
        })));
        assert_eq!(live.end, Some(End::Done));
    }
}
