use gpui::{Rgba, rgb};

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

    pub(crate) fn models(self) -> &'static [Model] {
        match self {
            Self::Claude => CLAUDE_MODELS,
            Self::OpenAi => OPENAI_MODELS,
            Self::Grok => GROK_MODELS,
            Self::Cursor => CURSOR_MODELS,
        }
    }

    pub(crate) fn default_model(self) -> Model {
        self.models()[0]
    }

    pub(crate) fn mark(self) -> Icon {
        match self {
            Self::Claude => Icon::CLAUDE,
            Self::OpenAi => Icon::OPENAI,
            Self::Grok => Icon::GROK,
            Self::Cursor => Icon::CURSOR,
        }
    }

    pub(crate) fn color(self) -> u32 {
        match self {
            Self::Claude => 0xD97757,
            Self::OpenAi => 0x19C37D,
            Self::Grok => 0xA99CF2,
            Self::Cursor => 0x5FC4D9,
        }
    }

    pub(crate) fn tint(self) -> Rgba {
        match self {
            Self::Claude => theme::claude_brand(),
            Self::OpenAi | Self::Grok | Self::Cursor => theme::text(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AgentColors([u32; Provider::ALL.len()]);

impl Default for AgentColors {
    fn default() -> Self {
        Self(Provider::ALL.map(Provider::color))
    }
}

impl AgentColors {
    pub(crate) fn get(self, provider: Provider) -> u32 {
        self.0[provider as usize]
    }

    pub(crate) fn rgb(self, provider: Provider) -> Rgba {
        rgb(self.get(provider))
    }

    pub(crate) fn set(&mut self, provider: Provider, color: u32) {
        self.0[provider as usize] = color;
    }
}

pub(crate) const SWATCHES: [u32; 8] = [
    0xD97757, 0x19C37D, 0xA99CF2, 0x5FC4D9, 0xE07A9A, 0x6C9BF2, 0xA6D26A, 0xE8E4DC,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Model {
    pub(crate) subscription: Provider,
    pub(crate) maker: Provider,
    pub(crate) name: &'static str,
    pub(crate) context: &'static str,
}

impl Default for Model {
    fn default() -> Self {
        Provider::default().default_model()
    }
}

const fn own(subscription: Provider, name: &'static str, context: &'static str) -> Model {
    Model {
        subscription,
        maker: subscription,
        name,
        context,
    }
}

const fn via_cursor(maker: Provider, name: &'static str, context: &'static str) -> Model {
    Model {
        subscription: Provider::Cursor,
        maker,
        name,
        context,
    }
}

const CLAUDE_MODELS: &[Model] = &[
    own(Provider::Claude, "Opus 5.5", "1M"),
    own(Provider::Claude, "Fable 5.2", "1M"),
    own(Provider::Claude, "Sonnet 5.5", "1M"),
    own(Provider::Claude, "Haiku 5.5", "200K"),
];
const OPENAI_MODELS: &[Model] = &[
    own(Provider::OpenAi, "GPT-5.5", "400K"),
    own(Provider::OpenAi, "GPT-5.5 Codex", "400K"),
    own(Provider::OpenAi, "GPT-5.5 mini", "400K"),
];
const GROK_MODELS: &[Model] = &[
    own(Provider::Grok, "Grok 5", "2M"),
    own(Provider::Grok, "Grok Code", "256K"),
];
const CURSOR_MODELS: &[Model] = &[
    own(Provider::Cursor, "Composer 2", "200K"),
    via_cursor(Provider::Claude, "Opus 5.5", "1M"),
    via_cursor(Provider::Claude, "Sonnet 5.5", "1M"),
    via_cursor(Provider::OpenAi, "GPT-5.5", "400K"),
];
