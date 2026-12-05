//! The model providers a thread can run on, and the mark that shows which one a thread uses.

use gpui::Rgba;

use crate::{assets::Icon, theme};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Provider {
    #[default]
    Claude,
    OpenAi,
    Grok,
    Cursor,
}

impl Provider {
    pub(crate) const ALL: [Self; 4] = [Self::Claude, Self::OpenAi, Self::Grok, Self::Cursor];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::OpenAi => "ChatGPT",
            Self::Grok => "Grok",
            Self::Cursor => "Cursor",
        }
    }

    /// The model a thread on this provider uses, until the engine reports the real ones.
    pub(crate) fn model(self) -> &'static str {
        match self {
            Self::Claude => "Opus 5.5",
            Self::OpenAi => "GPT-5.5",
            Self::Grok => "Grok 5",
            Self::Cursor => "Composer 2",
        }
    }

    pub(crate) fn mark(self) -> Icon {
        match self {
            Self::Claude => Icon::CLAUDE,
            Self::OpenAi => Icon::OPENAI,
            Self::Grok => Icon::GROK,
            Self::Cursor => Icon::CURSOR,
        }
    }

    /// The mark's color: Claude keeps its brand orange, the others take the text color.
    pub(crate) fn tint(self) -> Rgba {
        match self {
            Self::Claude => theme::claude_brand(),
            Self::OpenAi | Self::Grok | Self::Cursor => theme::text(),
        }
    }
}
