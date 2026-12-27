//! One tool of one agent: a named route of the app, or a source of `rag`.

/// The most bytes of the arguments of one tool call.
pub(crate) const MAX_ARGUMENTS: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// The number that `engine.call/1` takes.
    Route(i64),
    Source(String),
    /// `memory:remember`: a note of the user (`crate::memory`).
    Remember,
    /// `sandbox:python`: code of the model, run by the module `sandbox`.
    Python,
    /// A tool of another MCP server, through the module `mcp_client`.
    Remote { server: String, tool: String },
}

#[derive(Clone, Debug)]
pub(crate) struct Tool {
    /// The name as the declaration writes it.
    pub(crate) name: String,
    /// The name as the model sees it: letters, digits, `_` and `-`.
    pub(crate) model_name: String,
    pub(crate) target: Target,
    /// It changes something.
    pub(crate) writes: bool,
    /// It waits for a yes.
    pub(crate) ask: bool,
    /// The permission of the route.
    pub(crate) allow: Option<String>,
    pub(crate) about: String,
    pub(crate) schema: String,
}

/// `Orders.get` is `Orders__get`, `rag:manuals` is `rag__manuals`,
/// `mcp:tracker.search` is `mcp__tracker__search`.
pub(crate) fn model_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for one in name.chars() {
        match one {
            '.' | ':' => out.push_str("__"),
            one if one.is_ascii_alphanumeric() || one == '-' || one == '_' => out.push(one),
            _ => out.push('-'),
        }
    }
    out
}

/// The arguments of a model are one JSON object, not too large.
pub(crate) fn is_object(arguments: &str) -> bool {
    arguments.len() <= MAX_ARGUMENTS
        && serde_json::from_str::<serde_json::Value>(arguments).is_ok_and(|value| value.is_object())
}
