//! The code editors installed on this machine, and how to open a file in one at a line. An editor counts as installed
//! when its command is on the PATH or its app is where its installer puts it. Files open through the editor's own
//! link scheme (`zed://file/...`), which the system hands to the editor, so nothing is run directly.

use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::assets::Icon;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Editor {
    Zed,
    Cursor,
    VsCode,
    Windsurf,
}

impl Editor {
    const ALL: [Self; 4] = [Self::Zed, Self::Cursor, Self::VsCode, Self::Windsurf];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Zed => "Zed",
            Self::Cursor => "Cursor",
            Self::VsCode => "VS Code",
            Self::Windsurf => "Windsurf",
        }
    }

    pub(crate) fn mark(self) -> Icon {
        match self {
            Self::Zed => Icon::ZED,
            Self::Cursor => Icon::CURSOR,
            Self::VsCode => Icon::VSCODE,
            Self::Windsurf => Icon::WINDSURF,
        }
    }

    /// The command its installer puts on the PATH.
    fn command(self) -> &'static str {
        match self {
            Self::Zed => "zed",
            Self::Cursor => "cursor",
            Self::VsCode => "code",
            Self::Windsurf => "windsurf",
        }
    }

    fn scheme(self) -> &'static str {
        match self {
            Self::Zed => "zed",
            Self::Cursor => "cursor",
            Self::VsCode => "vscode",
            Self::Windsurf => "windsurf",
        }
    }

    /// Where its installer puts the app, relative to the per-user programs folder on Windows and to the
    /// Applications folder on macOS.
    fn app(self) -> (&'static str, &'static str) {
        match self {
            Self::Zed => ("Zed/Zed.exe", "Zed.app"),
            Self::Cursor => ("cursor/Cursor.exe", "Cursor.app"),
            Self::VsCode => ("Microsoft VS Code/Code.exe", "Visual Studio Code.app"),
            Self::Windsurf => ("Windsurf/Windsurf.exe", "Windsurf.app"),
        }
    }

    /// The link that opens `path` at `line` in this editor.
    pub(crate) fn link(self, path: &Path, line: u32) -> String {
        let path = path.to_string_lossy().replace('\\', "/");
        let path = path.strip_prefix('/').unwrap_or(&path);
        let mut encoded = String::with_capacity(path.len());
        for char in path.chars() {
            match char {
                ' ' => encoded.push_str("%20"),
                '#' => encoded.push_str("%23"),
                '%' => encoded.push_str("%25"),
                '?' => encoded.push_str("%3F"),
                _ => encoded.push(char),
            }
        }
        format!("{}://file/{encoded}:{line}", self.scheme())
    }
}

/// The editors installed here, in the order they are offered.
pub(crate) fn installed() -> Vec<Editor> {
    let places = Places {
        path: env::var_os("PATH"),
        programs: env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs")),
        applications: [
            Some(PathBuf::from("/Applications")),
            env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications")),
        ]
        .into_iter()
        .flatten()
        .collect(),
    };
    places.installed(|path| path.exists())
}

/// Where to look for editors.
struct Places {
    path: Option<OsString>,
    programs: Option<PathBuf>,
    applications: Vec<PathBuf>,
}

impl Places {
    fn installed(&self, exists: impl Fn(&Path) -> bool) -> Vec<Editor> {
        Editor::ALL
            .into_iter()
            .filter(|&editor| self.candidates(editor).iter().any(|path| exists(path)))
            .collect()
    }

    /// Every file whose presence means `editor` is installed.
    fn candidates(&self, editor: Editor) -> Vec<PathBuf> {
        let (windows_app, mac_app) = editor.app();
        let commands = [
            editor.command().to_owned(),
            format!("{}.exe", editor.command()),
            format!("{}.cmd", editor.command()),
        ];
        let on_path = self
            .path
            .iter()
            .flat_map(env::split_paths)
            .flat_map(|dir| commands.iter().map(move |command| dir.join(command)));
        let apps = self
            .programs
            .iter()
            .map(|programs| programs.join(windows_app))
            .chain(self.applications.iter().map(|dir| dir.join(mac_app)));
        on_path.chain(apps).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_opens_at_its_line_through_the_editors_link() {
        let path = Path::new(r"C:\Users\me\My Code\src\main.rs");
        assert_eq!(
            Editor::Zed.link(path, 42),
            "zed://file/C:/Users/me/My%20Code/src/main.rs:42"
        );
        assert_eq!(
            Editor::VsCode.link(Path::new("/home/me/src/lib.rs"), 7),
            "vscode://file/home/me/src/lib.rs:7"
        );
    }

    #[test]
    fn only_the_editors_found_are_offered_in_order() {
        let places = Places {
            path: Some(env::join_paths([Path::new("/bin"), Path::new("/tools")]).unwrap()),
            programs: Some(PathBuf::from("/programs")),
            applications: vec![PathBuf::from("/Applications")],
        };
        let found = [
            PathBuf::from("/tools/code.cmd"),
            PathBuf::from("/Applications/Windsurf.app"),
            PathBuf::from("/programs/Zed/Zed.exe"),
        ];
        assert_eq!(
            places.installed(|path| found.iter().any(|each| each == path)),
            [Editor::Zed, Editor::VsCode, Editor::Windsurf]
        );
    }
}
