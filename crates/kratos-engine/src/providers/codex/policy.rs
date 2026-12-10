//! What Kratos does with each request Codex sends for approval: accept it, or ask the user and say
//! why. Every turn runs under Codex's `untrusted` approval policy, which measurement showed sends
//! every command and every patch here first, so this is where the thread's permission takes
//! effect.

use std::path::Path;

use kratos_codex_client::types;
use kratos_command_safety::{
    DangerousCommandPlatform, reads_commands_from_input, split_command_text,
};
use kratos_protocol::{
    AskReason, ExtraAccess, FileChange, FileChangeKind, Permission, ThreadSettings,
};

use super::profiles::{Profile, ProtectedFolders};
use crate::providers::danger;
use crate::providers::writes::{self, Destination};

/// The policy every thread and turn opens with, so each request reaches this module first.
pub(super) const APPROVAL_POLICY: types::AskForApproval = types::AskForApproval::Untrusted;
/// Codex's requests go to the user through Kratos, never to Codex's own reviewer.
pub(super) const APPROVALS_REVIEWER: types::ApprovalsReviewer = types::ApprovalsReviewer::User;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    Ask(AskReason),
    /// Refuse without asking, because Codex would ignore the user's yes.
    Decline,
}

/// The parts of a command approval request the decision reads.
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Codex asks for more paths and for network access separately, in any combination"
)]
pub(super) struct CommandRequest<'a> {
    /// The command as Codex shows it: its words joined with shell quoting.
    pub command: Option<&'a str>,
    /// The agent's reason for asking, which Codex sends with a request to leave the sandbox.
    pub reason: Option<&'a str>,
    pub wants_more_permissions: bool,
    pub wants_network: bool,
}

/// Ask me asks about everything. Under the other permissions a command runs without asking
/// unless it asks to leave the sandbox, the dangerous-command check flags it for anything but a
/// delete, or it starts a shell or interpreter whose later input Kratos would never see. Plan mode
/// changes the sandbox, not what asks: its profile writes nothing. A request the sandbox cannot
/// grant is declined before any of that.
pub(super) fn decide_command(
    settings: &ThreadSettings,
    request: &CommandRequest<'_>,
    platform: DangerousCommandPlatform,
) -> Verdict {
    if sandbox_cannot_grant(settings, request) {
        return Verdict::Decline;
    }
    if asks_every_action(settings.permission) {
        return Verdict::Ask(AskReason::AskEveryAction);
    }
    if request.reason.is_some() || request.wants_more_permissions || request.wants_network {
        return Verdict::Ask(AskReason::Escalation);
    }
    let Some(words) = request.command.and_then(split_command_text) else {
        return Verdict::Ask(AskReason::Unchecked);
    };
    if danger::is_dangerous(&words, platform) {
        return Verdict::Ask(AskReason::Dangerous);
    }
    if reads_commands_from_input(&words) {
        return Verdict::Ask(AskReason::Unchecked);
    }
    Verdict::Accept
}

/// An approved patch writes wherever its paths point, outside the sandbox, so its paths decide, by
/// the rule a Claude write follows: Approve for me asks before a write outside the workspace.
/// `changes` is `None` when Codex has not said which files the patch touches. Relative paths are
/// read against the thread's `folder`.
pub fn decide_patch(
    settings: &ThreadSettings,
    changes: Option<&[FileChange]>,
    asks_for_root: bool,
    folder: &Path,
    protected: &ProtectedFolders,
) -> Verdict {
    let Some(changes) = changes else {
        return Verdict::Ask(AskReason::Unchecked);
    };
    let mut lands = Destination::Inside;
    for path in changes.iter().flat_map(changed_paths) {
        match writes::destination(&folder.join(path), folder, protected) {
            Ok(Destination::Inside) => {}
            Ok(Destination::Outside) => lands = Destination::Outside,
            Ok(guarded @ Destination::Protected(_)) => lands = guarded,
            Err(_) => return Verdict::Ask(AskReason::Unchecked),
        }
        if matches!(lands, Destination::Protected(_)) {
            break;
        }
    }
    if let Some(reason) = writes::asks(settings, lands) {
        return Verdict::Ask(reason);
    }
    if asks_for_root {
        return Verdict::Ask(AskReason::Escalation);
    }
    Verdict::Accept
}

pub(super) fn decide_permissions(settings: &ThreadSettings, access: &ExtraAccess) -> Verdict {
    if denies_sandbox_widening(settings, !access.paths.is_empty(), access.network.is_some()) {
        return Verdict::Decline;
    }
    Verdict::Ask(AskReason::Escalation)
}

/// Every sandboxed profile denies Kratos's data folder, so the agent cannot read the client token.
/// While a profile denies a folder, Codex 0.159.1 runs an approved request to leave the sandbox, or
/// to widen it, inside the same sandbox, and the write the user approved still fails. A request
/// for network access is the exception: Codex still honors it.
fn sandbox_cannot_grant(settings: &ThreadSettings, request: &CommandRequest<'_>) -> bool {
    let wants_out = request.reason.is_some() || request.wants_more_permissions;
    denies_sandbox_widening(settings, wants_out, request.wants_network)
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "leaving the sandbox and reaching the network are separate asks, in any combination"
)]
fn denies_sandbox_widening(
    settings: &ThreadSettings,
    wants_out: bool,
    wants_network: bool,
) -> bool {
    wants_out && !wants_network && Profile::for_settings(settings) != Profile::FullAccess
}

fn asks_every_action(permission: Permission) -> bool {
    match permission {
        Permission::AskMe => true,
        Permission::ApproveForMe | Permission::FullAccess => false,
    }
}

/// The file a change writes, and the file a move writes to.
fn changed_paths(change: &FileChange) -> impl Iterator<Item = &str> {
    let moved_to = match &change.kind {
        FileChangeKind::Update {
            move_path: Some(path),
        } => Some(path.as_str()),
        _ => None,
    };
    std::iter::once(change.path.as_str()).chain(moved_to)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use kratos_protocol::CappedText;

    use super::*;

    const POSIX: DangerousCommandPlatform = DangerousCommandPlatform::Posix;

    fn settings(permission: Permission, plan_mode: bool) -> ThreadSettings {
        ThreadSettings {
            permission,
            plan_mode,
            ..ThreadSettings::default()
        }
    }

    fn command(text: &str) -> CommandRequest<'_> {
        CommandRequest {
            command: Some(text),
            reason: None,
            wants_more_permissions: false,
            wants_network: false,
        }
    }

    fn protected() -> ProtectedFolders {
        let home = PathBuf::from("/home/u");
        ProtectedFolders::new(home.join(".kratos"), Some(home.join(".codex")), Some(home))
    }

    fn change(path: &str, kind: FileChangeKind) -> FileChange {
        FileChange {
            path: path.to_owned(),
            kind,
            diff: CappedText::new("", 0),
        }
    }

    #[test]
    fn each_permission_asks_about_what_it_should() {
        // Catches a delete that asks, an Ask me thread that runs anything unasked, and a check
        // that misses a bare shell started inside Codex's login shell wrapper.
        let cases = [
            (
                "/bin/bash -lc 'cargo test'",
                Permission::AskMe,
                Verdict::Ask(AskReason::AskEveryAction),
            ),
            (
                "/bin/bash -lc 'cargo test'",
                Permission::ApproveForMe,
                Verdict::Accept,
            ),
            (
                "/bin/bash -lc 'cargo test'",
                Permission::FullAccess,
                Verdict::Accept,
            ),
            (
                "/bin/bash -lc 'rm -rf build'",
                Permission::ApproveForMe,
                Verdict::Accept,
            ),
            (
                "/bin/bash -lc 'rm -rf build'",
                Permission::FullAccess,
                Verdict::Accept,
            ),
            (
                "/bin/bash -lc bash",
                Permission::FullAccess,
                Verdict::Ask(AskReason::Unchecked),
            ),
            (
                "/bin/bash -lc 'unclosed",
                Permission::FullAccess,
                Verdict::Ask(AskReason::Unchecked),
            ),
        ];
        for (text, permission, expected) in cases {
            for plan_mode in [false, true] {
                let verdict =
                    decide_command(&settings(permission, plan_mode), &command(text), POSIX);
                assert_eq!(
                    verdict, expected,
                    "{text} under {permission:?}, plan {plan_mode}"
                );
            }
        }
    }

    #[test]
    fn opening_a_web_address_asks_under_full_access_and_a_delete_does_not() {
        let full_access = settings(Permission::FullAccess, false);
        for (text, expected) in [
            (
                "powershell.exe -Command 'Start-Process https://example.com'",
                Verdict::Ask(AskReason::Dangerous),
            ),
            (
                r"powershell.exe -Command 'Remove-Item -Recurse -Force C:\Users\me'",
                Verdict::Accept,
            ),
        ] {
            assert_eq!(
                decide_command(
                    &full_access,
                    &command(text),
                    DangerousCommandPlatform::Windows
                ),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn a_request_to_leave_the_sandbox_asks_under_full_access() {
        // Catches an escalation accepted under Full access, which would hand the agent extra
        // permissions such as a write root in a protected folder.
        let escalations = [
            CommandRequest {
                reason: Some("needs ~/.ssh"),
                ..command("/bin/bash -lc ls")
            },
            CommandRequest {
                wants_more_permissions: true,
                ..command("/bin/bash -lc ls")
            },
            CommandRequest {
                wants_network: true,
                ..command("/bin/bash -lc 'curl example.com'")
            },
        ];
        for request in escalations {
            let verdict = decide_command(&settings(Permission::FullAccess, false), &request, POSIX);
            assert_eq!(verdict, Verdict::Ask(AskReason::Escalation), "{request:?}");
        }
    }

    #[test]
    fn a_sandboxed_thread_declines_a_request_to_leave_the_sandbox_without_asking() {
        // Catches asking the user a question whose yes changes nothing: Codex keeps the command in
        // the sandbox, so the approved write fails. Network access still asks, because Codex
        // honors it.
        let leaving = [
            CommandRequest {
                reason: Some("needs ~/Desktop"),
                ..command("/bin/bash -lc 'touch ~/Desktop/a'")
            },
            CommandRequest {
                wants_more_permissions: true,
                ..command("/bin/bash -lc 'touch ~/Desktop/a'")
            },
        ];
        let network = CommandRequest {
            reason: Some("needs the registry"),
            wants_network: true,
            ..command("/bin/bash -lc 'curl example.com'")
        };
        let sandboxed = [
            settings(Permission::AskMe, false),
            settings(Permission::ApproveForMe, false),
            settings(Permission::ApproveForMe, true),
            settings(Permission::FullAccess, true),
        ];
        for settings in &sandboxed {
            for request in &leaving {
                let verdict = decide_command(settings, request, POSIX);
                assert_eq!(verdict, Verdict::Decline, "{settings:?} {request:?}");
            }
            let verdict = decide_command(settings, &network, POSIX);
            assert!(
                matches!(verdict, Verdict::Ask(_)),
                "{settings:?} {verdict:?}"
            );
        }
    }

    #[test]
    fn a_patch_into_a_protected_folder_asks_whatever_the_permission() {
        // Catches the measured gap: an approved patch writes into a read-only protected folder,
        // and a move counts as a write to its destination.
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap();
        let folder = home.join("work/repo");
        std::fs::create_dir_all(&folder).unwrap();
        let protected = ProtectedFolders::new(home.join(".kratos"), None, Some(home.clone()));
        let into_ssh = [change(
            &home.join(".ssh/config").to_string_lossy(),
            FileChangeKind::Add,
        )];
        let moved_into_kratos = [change(
            "notes.md",
            FileChangeKind::Update {
                move_path: Some("../../.kratos/notes.md".into()),
            },
        )];
        for changes in [&into_ssh[..], &moved_into_kratos] {
            let verdict = decide_patch(
                &settings(Permission::FullAccess, false),
                Some(changes),
                false,
                &folder,
                &protected,
            );
            assert!(
                matches!(verdict, Verdict::Ask(AskReason::ProtectedFolder { .. })),
                "{changes:?}"
            );
        }
    }

    #[test]
    fn under_approve_for_me_a_patch_outside_the_workspace_asks_as_a_claude_write_does() {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        std::fs::create_dir_all(&target).unwrap();
        let root = tempfile::Builder::new()
            .prefix("patch-scope-")
            .tempdir_in(target)
            .unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        assert!(!base.starts_with(std::fs::canonicalize(std::env::temp_dir()).unwrap()));
        let folder = base.join("repo");
        std::fs::create_dir_all(&folder).unwrap();
        let protected = ProtectedFolders::new(base.join(".kratos"), None, None);
        let inside = [change("src/lib.rs", FileChangeKind::Add)];
        let outside = [change("../profile.ps1", FileChangeKind::Add)];
        for (permission, changes, expected) in [
            (Permission::ApproveForMe, &inside[..], Verdict::Accept),
            (
                Permission::ApproveForMe,
                &outside[..],
                Verdict::Ask(AskReason::Escalation),
            ),
            (Permission::FullAccess, &outside[..], Verdict::Accept),
        ] {
            let verdict = decide_patch(
                &settings(permission, false),
                Some(changes),
                false,
                &folder,
                &protected,
            );
            assert_eq!(verdict, expected, "{permission:?} {changes:?}");
        }
    }

    #[test]
    fn a_patch_asks_under_ask_me_and_plan_mode_and_when_its_files_are_unknown() {
        // Catches a planning thread whose patch is accepted, which would write despite its
        // read-only sandbox, and a patch accepted before Kratos saw which files it touches.
        let folder = Path::new("/work/repo");
        let inside = [change(
            "src/main.rs",
            FileChangeKind::Update { move_path: None },
        )];
        let decide = |permission, plan_mode, changes| {
            decide_patch(
                &settings(permission, plan_mode),
                changes,
                false,
                folder,
                &protected(),
            )
        };

        assert_eq!(
            decide(Permission::AskMe, false, Some(&inside[..])),
            Verdict::Ask(AskReason::AskEveryAction)
        );
        assert_eq!(
            decide(Permission::FullAccess, true, Some(&inside[..])),
            Verdict::Ask(AskReason::AskEveryAction)
        );
        assert_eq!(
            decide(Permission::ApproveForMe, false, None),
            Verdict::Ask(AskReason::Unchecked)
        );
        assert_eq!(
            decide(Permission::ApproveForMe, false, Some(&inside[..])),
            Verdict::Accept
        );
    }
}
