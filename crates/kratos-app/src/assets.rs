//! The fonts and icons built into the app.

use std::borrow::Cow;

use gpui::{App, AssetSource, Result, Rgba, SharedString, Styled, Svg, px, svg};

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
    pub(crate) const CHEVRON_LEFT: Self = Self {
        path: "icons/chevron-left.svg",
        bytes: include_bytes!("../assets/icons/chevron-left.svg"),
    };
    pub(crate) const CHEVRON_RIGHT: Self = Self {
        path: "icons/chevron-right.svg",
        bytes: include_bytes!("../assets/icons/chevron-right.svg"),
    };
    pub(crate) const FOLDER: Self = Self {
        path: "icons/folder.svg",
        bytes: include_bytes!("../assets/icons/folder.svg"),
    };
    pub(crate) const LOCK: Self = Self {
        path: "icons/lock.svg",
        bytes: include_bytes!("../assets/icons/lock.svg"),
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
    pub(crate) const USERS: Self = Self {
        path: "icons/users.svg",
        bytes: include_bytes!("../assets/icons/users.svg"),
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
    pub(crate) const OPENAI: Self = Self {
        path: "icons/providers/openai.svg",
        bytes: include_bytes!("../assets/icons/providers/openai.svg"),
    };

    const ALL: [Self; 19] = [
        Self::ARROW_UP,
        Self::BRANCH,
        Self::CHEVRON_LEFT,
        Self::CHEVRON_RIGHT,
        Self::FOLDER,
        Self::LOCK,
        Self::MIC,
        Self::MONITOR,
        Self::PANEL_LEFT,
        Self::PEN,
        Self::PULL_REQUEST,
        Self::SEARCH,
        Self::SETTINGS,
        Self::PLUS,
        Self::USERS,
        Self::CLAUDE,
        Self::CURSOR,
        Self::GROK,
        Self::OPENAI,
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
        Ok(Icon::ALL
            .into_iter()
            .find(|icon| icon.path == path)
            .map(|icon| Cow::Borrowed(icon.bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .into_iter()
            .map(|icon| icon.path)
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
        assert!(Assets.load("icons/missing.svg").unwrap().is_none());
    }
}
