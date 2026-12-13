use std::collections::BTreeMap;

use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, ContinuationId, Message, MessageId,
    MessageInput, MessageOrigin, QuestionId, QuestionOutcome, ThreadId, ThreadSettings,
};
use tokio::sync::{mpsc, oneshot};

use super::queue::{self, QueueHost};
use super::{Continued, ProviderError, Sent};

pub(crate) type Reply<T> = oneshot::Sender<Result<T, ProviderError>>;

pub(crate) enum QueueCommand {
    Send {
        thread_id: ThreadId,
        message_id: MessageId,
        input: Vec<MessageInput>,
        origin: MessageOrigin,
        reply: Reply<Sent>,
    },
    Steer {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    Remove {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    Retry {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    Continue {
        thread_id: ThreadId,
        continuation_id: ContinuationId,
        reply: Reply<Continued>,
    },
    Resume {
        thread_id: ThreadId,
        reply: Reply<()>,
    },
    Stop {
        thread_id: ThreadId,
        reply: Reply<()>,
    },
}

pub(crate) enum ThreadCommand {
    SetSettings {
        thread_id: ThreadId,
        settings: ThreadSettings,
        reply: Reply<()>,
    },
    CheckSettings {
        settings: ThreadSettings,
        reply: Reply<()>,
    },
    Access {
        thread_id: ThreadId,
        reply: Reply<AccessLimit>,
    },
    RunsBackgroundWork {
        thread_id: ThreadId,
        reply: Reply<bool>,
    },
    Close {
        thread_id: ThreadId,
        reply: Reply<()>,
    },
    Decide {
        approval_id: ApprovalId,
        decision: ApprovalDecision,
        reply: Reply<ApprovalOutcome>,
    },
    Answer {
        question_id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
        reply: Reply<QuestionOutcome>,
    },
}

pub(crate) enum CommonCommand {
    Queue(QueueCommand),
    Thread(ThreadCommand),
}

pub(crate) async fn forward_frames<I, E>(
    mut incoming: mpsc::Receiver<I>,
    frames: mpsc::Sender<E>,
    mut build: impl FnMut(I) -> E,
) {
    while let Some(item) = incoming.recv().await {
        if frames.send(build(item)).await.is_err() {
            return;
        }
    }
}

macro_rules! forward_common_methods {
    () => {
        pub async fn decide(
            &self,
            approval_id: kratos_protocol::ApprovalId,
            decision: kratos_protocol::ApprovalDecision,
        ) -> Result<kratos_protocol::ApprovalOutcome, ProviderError> {
            self.commands.decide(approval_id, decision).await
        }

        pub async fn answer(
            &self,
            question_id: kratos_protocol::QuestionId,
            answers: std::collections::BTreeMap<String, Vec<String>>,
            limit: Option<kratos_protocol::AccessLimit>,
        ) -> Result<kratos_protocol::QuestionOutcome, ProviderError> {
            self.commands.answer(question_id, answers, limit).await
        }

        pub async fn send(
            &self,
            thread_id: kratos_protocol::ThreadId,
            message_id: kratos_protocol::MessageId,
            input: Vec<kratos_protocol::MessageInput>,
            origin: kratos_protocol::MessageOrigin,
        ) -> Result<crate::providers::Sent, ProviderError> {
            self.commands
                .send(thread_id, message_id, input, origin)
                .await
        }

        pub async fn steer(
            &self,
            thread_id: kratos_protocol::ThreadId,
            message_id: kratos_protocol::MessageId,
        ) -> Result<kratos_protocol::Message, ProviderError> {
            self.commands.steer(thread_id, message_id).await
        }

        pub async fn remove(
            &self,
            thread_id: kratos_protocol::ThreadId,
            message_id: kratos_protocol::MessageId,
        ) -> Result<kratos_protocol::Message, ProviderError> {
            self.commands.remove(thread_id, message_id).await
        }

        pub async fn retry(
            &self,
            thread_id: kratos_protocol::ThreadId,
            message_id: kratos_protocol::MessageId,
        ) -> Result<kratos_protocol::Message, ProviderError> {
            self.commands.retry(thread_id, message_id).await
        }

        pub async fn stop(
            &self,
            thread_id: kratos_protocol::ThreadId,
        ) -> Result<(), ProviderError> {
            self.commands.stop(thread_id).await
        }

        pub async fn resume(
            &self,
            thread_id: kratos_protocol::ThreadId,
        ) -> Result<(), ProviderError> {
            self.commands.resume(thread_id).await
        }

        pub async fn set_settings(
            &self,
            thread_id: kratos_protocol::ThreadId,
            settings: kratos_protocol::ThreadSettings,
        ) -> Result<(), ProviderError> {
            self.commands.set_settings(thread_id, settings).await
        }

        pub(crate) async fn check_settings(
            &self,
            settings: kratos_protocol::ThreadSettings,
        ) -> Result<(), ProviderError> {
            self.commands.check_settings(settings).await
        }

        pub async fn access(
            &self,
            thread_id: kratos_protocol::ThreadId,
        ) -> Result<kratos_protocol::AccessLimit, ProviderError> {
            self.commands.access(thread_id).await
        }

        pub async fn runs_background_work(
            &self,
            thread_id: kratos_protocol::ThreadId,
        ) -> Result<bool, ProviderError> {
            self.commands.runs_background_work(thread_id).await
        }

        pub async fn close_archived(
            &self,
            thread_id: kratos_protocol::ThreadId,
        ) -> Result<(), ProviderError> {
            self.commands.close_archived(thread_id).await
        }

        pub(crate) async fn continue_thread(
            &self,
            thread_id: kratos_protocol::ThreadId,
            continuation_id: kratos_protocol::ContinuationId,
        ) -> Result<crate::providers::Continued, ProviderError> {
            self.commands
                .continue_thread(thread_id, continuation_id)
                .await
        }
    };
}

pub(crate) use forward_common_methods;

pub(crate) async fn ask<C, T>(
    commands: &mpsc::Sender<C>,
    build: impl FnOnce(Reply<T>) -> C,
) -> Result<T, ProviderError> {
    let (reply, result) = oneshot::channel();
    commands
        .send(build(reply))
        .await
        .map_err(|_| ProviderError::Stopped)?;
    result.await.map_err(|_| ProviderError::Stopped)?
}

pub(crate) struct CommandClient<C> {
    commands: mpsc::Sender<C>,
}

impl<C> Clone for CommandClient<C> {
    fn clone(&self) -> Self {
        Self {
            commands: self.commands.clone(),
        }
    }
}

impl<C> CommandClient<C> {
    pub(crate) fn new(commands: mpsc::Sender<C>) -> Self {
        Self { commands }
    }

    pub(crate) async fn ask<T>(
        &self,
        build: impl FnOnce(Reply<T>) -> C,
    ) -> Result<T, ProviderError> {
        ask(&self.commands, build).await
    }

    pub(crate) async fn shutdown(&self, build: impl FnOnce(oneshot::Sender<()>) -> C) {
        let (reply, done) = oneshot::channel();
        if self.commands.send(build(reply)).await.is_ok() {
            let _ = done.await;
        }
    }
}

impl<C> CommandClient<C>
where
    C: From<QueueCommand> + From<ThreadCommand>,
{
    pub(crate) async fn send(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
        input: Vec<MessageInput>,
        origin: MessageOrigin,
    ) -> Result<Sent, ProviderError> {
        self.ask(|reply| {
            QueueCommand::Send {
                thread_id,
                message_id,
                input,
                origin,
                reply,
            }
            .into()
        })
        .await
    }

    pub(crate) async fn steer(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.ask(|reply| {
            QueueCommand::Steer {
                thread_id,
                message_id,
                reply,
            }
            .into()
        })
        .await
    }

    pub(crate) async fn remove(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.ask(|reply| {
            QueueCommand::Remove {
                thread_id,
                message_id,
                reply,
            }
            .into()
        })
        .await
    }

    pub(crate) async fn retry(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.ask(|reply| {
            QueueCommand::Retry {
                thread_id,
                message_id,
                reply,
            }
            .into()
        })
        .await
    }

    pub(crate) async fn stop(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.ask(|reply| QueueCommand::Stop { thread_id, reply }.into())
            .await
    }

    pub(crate) async fn resume(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.ask(|reply| QueueCommand::Resume { thread_id, reply }.into())
            .await
    }

    pub(crate) async fn continue_thread(
        &self,
        thread_id: ThreadId,
        continuation_id: ContinuationId,
    ) -> Result<Continued, ProviderError> {
        self.ask(|reply| {
            QueueCommand::Continue {
                thread_id,
                continuation_id,
                reply,
            }
            .into()
        })
        .await
    }

    pub(crate) async fn set_settings(
        &self,
        thread_id: ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.ask(|reply| {
            ThreadCommand::SetSettings {
                thread_id,
                settings,
                reply,
            }
            .into()
        })
        .await
    }

    pub(crate) async fn check_settings(
        &self,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.ask(|reply| ThreadCommand::CheckSettings { settings, reply }.into())
            .await
    }

    pub(crate) async fn access(&self, thread_id: ThreadId) -> Result<AccessLimit, ProviderError> {
        self.ask(|reply| ThreadCommand::Access { thread_id, reply }.into())
            .await
    }

    pub(crate) async fn runs_background_work(
        &self,
        thread_id: ThreadId,
    ) -> Result<bool, ProviderError> {
        self.ask(|reply| ThreadCommand::RunsBackgroundWork { thread_id, reply }.into())
            .await
    }

    pub(crate) async fn close_archived(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.ask(|reply| ThreadCommand::Close { thread_id, reply }.into())
            .await
    }

    pub(crate) async fn decide(
        &self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        self.ask(|reply| {
            ThreadCommand::Decide {
                approval_id,
                decision,
                reply,
            }
            .into()
        })
        .await
    }

    pub(crate) async fn answer(
        &self,
        question_id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError> {
        self.ask(|reply| {
            ThreadCommand::Answer {
                question_id,
                answers,
                limit,
                reply,
            }
            .into()
        })
        .await
    }
}

pub(crate) trait CommonActor: QueueHost {
    async fn dispatch(&mut self, thread_id: &ThreadId);
    async fn steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError>;
    async fn stop(&mut self, thread_id: &ThreadId, reply: Reply<()>);
    fn on_resumed(&mut self, _thread_id: &ThreadId, _result: &Result<(), ProviderError>) {}
    async fn set_settings(
        &mut self,
        thread_id: &ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError>;
    fn check_settings(&self, settings: &ThreadSettings) -> Result<(), ProviderError>;
    async fn access(&mut self, thread_id: &ThreadId) -> Result<AccessLimit, ProviderError>;
    fn runs_background_work(&mut self, thread_id: &ThreadId, reply: Reply<bool>);
    fn close_archived(&mut self, thread_id: &ThreadId, reply: Reply<()>);
    async fn decide(
        &mut self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError>;
    async fn answer(
        &mut self,
        question_id: QuestionId,
        answers: BTreeMap<String, Vec<String>>,
        limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError>;
}

pub(crate) async fn handle_common<A: CommonActor>(actor: &mut A, command: CommonCommand) {
    match command {
        CommonCommand::Queue(queue_command) => handle_queue(actor, queue_command).await,
        CommonCommand::Thread(thread_command) => handle_thread(actor, thread_command).await,
    }
}

async fn handle_queue<A: CommonActor>(actor: &mut A, command: QueueCommand) {
    match command {
        QueueCommand::Send {
            thread_id,
            message_id,
            input,
            origin,
            reply,
        } => {
            let sent = queue::send(actor, &thread_id, message_id, input, origin).await;
            let _ = reply.send(sent);
            actor.dispatch(&thread_id).await;
        }
        QueueCommand::Steer {
            thread_id,
            message_id,
            reply,
        } => {
            let _ = reply.send(actor.steer(&thread_id, message_id).await);
        }
        QueueCommand::Remove {
            thread_id,
            message_id,
            reply,
        } => {
            let removed = queue::remove(actor, &thread_id, message_id).await;
            let _ = reply.send(removed);
            actor.dispatch(&thread_id).await;
        }
        QueueCommand::Retry {
            thread_id,
            message_id,
            reply,
        } => {
            let retried = queue::retry(actor, &thread_id, message_id).await;
            let _ = reply.send(retried);
            actor.dispatch(&thread_id).await;
        }
        QueueCommand::Continue {
            thread_id,
            continuation_id,
            reply,
        } => {
            let continued = queue::continue_thread(actor, &thread_id, continuation_id).await;
            let _ = reply.send(continued);
            actor.dispatch(&thread_id).await;
        }
        QueueCommand::Resume { thread_id, reply } => {
            let resumed = queue::resume(actor, &thread_id).await;
            actor.on_resumed(&thread_id, &resumed);
            let _ = reply.send(resumed);
            actor.dispatch(&thread_id).await;
        }
        QueueCommand::Stop { thread_id, reply } => actor.stop(&thread_id, reply).await,
    }
}

async fn handle_thread<A: CommonActor>(actor: &mut A, command: ThreadCommand) {
    match command {
        ThreadCommand::SetSettings {
            thread_id,
            settings,
            reply,
        } => {
            let _ = reply.send(actor.set_settings(&thread_id, settings).await);
        }
        ThreadCommand::CheckSettings { settings, reply } => {
            let _ = reply.send(actor.check_settings(&settings));
        }
        ThreadCommand::Access { thread_id, reply } => {
            let _ = reply.send(actor.access(&thread_id).await);
        }
        ThreadCommand::RunsBackgroundWork { thread_id, reply } => {
            actor.runs_background_work(&thread_id, reply);
        }
        ThreadCommand::Close { thread_id, reply } => actor.close_archived(&thread_id, reply),
        ThreadCommand::Decide {
            approval_id,
            decision,
            reply,
        } => {
            let _ = reply.send(actor.decide(approval_id, decision).await);
        }
        ThreadCommand::Answer {
            question_id,
            answers,
            limit,
            reply,
        } => {
            let _ = reply.send(actor.answer(question_id, answers, limit).await);
        }
    }
}
