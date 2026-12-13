use kratos_protocol::{AskReason, Permission, ThreadSettings};

use crate::providers::writes;
pub(super) use crate::providers::writes::Destination;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    File(Destination),
    Command { flagged: bool },
    Read,
    Fetch,
    ProtectedRead,
    Free,
    Unchecked,
    Question,
    ExitPlan,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Allow,
    Ask(AskReason),
    Question,
    Deny,
}

pub(super) fn decide(settings: &ThreadSettings, action: Action) -> Decision {
    match action {
        Action::Question => Decision::Question,
        Action::Free => Decision::Allow,
        Action::Invalid => Decision::Deny,
        Action::Unchecked => Decision::Ask(AskReason::Unchecked),
        Action::File(destination) => {
            writes::asks(settings, destination).map_or(Decision::Allow, Decision::Ask)
        }
        Action::ProtectedRead
        | Action::ExitPlan
        | Action::Command { .. }
        | Action::Read
        | Action::Fetch => decide_mode(settings, action),
    }
}

fn decide_mode(settings: &ThreadSettings, action: Action) -> Decision {
    match (action, settings.plan_mode, settings.permission) {
        (Action::ProtectedRead, false, Permission::FullAccess) => Decision::Allow,
        (Action::ProtectedRead, _, _) => Decision::Deny,
        (Action::ExitPlan, true, _) => Decision::Deny,
        (Action::Command { flagged: true }, _, _) => Decision::Ask(AskReason::Dangerous),
        (Action::Read, true, _) => Decision::Allow,
        (_, true, _) | (_, _, Permission::AskMe) => Decision::Ask(AskReason::AskEveryAction),
        _ => Decision::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_permission_and_plan_mode_obeys_the_complete_tool_table() {
        for permission in Permission::ALL {
            for plan_mode in [false, true] {
                assert_policy_row(permission, plan_mode);
            }
        }
    }

    fn assert_policy_row(permission: Permission, plan_mode: bool) {
        let settings = ThreadSettings {
            permission,
            plan_mode,
            ..ThreadSettings::default()
        };
        let (ordinary, read, protected_read, exit_plan) = expected_row(permission, plan_mode);
        assert_eq!(decide(&settings, Action::Read), read);
        assert_eq!(decide(&settings, Action::Free), Decision::Allow);
        for action in [
            Action::Fetch,
            Action::File(Destination::Inside),
            Action::Command { flagged: false },
        ] {
            assert_eq!(decide(&settings, action), ordinary);
        }
        assert_eq!(decide(&settings, Action::Question), Decision::Question);
        assert_eq!(decide(&settings, Action::Invalid), Decision::Deny);
        assert_eq!(decide(&settings, Action::ProtectedRead), protected_read);
        assert_eq!(
            decide(&settings, Action::Unchecked),
            Decision::Ask(AskReason::Unchecked)
        );
        assert_eq!(
            decide(
                &settings,
                Action::File(Destination::Protected("credentials".into()))
            ),
            Decision::Ask(AskReason::ProtectedFolder {
                path: "credentials".into()
            })
        );
        assert_eq!(
            decide(&settings, Action::Command { flagged: true }),
            Decision::Ask(AskReason::Dangerous)
        );
        assert_eq!(decide(&settings, Action::ExitPlan), exit_plan);
    }

    fn expected_row(
        permission: Permission,
        plan_mode: bool,
    ) -> (Decision, Decision, Decision, Decision) {
        let ordinary = if permission == Permission::AskMe || plan_mode {
            Decision::Ask(AskReason::AskEveryAction)
        } else {
            Decision::Allow
        };
        let read = if plan_mode || permission != Permission::AskMe {
            Decision::Allow
        } else {
            Decision::Ask(AskReason::AskEveryAction)
        };
        let protected = if permission == Permission::FullAccess && !plan_mode {
            Decision::Allow
        } else {
            Decision::Deny
        };
        let exit_plan = if plan_mode {
            Decision::Deny
        } else {
            ordinary.clone()
        };
        (ordinary, read, protected, exit_plan)
    }
}
