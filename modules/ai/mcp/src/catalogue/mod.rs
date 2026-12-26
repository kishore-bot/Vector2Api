//! The tools: the named routes, checked against the app's routes once, with the
//! JSON of each tool made once.

mod near;
mod row;

use serde_json::value::RawValue;

pub(crate) use row::{Row, rows};

use crate::protocol::Era;
use crate::settings::Config;

/// The most bytes of a docstring that go to an agent.
const MAX_ABOUT: usize = 4096;

/// One tool.
#[derive(Debug)]
pub(crate) struct Tool {
    pub number: i64,
    pub name: String,
    /// The permission of the route, if it needs one.
    pub allow: Option<String>,
    /// The tool's JSON without its `outputSchema` and without the last `}`.
    head: String,
    output: Option<String>,
    /// The answer is a JSON object, which 2025 revisions require for a schema.
    output_object: bool,
}

/// The tools, in the order of their names.
#[derive(Debug)]
pub(crate) struct Catalogue {
    tools: Vec<Tool>,
}

impl Catalogue {
    /// Makes the catalogue from what `engine.routes/1` answered.
    ///
    /// # Errors
    /// Every named route that cannot be a tool, each with what to change.
    pub(crate) fn new(config: &Config, routes: &[Row<'_>]) -> Result<Self, String> {
        let mut tools = Vec::with_capacity(config.tools.len() + config.writes.len());
        let mut refused = Vec::new();
        let named = config.tools.iter().map(|name| (name, false));
        for (name, writes) in named.chain(config.writes.iter().map(|name| (name, true))) {
            match tool(name, writes, routes) {
                Ok(tool) => tools.push(tool),
                Err(why) => refused.push(why),
            }
        }
        if !refused.is_empty() {
            return Err(refused.join(" "));
        }
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { tools })
    }

    pub(crate) fn find(&self, name: &str) -> Option<&Tool> {
        let at = self.tools.binary_search_by(|tool| tool.name.as_str().cmp(name)).ok()?;
        self.tools.get(at)
    }

    /// Writes the JSON array of the tools that a caller with these permissions may use.
    pub(crate) fn list(&self, permits: impl Fn(&str) -> bool, era: Era, out: &mut Vec<u8>) {
        out.push(b'[');
        let start = out.len();
        for tool in self.tools.iter().filter(|tool| tool.allow.as_deref().is_none_or(&permits)) {
            if out.len() > start {
                out.push(b',');
            }
            out.extend_from_slice(tool.head.as_bytes());
            if let Some(output) = &tool.output
                && (era == Era::Modern || tool.output_object)
            {
                out.extend_from_slice(b",\"outputSchema\":");
                out.extend_from_slice(output.as_bytes());
            }
            out.push(b'}');
        }
        out.push(b']');
    }
}

fn tool(name: &str, writes: bool, routes: &[Row<'_>]) -> Result<Tool, String> {
    let Some(route) = routes.iter().find(|route| route.name == name) else {
        let near = near::names(name, routes.iter().map(|route| route.name));
        let hint = match near.is_empty() {
            true => "Write Unit.method of a route.".to_owned(),
            false => format!("Did you mean {}?", near.join(" or ")),
        };
        return Err(format!("[mcp] names {name}, but the app has no route of that name. {hint}"));
    };
    if route.stream {
        return Err(format!("[mcp] {name} is a stream, which cannot be a tool. Remove it."));
    }
    if route.public {
        return Err(format!(
            "[mcp] {name} is public. A tool needs a known caller: set allow= on the route, or remove it."
        ));
    }
    if writes && route.read {
        return Err(format!("[mcp] {name} only reads. Move it from writes to tools."));
    }
    if !writes && !route.read {
        return Err(format!("[mcp] {name} changes data. Move it from tools to writes."));
    }
    let input = schema(name, route.input)?;
    let output = route.output.map(|output| schema(name, output)).transpose()?;
    let output_object = output.as_deref().is_some_and(is_object_schema);

    let about = &route.about[..route.about.floor_char_boundary(MAX_ABOUT)];
    let mut head = String::from("{\"name\":");
    head.push_str(&quoted(name));
    if !about.is_empty() {
        head.push_str(",\"description\":");
        head.push_str(&quoted(about));
    }
    head.push_str(",\"inputSchema\":");
    head.push_str(&input);
    head.push_str(",\"annotations\":{\"readOnlyHint\":");
    head.push_str(if writes { "false}" } else { "true}" });
    Ok(Tool {
        number: route.number,
        name: name.to_owned(),
        allow: route.allow.map(str::to_owned),
        head,
        output,
        output_object,
    })
}

/// A JSON Schema text of the engine, checked to be JSON before it is copied into answers.
fn schema(name: &str, text: &str) -> Result<String, String> {
    serde_json::from_str::<&RawValue>(text)
        .map(|_| text.to_owned())
        .map_err(|_| format!("the engine gave a schema of {name} that is not JSON. Update vector2api."))
}

fn quoted(value: &str) -> String {
    serde_json::Value::from(value).to_string()
}

fn is_object_schema(text: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Root<'a> {
        #[serde(borrow, rename = "type")]
        kind: Option<std::borrow::Cow<'a, str>>,
    }
    serde_json::from_str::<Root<'_>>(text).is_ok_and(|root| root.kind.as_deref() == Some("object"))
}
