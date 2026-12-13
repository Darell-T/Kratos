use gpui::{Rgba, rgb};

use crate::{
    assets::Icon,
    effort::{CLAUDE_ULTRA, Effort, OPENAI_ULTRA, UP_TO_MAX, UP_TO_XHIGH},
    theme,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Provider {
    #[default]
    Claude,
    OpenAi,
    GrokBuild,
}

impl Provider {
    pub(crate) const ALL: [Self; 3] = [Self::Claude, Self::OpenAi, Self::GrokBuild];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::OpenAi => "ChatGPT",
            Self::GrokBuild => "Grok Build",
        }
    }

    pub(crate) fn models(self) -> &'static [Model] {
        match self {
            Self::Claude => CLAUDE_MODELS,
            Self::OpenAi => OPENAI_MODELS,
            Self::GrokBuild => GROK_BUILD_MODELS,
        }
    }

    pub(crate) fn default_model(self) -> Model {
        self.models()[0]
    }

    pub(crate) fn mark(self) -> Icon {
        match self {
            Self::Claude => Icon::CLAUDE,
            Self::OpenAi => Icon::OPENAI,
            Self::GrokBuild => Icon::GROK,
        }
    }

    pub(crate) fn color(self) -> u32 {
        match self {
            Self::Claude => 0xD97757,
            Self::OpenAi => 0x19C37D,
            Self::GrokBuild => 0xA99CF2,
        }
    }

    pub(crate) fn tint(self) -> Rgba {
        match self {
            Self::Claude => theme::claude_brand(),
            Self::OpenAi | Self::GrokBuild => theme::text(),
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
    pub(crate) efforts: &'static [Effort],
}

impl Default for Model {
    fn default() -> Self {
        Provider::default().default_model()
    }
}

const fn own(
    subscription: Provider,
    name: &'static str,
    context: &'static str,
    efforts: &'static [Effort],
) -> Model {
    Model {
        subscription,
        maker: subscription,
        name,
        context,
        efforts,
    }
}

const CLAUDE_MODELS: &[Model] = &[
    own(Provider::Claude, "Opus 5.5", "1M", CLAUDE_ULTRA),
    own(Provider::Claude, "Fable 5.2", "1M", CLAUDE_ULTRA),
    own(Provider::Claude, "Sonnet 5.5", "1M", CLAUDE_ULTRA),
    own(Provider::Claude, "Haiku 5.5", "200K", UP_TO_MAX),
];
const OPENAI_MODELS: &[Model] = &[
    own(Provider::OpenAi, "GPT-6-Luna", "272K", UP_TO_MAX),
    own(Provider::OpenAi, "GPT-5.6-Luna", "272K", UP_TO_MAX),
    own(Provider::OpenAi, "GPT-5.6-Terra", "272K", OPENAI_ULTRA),
];
const GROK_BUILD_MODELS: &[Model] = &[
    own(Provider::GrokBuild, "Grok 4.7", "256K", UP_TO_XHIGH),
    own(
        Provider::GrokBuild,
        "Grok 4.7 Build Fast",
        "256K",
        UP_TO_XHIGH,
    ),
    own(Provider::GrokBuild, "Grok 4.6", "256K", UP_TO_XHIGH),
    own(Provider::GrokBuild, "Grok 4.5", "256K", UP_TO_XHIGH),
    own(Provider::GrokBuild, "DeepSeek V4 Flash", "1M", UP_TO_XHIGH),
];
