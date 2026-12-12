macro_rules! string_id {
    ($(#[$attribute:meta])* $name:ident) => {
        $(#[$attribute])*
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(id: String) -> $name {
                $name(id)
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

mod api;
mod approvals;
mod cli;
mod context_limit;
mod events;
mod messages;
mod places;
mod report_format;
pub mod routes;
mod skills;
mod socket;
mod text;
mod threads;
mod time;
mod turns;
mod usage;
mod workspaces;

pub use api::{
    ACTING_THREAD_HEADER, CLIENT_TOKEN_FILE, DEFAULT_PORT, ErrorBody, HOME_VAR, Health, engine_home,
};
pub use approvals::{
    AnswerQuestion, Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, ApprovalRequest,
    AskReason, DecideApproval, ExtraAccess, NetworkAccess, PathAccess, PathAccessMode, Question,
    QuestionId, QuestionItem, QuestionOption, QuestionOutcome,
};
pub use cli::{CliRelease, CliUpdate};
pub use context_limit::ContextLimit;
pub use events::{PauseReason, Seq, ThreadEvent, ThreadEventBody, TurnOrigin};
pub use messages::{
    MAX_MESSAGE_ID_CHARS, Message, MessageId, MessageInput, MessageOrigin, MessageStatus,
    PostMessage, QueueFull, SendMessage,
};
pub use places::{
    ArchiveThread, ArchivedThread, Cleanup, CommitThread, Committed, CreatePullRequest, LeftFiles,
    Ownership, Place, PlaceRequest, ProjectWorktree, PullRequest, ThreadDiff, Worktree, WorktreeId,
};
pub use report_format::{ReportFormat, ReportFormatError};
pub use skills::{Skill, SlashCommand, ThreadSkills};
pub use socket::{ClientMessage, LiveUpdate, ReplySoFar, ServerMessage};
pub use text::{RequiredText, is_javascript_whitespace};
pub use threads::{
    AccessLimit, CreateThread, HandOffThread, ListEvents, ListThreads, OutsideWrites, Permission,
    Provider, Thread, ThreadDetails, ThreadId, ThreadSandbox, ThreadSettings,
};
pub use time::{Timestamp, TimestampError};
pub use turns::{
    AgentItem, CappedText, CommandResult, ContextUsage, FileChange, FileChangeKind, ItemStatus,
    TurnChanges, TurnId, TurnOutcome,
};
pub use usage::{
    AccountUsage, Allowance, Continuation, ContinuationId, ContinuationState, UsageBucket,
    UsageReport, UsageWait, UsageWindow,
};
pub use workspaces::{CreateWorkspace, Workspace, WorkspaceId};
