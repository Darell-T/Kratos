use std::collections::BTreeMap;

use serde::de::Deserializer;
use serde::{Deserialize, Serialize};

use crate::{
    Approval, ContextLimit, Message, PauseReason, Place, PlaceRequest, Question, ReportFormat,
    RequiredText, Seq, Timestamp, TurnId, WorkspaceId,
};

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
    ThreadId
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: ThreadId,
    pub workspace_id: WorkspaceId,
    pub title: String,
    pub provider: Provider,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Claude,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Codex, Provider::Claude];

    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Codex => "codex",
            Provider::Claude => "claude",
        }
    }
}

const _: () = match Provider::Codex {
    Provider::Codex | Provider::Claude => {}
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateThread {
    #[serde(deserialize_with = "trimmed_workspace_id")]
    pub workspace_id: WorkspaceId,
    pub title: RequiredText,
    pub provider: Provider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<ThreadSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<PlaceRequest>,
}

impl CreateThread {
    pub fn settings_or_default(&self) -> ThreadSettings {
        self.settings.clone().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    AskMe,
    ApproveForMe,
    FullAccess,
}

impl Permission {
    pub const ALL: [Permission; 3] = [
        Permission::AskMe,
        Permission::ApproveForMe,
        Permission::FullAccess,
    ];
}

const _: () = match Permission::AskMe {
    Permission::AskMe | Permission::ApproveForMe | Permission::FullAccess => {}
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadSettings {
    pub model: Option<RequiredText>,
    pub permission: Permission,
    pub plan_mode: bool,
    pub context_limit_tokens: Option<ContextLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_format: Option<ReportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
}

impl Effort {
    pub const ALL: [Effort; 6] = [
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::Xhigh,
        Effort::Max,
        Effort::Ultra,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
            Effort::Ultra => "ultra",
        }
    }
}

impl Default for ThreadSettings {
    fn default() -> ThreadSettings {
        ThreadSettings {
            model: None,
            permission: Permission::AskMe,
            plan_mode: false,
            context_limit_tokens: None,
            report_format: None,
            effort: None,
        }
    }
}

impl ThreadSettings {
    pub fn access(&self) -> AccessLimit {
        AccessLimit {
            permission: self.permission,
            plan_mode: self.plan_mode,
        }
    }

    pub fn validate_report_format(&self) -> Result<(), crate::ReportFormatError> {
        self.report_format
            .as_ref()
            .map_or(Ok(()), ReportFormat::validate)
    }

    pub fn turn_report_format(&self) -> Option<&ReportFormat> {
        self.report_format.as_ref().filter(|_| !self.plan_mode)
    }

    pub fn limited_to(&self, limit: AccessLimit) -> ThreadSettings {
        let access = self.access().intersect(limit);
        ThreadSettings {
            permission: access.permission,
            plan_mode: access.plan_mode,
            ..self.clone()
        }
    }

    pub fn limited_by(&self, limit: Option<AccessLimit>) -> ThreadSettings {
        match limit {
            Some(limit) => self.limited_to(limit),
            None => self.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessLimit {
    pub permission: Permission,
    pub plan_mode: bool,
}

impl AccessLimit {
    pub const FULL: AccessLimit = AccessLimit {
        permission: Permission::FullAccess,
        plan_mode: false,
    };

    pub fn covers(self, other: AccessLimit) -> bool {
        self.intersect(other) == other
    }

    fn intersect(self, other: AccessLimit) -> AccessLimit {
        AccessLimit {
            permission: self.permission.min(other.permission),
            plan_mode: self.plan_mode || other.plan_mode,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadSandbox {
    pub extra_writable_roots: Vec<String>,
    pub outside_writes: OutsideWrites,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutsideWrites {
    Ask,
    Deny,
}

fn trimmed_workspace_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<WorkspaceId, D::Error> {
    RequiredText::deserialize(deserializer).map(|id| WorkspaceId::new(id.into_string()))
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListThreads {
    pub workspace_id: WorkspaceId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListEvents {
    #[serde(default)]
    pub after: Option<Seq>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDetails {
    #[serde(flatten)]
    pub thread: Thread,
    pub place: Place,
    pub archived_at: Option<Timestamp>,
    pub settings: ThreadSettings,
    pub paused: Option<PauseReason>,
    pub running_turn: Option<TurnId>,
    pub queue: Vec<Message>,
    pub drafts: Vec<Message>,
    pub approvals: Vec<Approval>,
    pub questions: Vec<Question>,
    pub last_seq: Seq,
}
