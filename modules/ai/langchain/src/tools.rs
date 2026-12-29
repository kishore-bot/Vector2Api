//! The routes that the app names, checked against the routes it has.

use v2_sdk::{Error, Val};

/// The limits of the gateway (`modules/ai/gateway/src/plan.rs`). Past one of
/// them it refuses the whole model call.
const MOST_TOOLS: usize = 32;
const MOST_NAME: usize = 64;
const MOST_ABOUT: usize = 1024;
const MOST_SCHEMA: usize = 16_384;

#[derive(Debug)]
pub(crate) struct Tool {
    /// The name as the model sees it: `Orders.get` is `Orders__get`.
    pub(crate) name: String,
    pub(crate) number: i64,
    pub(crate) about: String,
    pub(crate) schema: String,
    pub(crate) allow: Option<String>,
}

pub(crate) fn model_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for one in name.chars() {
        match one {
            '.' => out.push_str("__"),
            one if one.is_ascii_alphanumeric() || one == '-' || one == '_' => out.push(one),
            _ => out.push('-'),
        }
    }
    out
}

pub(crate) fn refuse(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn odd() -> Error {
    Error::failed("bad_answer", "engine.routes/1 answered in an unknown form. Update vector2api.")
}

/// `[number, name, method, path, read, stream, public, allow, about, input, output]`.
fn route(rows: &[Val], wanted: &str, writes: bool) -> Result<Tool, Error> {
    let mut found = None;
    for row in rows {
        let Val::List(fields) = row else { return Err(odd()) };
        let [Val::Int(number), Val::Text(name), _, _, Val::Bool(read), Val::Bool(stream), _, allow, Val::Text(about), Val::Text(schema), _] =
            fields.as_slice()
        else {
            return Err(odd());
        };
        if name != wanted {
            continue;
        }
        if found.is_some() {
            return Err(refuse(format!("the app has two routes {wanted}. Rename one class.")));
        }
        if *stream {
            return Err(refuse(format!("{wanted} is a stream, which cannot be a tool.")));
        }
        if !read && !writes {
            return Err(refuse(format!("{wanted} changes something. Name it in writes=, not with the tools that read.")));
        }
        let allow = match allow {
            Val::Text(permission) => Some(permission.clone()),
            _ => None,
        };
        let model = model_name(wanted);
        if model.len() > MOST_NAME {
            return Err(refuse(format!("the name of the tool {wanted} is longer than {MOST_NAME} characters.")));
        }
        if schema.len() > MOST_SCHEMA {
            return Err(refuse(format!("the parameters of {wanted} are too large for a tool (16 KiB).")));
        }
        let about = about[..about.floor_char_boundary(MOST_ABOUT)].to_owned();
        found = Some(Tool { name: model, number: *number, about, schema: schema.clone(), allow });
    }
    found.ok_or_else(|| refuse(format!("the app has no route {wanted}. Write Class.method of a route.")))
}

/// The named tools. Every name is checked, also for a caller who may not use it.
pub(crate) fn named(routes: &Val, reads: &[String], writes: &[String]) -> Result<Vec<Tool>, Error> {
    let Val::List(rows) = routes else { return Err(odd()) };
    if reads.len() + writes.len() > MOST_TOOLS {
        return Err(refuse(format!("a model takes at most {MOST_TOOLS} tools.")));
    }
    let reads = reads.iter().map(|name| (name, false));
    let writes = writes.iter().map(|name| (name, true));
    let mut tools: Vec<Tool> = Vec::new();
    for (name, writes) in reads.chain(writes) {
        let tool = route(rows, name, writes)?;
        if tools.iter().any(|other| other.name == tool.name) {
            return Err(refuse(format!("{name} is named twice, or reads like another tool.")));
        }
        tools.push(tool);
    }
    Ok(tools)
}
