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

pub(super) struct TurnEnd {
    pub outcome: TurnOutcome,
    pub context: Option<ContextUsage>,
    pub stop: Stop,
    pub report: Option<serde_json::Value>,
}

impl ThreadState {
    pub(super) fn reported_end(&self, result: &TurnResult) -> TurnEnd {
        let turn = self.running_turn();
        let rejection = turn.and_then(|turn| turn.rejection.as_ref());
        let model = turn.and_then(|turn| turn.answering_model.as_deref());
        if self.is_stopping() {
            return TurnEnd {
                context: context_usage(&result.context, model),
                ..TurnEnd::interrupted()
            };
        }
        TurnEnd::of(result, rejection.filter(|r| !r.is_using_overage), model)
    }
}

impl TurnEnd {
    pub(super) fn failed(error: String) -> TurnEnd {
        TurnEnd {
            outcome: TurnOutcome::Failed { error },
            context: None,
            stop: Stop::Ordinary,
            report: None,
        }
    }

    pub(super) fn interrupted() -> TurnEnd {
        TurnEnd {
            outcome: TurnOutcome::Interrupted,
            context: None,
            stop: Stop::Ordinary,
            report: None,
        }
    }

    pub(super) fn of(
        result: &TurnResult,
        rejection: Option<&Rejection>,
        answering: Option<&str>,
    ) -> TurnEnd {
        let outcome = match &result.outcome {
            ClaudeOutcome::Completed => TurnOutcome::Completed,
            ClaudeOutcome::Interrupted => TurnOutcome::Interrupted,
            ClaudeOutcome::Failed { error } => TurnOutcome::Failed {
                error: error.clone(),
            },
        };
        let stop = match (&outcome, rejection) {
            (TurnOutcome::Failed { .. }, Some(refused)) => Stop::UsageLimit {
                resets_at: refused.resets_at.clone(),
            },
            _ => Stop::Ordinary,
        };
        TurnEnd {
            outcome,
            context: context_usage(&result.context, answering),
            stop,
            report: result.structured_output.clone(),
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

pub(super) fn end_turn(
    write: &mut ThreadWrite<'_>,
    turn_id: TurnId,
    end: TurnEnd,
    changes: kratos_protocol::TurnChanges,
) -> Result<(), StoreError> {
    let TurnEnd {
        outcome,
        context,
        stop,
        report,
    } = end;
    if let Some(report) = report {
        write.append(ThreadEventBody::ItemCompleted {
            item: report_item(&turn_id, report),
            turn_id: turn_id.clone(),
        })?;
    }
    let failure = match &outcome {
        TurnOutcome::Failed { error } => Some(error.clone()),
        TurnOutcome::Completed | TurnOutcome::Interrupted => None,
    };
    write.complete_turn(turn_id.clone(), outcome, changes, context)?;
    match (stop, failure) {
        (Stop::UsageLimit { resets_at }, _) => {
            write.pause(PauseReason::UsageLimit { turn_id, resets_at })?;
            Ok(())
        }
        (Stop::Ordinary, Some(error)) => {
            pause_if_waiting(write, PauseReason::TurnFailed { turn_id, error })
        }
        (Stop::Ordinary, None) => Ok(()),
    }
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
