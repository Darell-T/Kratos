use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kratos_protocol::{Permission, ThreadSettings};

use crate::providers::paths::{ProtectedFolders, temp_folder, toml_key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Profile {
    Plan,
    AskMe,
    ApproveForMe,
    FullAccess,
}

impl Profile {
    pub(super) fn for_settings(settings: &ThreadSettings) -> Profile {
        match (settings.plan_mode, settings.permission) {
            (true, _) => Profile::Plan,
            (false, Permission::AskMe) => Profile::AskMe,
            (false, Permission::ApproveForMe) => Profile::ApproveForMe,
            (false, Permission::FullAccess) => Profile::FullAccess,
        }
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Profile::Plan => "kratos-plan",
            Profile::AskMe => "kratos-ask",
            Profile::ApproveForMe => "kratos-approve",
            Profile::FullAccess => ":danger-full-access",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NpmCache {
    Default,
    SandboxTemp,
}

impl NpmCache {
    pub(super) fn for_profile(profile: Profile) -> Self {
        match profile {
            Profile::AskMe | Profile::ApproveForMe => Self::SandboxTemp,
            Profile::Plan | Profile::FullAccess => Self::Default,
        }
    }

    pub(super) fn path(self) -> Option<PathBuf> {
        match self {
            Self::Default => None,
            Self::SandboxTemp => Some(temp_folder().join("kratos-npm-cache")),
        }
    }
}

pub(super) fn launch_arguments(protected: &ProtectedFolders, temp: &Path) -> Vec<OsString> {
    let deny = format!("{}=\"deny\"", toml_key(protected.kratos_home()));
    let workspaces = vec![
        r#"":root"="read""#.to_owned(),
        r#"":workspace_roots"="write""#.to_owned(),
        format!("{}=\"write\"", toml_key(temp)),
        deny.clone(),
    ];
    let tables = [
        (Profile::Plan, vec![r#"":root"="read""#.to_owned(), deny]),
        (Profile::AskMe, workspaces.clone()),
        (Profile::ApproveForMe, workspaces),
    ];
    let mut arguments = vec![
        "-c".into(),
        format!("default_permissions=\"{}\"", Profile::Plan.id()).into(),
    ];
    for (profile, entries) in tables {
        arguments.push("-c".into());
        arguments.push(
            format!(
                "permissions.{}.filesystem={{{}}}",
                profile.id(),
                entries.join(", ")
            )
            .into(),
        );
    }
    arguments.push("-c".into());
    arguments.push(
        format!(
            "permissions.{}.network.enabled=true",
            Profile::ApproveForMe.id()
        )
        .into(),
    );
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders() -> ProtectedFolders {
        let root = if cfg!(windows) {
            "C:\\Users\\u"
        } else {
            "/home/u"
        };
        let home = PathBuf::from(root);
        ProtectedFolders::new(home.join(".kratos"), Some(home.join(".codex")), Some(home))
    }

    #[test]
    fn sandboxed_profiles_write_only_workspaces_and_temp_and_full_access_has_no_sandbox() {
        let folders = folders();
        let arguments: Vec<String> = launch_arguments(&folders, Path::new("/tmp"))
            .into_iter()
            .map(|argument| argument.into_string().unwrap())
            .collect();
        let deny = format!("{}=\"deny\"", toml_key(folders.kratos_home()));
        let workspaces =
            format!(r#"":root"="read", ":workspace_roots"="write", "/tmp"="write", {deny}"#);
        let table = |id: &str| {
            arguments
                .iter()
                .find(|argument| argument.starts_with(&format!("permissions.{id}.filesystem=")))
                .cloned()
        };

        assert_eq!(
            table("kratos-plan"),
            Some(format!(
                r#"permissions.kratos-plan.filesystem={{":root"="read", {deny}}}"#
            ))
        );
        for id in ["kratos-ask", "kratos-approve"] {
            assert_eq!(
                table(id),
                Some(format!("permissions.{id}.filesystem={{{workspaces}}}"))
            );
        }
        assert_eq!(Profile::FullAccess.id(), ":danger-full-access");
        let network: Vec<&String> = arguments
            .iter()
            .filter(|argument| argument.contains("network"))
            .collect();
        assert_eq!(network, ["permissions.kratos-approve.network.enabled=true"]);
    }
}
