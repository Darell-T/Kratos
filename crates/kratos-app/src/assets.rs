//! The fonts and icons built into the app.

use std::borrow::Cow;

use gpui::{App, AssetSource, Result, Rgba, SharedString, Styled, Svg, px, svg};

use crate::file_icon::FileIcon;

const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Inter-Regular.otf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.otf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
];

/// Gives GPUI's text system the bundled fonts, so the window looks the same whether or not they are installed.
pub(crate) fn load_fonts(cx: &App) {
    let fonts = FONTS.map(Cow::Borrowed).to_vec();
    cx.text_system()
        .add_fonts(fonts)
        .expect("the bundled fonts are valid font files");
}

/// A line icon the window draws: the path GPUI asks for it by, and its SVG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Icon {
    path: &'static str,
    bytes: &'static [u8],
}

impl Icon {
    pub(crate) const ARROW_UP: Self = Self {
        path: "icons/arrow-up.svg",
        bytes: include_bytes!("../assets/icons/arrow-up.svg"),
    };
    pub(crate) const BRANCH: Self = Self {
        path: "icons/branch.svg",
        bytes: include_bytes!("../assets/icons/branch.svg"),
    };
    pub(crate) const CHEVRON_DOWN: Self = Self {
        path: "icons/chevron-down.svg",
        bytes: include_bytes!("../assets/icons/chevron-down.svg"),
    };
    pub(crate) const CHEVRON_LEFT: Self = Self {
        path: "icons/chevron-left.svg",
        bytes: include_bytes!("../assets/icons/chevron-left.svg"),
    };
    pub(crate) const CHEVRON_RIGHT: Self = Self {
        path: "icons/chevron-right.svg",
        bytes: include_bytes!("../assets/icons/chevron-right.svg"),
    };
    pub(crate) const FILE: Self = Self {
        path: "icons/file.svg",
        bytes: include_bytes!("../assets/icons/file.svg"),
    };
    pub(crate) const FOLDER: Self = Self {
        path: "icons/folder.svg",
        bytes: include_bytes!("../assets/icons/folder.svg"),
    };
    pub(crate) const UNLOCK: Self = Self {
        path: "icons/unlock.svg",
        bytes: include_bytes!("../assets/icons/unlock.svg"),
    };
    pub(crate) const THOUGHT: Self = Self {
        path: "icons/thought.svg",
        bytes: include_bytes!("../assets/icons/thought.svg"),
    };
    pub(crate) const MIC: Self = Self {
        path: "icons/mic.svg",
        bytes: include_bytes!("../assets/icons/mic.svg"),
    };
    pub(crate) const MONITOR: Self = Self {
        path: "icons/monitor.svg",
        bytes: include_bytes!("../assets/icons/monitor.svg"),
    };
    pub(crate) const PANEL_LEFT: Self = Self {
        path: "icons/panel-left.svg",
        bytes: include_bytes!("../assets/icons/panel-left.svg"),
    };
    pub(crate) const DETAILS: Self = Self {
        path: "icons/details.svg",
        bytes: include_bytes!("../assets/icons/details.svg"),
    };
    pub(crate) const PEN: Self = Self {
        path: "icons/pen.svg",
        bytes: include_bytes!("../assets/icons/pen.svg"),
    };
    pub(crate) const PULL_REQUEST: Self = Self {
        path: "icons/pull-request.svg",
        bytes: include_bytes!("../assets/icons/pull-request.svg"),
    };
    pub(crate) const SEARCH: Self = Self {
        path: "icons/search.svg",
        bytes: include_bytes!("../assets/icons/search.svg"),
    };
    pub(crate) const SETTINGS: Self = Self {
        path: "icons/settings.svg",
        bytes: include_bytes!("../assets/icons/settings.svg"),
    };
    pub(crate) const PLUS: Self = Self {
        path: "icons/plus.svg",
        bytes: include_bytes!("../assets/icons/plus.svg"),
    };
    pub(crate) const TERMINAL: Self = Self {
        path: "icons/terminal.svg",
        bytes: include_bytes!("../assets/icons/terminal.svg"),
    };
    pub(crate) const X: Self = Self {
        path: "icons/x.svg",
        bytes: include_bytes!("../assets/icons/x.svg"),
    };
    pub(crate) const USERS: Self = Self {
        path: "icons/users.svg",
        bytes: include_bytes!("../assets/icons/users.svg"),
    };

    pub(crate) const CHECK: Self = Self {
        path: "icons/check.svg",
        bytes: include_bytes!("../assets/icons/check.svg"),
    };
    pub(crate) const STOP: Self = Self {
        path: "icons/stop.svg",
        bytes: include_bytes!("../assets/icons/stop.svg"),
    };
    pub(crate) const COPY: Self = Self {
        path: "icons/copy.svg",
        bytes: include_bytes!("../assets/icons/copy.svg"),
    };
    pub(crate) const RETRY: Self = Self {
        path: "icons/retry.svg",
        bytes: include_bytes!("../assets/icons/retry.svg"),
    };
    pub(crate) const MORE: Self = Self {
        path: "icons/more.svg",
        bytes: include_bytes!("../assets/icons/more.svg"),
    };
    pub(crate) const PIN: Self = Self {
        path: "icons/pin.svg",
        bytes: include_bytes!("../assets/icons/pin.svg"),
    };
    pub(crate) const TRASH: Self = Self {
        path: "icons/trash.svg",
        bytes: include_bytes!("../assets/icons/trash.svg"),
    };
    pub(crate) const SHIELD: Self = Self {
        path: "icons/shield.svg",
        bytes: include_bytes!("../assets/icons/shield.svg"),
    };
    pub(crate) const SHIELD_CHECK: Self = Self {
        path: "icons/shield-check.svg",
        bytes: include_bytes!("../assets/icons/shield-check.svg"),
    };
    pub(crate) const HAND: Self = Self {
        path: "icons/hand.svg",
        bytes: include_bytes!("../assets/icons/hand.svg"),
    };
    pub(crate) const PAPERCLIP: Self = Self {
        path: "icons/paperclip.svg",
        bytes: include_bytes!("../assets/icons/paperclip.svg"),
    };
    pub(crate) const ARROW_DOWN: Self = Self {
        path: "icons/arrow-down.svg",
        bytes: include_bytes!("../assets/icons/arrow-down.svg"),
    };
    pub(crate) const CORNER: Self = Self {
        path: "icons/corner.svg",
        bytes: include_bytes!("../assets/icons/corner.svg"),
    };
    pub(crate) const KEYBOARD: Self = Self {
        path: "icons/keyboard.svg",
        bytes: include_bytes!("../assets/icons/keyboard.svg"),
    };
    pub(crate) const IMAGE: Self = Self {
        path: "icons/image.svg",
        bytes: include_bytes!("../assets/icons/image.svg"),
    };
    pub(crate) const MAXIMIZE: Self = Self {
        path: "icons/maximize.svg",
        bytes: include_bytes!("../assets/icons/maximize.svg"),
    };
    pub(crate) const MINIMIZE: Self = Self {
        path: "icons/minimize.svg",
        bytes: include_bytes!("../assets/icons/minimize.svg"),
    };
    pub(crate) const STAR: Self = Self {
        path: "icons/star.svg",
        bytes: include_bytes!("../assets/icons/star.svg"),
    };
    pub(crate) const STAR_FILLED: Self = Self {
        path: "icons/star-filled.svg",
        bytes: include_bytes!("../assets/icons/star-filled.svg"),
    };
    pub(crate) const PLAN: Self = Self {
        path: "icons/plan.svg",
        bytes: include_bytes!("../assets/icons/plan.svg"),
    };

    // GitHub's own pull request and check marks, from Primer Octicons (see assets/icons/octicons/LICENSE).
    pub(crate) const PR_OPEN: Self = Self {
        path: "icons/octicons/git-pull-request.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-pull-request.svg"),
    };
    pub(crate) const PR_MERGED: Self = Self {
        path: "icons/octicons/git-merge.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-merge.svg"),
    };
    pub(crate) const PR_CLOSED: Self = Self {
        path: "icons/octicons/git-pull-request-closed.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-pull-request-closed.svg"),
    };
    pub(crate) const PR_DRAFT: Self = Self {
        path: "icons/octicons/git-pull-request-draft.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-pull-request-draft.svg"),
    };
    pub(crate) const COMMIT: Self = Self {
        path: "icons/octicons/git-commit.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-commit.svg"),
    };
    pub(crate) const CHECK_PASSED: Self = Self {
        path: "icons/octicons/check-circle-fill.svg",
        bytes: include_bytes!("../assets/icons/octicons/check-circle-fill.svg"),
    };
    pub(crate) const CHECK_FAILED: Self = Self {
        path: "icons/octicons/x-circle-fill.svg",
        bytes: include_bytes!("../assets/icons/octicons/x-circle-fill.svg"),
    };
    pub(crate) const CHECK_RUNNING: Self = Self {
        path: "icons/octicons/dot-fill.svg",
        bytes: include_bytes!("../assets/icons/octicons/dot-fill.svg"),
    };

    // Provider marks, from Zeron (see assets/icons/providers/LICENSE). Codex uses OpenAI's.
    pub(crate) const CLAUDE: Self = Self {
        path: "icons/providers/claude.svg",
        bytes: include_bytes!("../assets/icons/providers/claude.svg"),
    };
    pub(crate) const CURSOR: Self = Self {
        path: "icons/providers/cursor.svg",
        bytes: include_bytes!("../assets/icons/providers/cursor.svg"),
    };
    pub(crate) const GROK: Self = Self {
        path: "icons/providers/grok.svg",
        bytes: include_bytes!("../assets/icons/providers/grok.svg"),
    };
    pub(crate) const VSCODE: Self = Self {
        path: "icons/editors/vscode.svg",
        bytes: include_bytes!("../assets/icons/editors/vscode.svg"),
    };
    pub(crate) const ZED: Self = Self {
        path: "icons/editors/zed.svg",
        bytes: include_bytes!("../assets/icons/editors/zed.svg"),
    };
    pub(crate) const WINDSURF: Self = Self {
        path: "icons/editors/windsurf.svg",
        bytes: include_bytes!("../assets/icons/editors/windsurf.svg"),
    };
    pub(crate) const OPENAI: Self = Self {
        path: "icons/providers/openai.svg",
        bytes: include_bytes!("../assets/icons/providers/openai.svg"),
    };

    const ALL: [Self; 56] = [
        Self::ARROW_UP,
        Self::BRANCH,
        Self::CHEVRON_DOWN,
        Self::CHEVRON_LEFT,
        Self::CHEVRON_RIGHT,
        Self::FILE,
        Self::FOLDER,
        Self::UNLOCK,
        Self::MIC,
        Self::THOUGHT,
        Self::MONITOR,
        Self::PANEL_LEFT,
        Self::DETAILS,
        Self::PEN,
        Self::PULL_REQUEST,
        Self::SEARCH,
        Self::SETTINGS,
        Self::PLUS,
        Self::TERMINAL,
        Self::USERS,
        Self::X,
        Self::CHECK,
        Self::STOP,
        Self::COPY,
        Self::RETRY,
        Self::MORE,
        Self::PIN,
        Self::TRASH,
        Self::SHIELD,
        Self::SHIELD_CHECK,
        Self::HAND,
        Self::PAPERCLIP,
        Self::ARROW_DOWN,
        Self::CORNER,
        Self::KEYBOARD,
        Self::IMAGE,
        Self::MAXIMIZE,
        Self::MINIMIZE,
        Self::STAR,
        Self::STAR_FILLED,
        Self::PLAN,
        Self::CLAUDE,
        Self::CURSOR,
        Self::GROK,
        Self::OPENAI,
        Self::VSCODE,
        Self::ZED,
        Self::WINDSURF,
        Self::PR_OPEN,
        Self::PR_MERGED,
        Self::PR_CLOSED,
        Self::PR_DRAFT,
        Self::COMMIT,
        Self::CHECK_PASSED,
        Self::CHECK_FAILED,
        Self::CHECK_RUNNING,
    ];

    /// The icon as an element `size` pixels square. GPUI paints an SVG in the SVG element's own text color, which it
    /// does not take from its parent, so the color is set here.
    pub(crate) fn render(self, size: f32, color: Rgba) -> Svg {
        svg()
            .path(self.path)
            .size(px(size))
            .flex_none()
            .text_color(color)
    }
}

/// Serves the icons to GPUI's `svg()` element by path.
pub(crate) struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let icons = Icon::ALL.into_iter().map(|icon| (icon.path, icon.bytes));
        let files = FileIcon::ALL
            .into_iter()
            .map(|icon| (icon.path, icon.bytes));
        Ok(icons
            .chain(files)
            .find(|&(each, _)| each == path)
            .map(|(_, bytes)| Cow::Borrowed(bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .into_iter()
            .map(|icon| icon.path)
            .chain(FileIcon::ALL.into_iter().map(|icon| icon.path))
            .filter(|icon| icon.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads_by_its_own_path() {
        for icon in Icon::ALL {
            let bytes = Assets.load(icon.path).unwrap().expect("icon is served");
            assert!(bytes.starts_with(b"<svg"), "{icon:?} is not an SVG");
        }
        for icon in FileIcon::ALL {
            let bytes = Assets
                .load(icon.path)
                .unwrap()
                .expect("file icon is served");
            assert!(bytes.starts_with(b"<svg"), "{icon:?} is not an SVG");
        }
        assert!(Assets.load("icons/missing.svg").unwrap().is_none());
    }
}
