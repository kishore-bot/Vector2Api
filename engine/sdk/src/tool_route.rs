//! Whether a route that `[mcp]` names can be a tool. One set of words for the
//! engine, which says them at the start and in `vector2 check`, and for the
//! module `mcp`.

use crate::near_names::names;

/// What the rule needs to know of a route.
#[derive(Debug, Clone, Copy)]
pub struct ToolRoute {
    /// The route only reads.
    pub read: bool,
    pub stream: bool,
    pub public: bool,
}

/// Why `name` cannot be in `[mcp] tools` (or in `writes`, with `writes`). `route`
/// is the route of that name, `known` every name of a route. None: it can.
#[must_use]
pub fn refusal<'a>(
    name: &str,
    writes: bool,
    route: Option<ToolRoute>,
    known: impl Iterator<Item = &'a str>,
) -> Option<String> {
    let Some(route) = route else {
        let near = names(name, known);
        let hint = match near.is_empty() {
            true => "Write Unit.method of a route.".to_owned(),
            false => format!("Did you mean {}?", near.join(" or ")),
        };
        return Some(format!("[mcp] names {name}, but the app has no route of that name. {hint}"));
    };
    if route.stream {
        return Some(format!("[mcp] {name} is a stream, which cannot be a tool. Remove it."));
    }
    if route.public {
        return Some(format!(
            "[mcp] {name} is public. A tool needs a known caller: set allow= on the route, or remove it."
        ));
    }
    if writes && route.read {
        return Some(format!("[mcp] {name} only reads. Move it from writes to tools."));
    }
    (!writes && !route.read).then(|| format!("[mcp] {name} changes data. Move it from tools to writes."))
}
