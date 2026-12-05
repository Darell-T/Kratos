//! The subscriptions a thread can run on, the models each one pays for, and the mark that shows which one a thread
//! uses.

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

    /// The models this subscription pays for, the one new threads use first.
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

    /// The mark's color: Claude keeps its brand orange, the others take the text color.
    pub(crate) fn tint(self) -> Rgba {
        match self {
            Self::Claude => theme::claude_brand(),
            Self::OpenAi | Self::Grok | Self::Cursor => theme::text(),
        }
    }
}

/// A model, as the subscription that pays for it offers it. Cursor also offers other companies' models, so who made
/// a model and who pays for it can differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Model {
    pub(crate) subscription: Provider,
    pub(crate) maker: Provider,
    pub(crate) name: &'static str,
    /// How much it reads at once, as people write it.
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

// Sample catalogs until the engine reports what each account offers.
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
