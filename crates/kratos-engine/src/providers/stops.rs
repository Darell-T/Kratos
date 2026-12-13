use kratos_protocol::ThreadId;
use uuid::Uuid;

use super::ProviderError;
use super::commands::Reply;
use super::queue::QueueHost;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct StopId(pub Uuid);

#[derive(Default)]
pub(crate) enum StopRequest {
    #[default]
    NotRequested,
    Requested {
        stop_id: StopId,
        waiters: Vec<Reply<()>>,
    },
}

impl StopRequest {
    pub(crate) fn request(&mut self, waiter: Option<Reply<()>>) -> Option<StopId> {
        match self {
            Self::Requested { waiters, .. } => {
                waiters.extend(waiter);
                None
            }
            Self::NotRequested => {
                let stop_id = StopId(Uuid::new_v4());
                *self = Self::Requested {
                    stop_id,
                    waiters: waiter.into_iter().collect(),
                };
                Some(stop_id)
            }
        }
    }

    pub(crate) fn take_waiters(&mut self) -> Vec<Reply<()>> {
        match self {
            Self::Requested { waiters, .. } => std::mem::take(waiters),
            Self::NotRequested => Vec::new(),
        }
    }

    pub(crate) fn is_requested(&self) -> bool {
        matches!(self, Self::Requested { .. })
    }

    pub(crate) fn is_current(&self, id: StopId) -> bool {
        matches!(self, Self::Requested { stop_id, .. } if *stop_id == id)
    }
}

pub(crate) fn answer_stops(waiters: Vec<Reply<()>>) {
    for waiter in waiters {
        let _ = waiter.send(Ok(()));
    }
}

pub(crate) fn fail_stops(waiters: Vec<Reply<()>>, message: &str) {
    for waiter in waiters {
        let _ = waiter.send(Err(ProviderError::Unavailable(message.to_owned())));
    }
}

pub(crate) async fn draft_queued<H: QueueHost>(
    host: &mut H,
    thread_id: &ThreadId,
) -> Result<(), ProviderError> {
    host.write(thread_id, |write| write.draft_queued_messages())
        .await
        .map(drop)
}
