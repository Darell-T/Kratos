use kratos_protocol::Permission;

use crate::members::Role;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Read,
    Write,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    InsideWorktree,
    OutsideWorktree,
    ProtectedFolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    Ordinary,
    PotentiallyDangerous,
    Destructive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Action {
    pub kind: ActionKind,
    pub place: Place,
    pub risk: Risk,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    Allow,
    Ask,
    Deny,
}

pub fn approval(role: Role, permission: Permission, action: Action) -> Approval {
    if action.kind == ActionKind::Read && action.place != Place::ProtectedFolder {
        return Approval::Allow;
    }
    match role {
        Role::Planner => Approval::Deny,
        Role::Reviewer => reviewer_approval(action),
        Role::Implementer => implementer_approval(permission, action),
    }
}

fn reviewer_approval(action: Action) -> Approval {
    if action.place != Place::InsideWorktree {
        return Approval::Deny;
    }
    if action.risk == Risk::Ordinary {
        Approval::Allow
    } else {
        Approval::Ask
    }
}

fn implementer_approval(permission: Permission, action: Action) -> Approval {
    let flagged = match permission {
        Permission::AskMe => true,
        Permission::ApproveForMe => action.risk >= Risk::PotentiallyDangerous,
        Permission::FullAccess => action.risk == Risk::Destructive,
    };
    let leaves_worktree = action.place == Place::OutsideWorktree
        && (permission == Permission::AskMe || action.risk >= Risk::PotentiallyDangerous);
    if flagged || leaves_worktree || action.place == Place::ProtectedFolder {
        Approval::Ask
    } else {
        Approval::Allow
    }
}
