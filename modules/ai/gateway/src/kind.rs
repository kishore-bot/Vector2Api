//! The three providers, and the names that the settings use for them.

/// A model provider. Only these three; a new one is a new file, not a setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    OpenAi,
    Anthropic,
    Gemini,
}

impl Kind {
    /// The name in the settings, such as `openai`.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "openai" => Some(Self::OpenAi),
            "anthropic" => Some(Self::Anthropic),
            "gemini" => Some(Self::Gemini),
            _ => None,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }

    /// The address of the hosted service. `base_url` replaces it for OpenAI only.
    pub(crate) const fn default_base(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
        }
    }

    /// Anthropic has no embedding API. The settings refuse it for embeddings.
    pub(crate) const fn embeds(self) -> bool {
        !matches!(self, Self::Anthropic)
    }

    /// Only an OpenAI-compatible server (such as vLLM) takes a `base_url`.
    pub(crate) const fn takes_base_url(self) -> bool {
        matches!(self, Self::OpenAi)
    }
}
