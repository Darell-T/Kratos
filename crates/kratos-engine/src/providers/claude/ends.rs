use kratos_claude_client::{
    IterationTokens, TurnContext, TurnOutcome as ClaudeOutcome, TurnResult,
};
use kratos_protocol::{ContextUsage, PauseReason, ThreadEventBody, Timestamp, TurnId, TurnOutcome};
use kratos_store::{StoreError, ThreadWrite};

use super::threads::{Rejection, ThreadState};
use crate::providers::queue::pause_if_waiting;
use crate::providers::report_item;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    Ordinary,
    UsageLimit { resets_at: Option<Timestamp> },
}

pub(super) enum TurnEndKind {
    Completed { report: Option<serde_json::Value> },
    Interrupted,
    Failed { error: String, stop: Stop },
}

pub(super) struct TurnEnd {
    pub kind: TurnEndKind,
    pub context: Option<ContextUsage>,
}

impl ThreadState {
    pub(super) fn reported_end(&self, result: &TurnResult) -> TurnEnd {
        let turn = self.running_turn();
        let model = turn.and_then(|turn| turn.answering_model.as_deref());
        if self.is_stopping() {
            return TurnEnd {
                kind: TurnEndKind::Interrupted,
                context: context_usage(&result.context, model),
            };
        }
        let rejection = turn.map(|turn| &turn.rejection).unwrap_or(&Rejection::None);
        TurnEnd::of(result, rejection, model)
    }
}

impl TurnEnd {
    pub(super) fn failed(error: String) -> TurnEnd {
        TurnEnd {
            kind: TurnEndKind::Failed {
                error,
                stop: Stop::Ordinary,
            },
            context: None,
        }
    }

    pub(super) fn interrupted() -> TurnEnd {
        TurnEnd {
            kind: TurnEndKind::Interrupted,
            context: None,
        }
    }

    pub(super) fn stop(&self) -> Stop {
        match &self.kind {
            TurnEndKind::Failed { stop, .. } => stop.clone(),
            TurnEndKind::Completed { .. } | TurnEndKind::Interrupted => Stop::Ordinary,
        }
    }

    pub(super) fn of(
        result: &TurnResult,
        rejection: &Rejection,
        answering: Option<&str>,
    ) -> TurnEnd {
        let kind = match &result.outcome {
            ClaudeOutcome::Completed => TurnEndKind::Completed {
                report: result.structured_output.clone(),
            },
            ClaudeOutcome::Interrupted => TurnEndKind::Interrupted,
            ClaudeOutcome::Failed { error } => TurnEndKind::Failed {
                error: error.clone(),
                stop: match rejection {
                    Rejection::HardLimit { resets_at } => Stop::UsageLimit {
                        resets_at: resets_at.clone(),
                    },
                    Rejection::None | Rejection::UsingOverage => Stop::Ordinary,
                },
            },
        };
        TurnEnd {
            kind,
            context: context_usage(&result.context, answering),
        }
    }
}

pub(super) fn context_usage(
    context: &TurnContext,
    answering: Option<&str>,
) -> Option<ContextUsage> {
    context_of(context.last?, context.window_of(answering))
}

pub(super) fn context_of(last: IterationTokens, window: Option<i64>) -> Option<ContextUsage> {
    let input_tokens = last
        .input_tokens
        .checked_add(last.cache_creation_input_tokens)?
        .checked_add(last.cache_read_input_tokens)?;
    Some(ContextUsage {
        input_tokens,
        cached_input_tokens: last.cache_read_input_tokens,
        output_tokens: last.output_tokens,
        reasoning_output_tokens: 0,
        total_tokens: input_tokens.checked_add(last.output_tokens)?,
        context_window: window,
    })
}

impl Stop {
    fn pause(
        self,
        write: &mut ThreadWrite<'_>,
        turn_id: TurnId,
        error: Option<String>,
    ) -> Result<(), StoreError> {
        match self {
            Stop::UsageLimit { resets_at } => {
                write.pause(PauseReason::UsageLimit { turn_id, resets_at })?;
                Ok(())
            }
            Stop::Ordinary => match error {
                Some(error) => pause_if_waiting(write, PauseReason::TurnFailed { turn_id, error }),
                None => Ok(()),
            },
        }
    }
}

pub(super) fn end_turn(
    write: &mut ThreadWrite<'_>,
    turn_id: TurnId,
    end: TurnEnd,
    changes: kratos_protocol::TurnChanges,
) -> Result<(), StoreError> {
    let (outcome, stop, failure) = match end.kind {
        TurnEndKind::Completed { report } => {
            if let Some(report) = report {
                write.append(ThreadEventBody::ItemCompleted {
                    item: report_item(&turn_id, report),
                    turn_id: turn_id.clone(),
                })?;
            }
            (TurnOutcome::Completed, Stop::Ordinary, None)
        }
        TurnEndKind::Interrupted => (TurnOutcome::Interrupted, Stop::Ordinary, None),
        TurnEndKind::Failed { error, stop } => (
            TurnOutcome::Failed {
                error: error.clone(),
            },
            stop,
            Some(error),
        ),
    };
    write.complete_turn(turn_id.clone(), outcome, changes, end.context)?;
    stop.pause(write, turn_id, failure)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn token_counts_that_overflow_give_no_context_and_never_a_panic() {
        let context = TurnContext {
            last: Some(IterationTokens {
                input_tokens: i64::MAX,
                cache_creation_input_tokens: 1,
                cache_read_input_tokens: 1,
                output_tokens: 1,
            }),
            windows: BTreeMap::new(),
        };

        assert_eq!(context_usage(&context, None), None);
    }
}
