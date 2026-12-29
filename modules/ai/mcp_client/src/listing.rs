//! The tools that a server lists: their digest and the headers that they ask for.

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::settings::tool_name;

/// The limits of the gateway for one tool.
const MOST_ABOUT: usize = 1024;
const MOST_SCHEMA: usize = 16_384;

/// A tool as its server describes it.
#[derive(Debug)]
pub(crate) struct Listed {
    pub(crate) name: String,
    pub(crate) about: String,
    /// The JSON Schema of the arguments, as text.
    pub(crate) schema: String,
    pub(crate) digest: String,
    /// The server says that it changes something. Only ever makes it stricter.
    pub(crate) says_writes: bool,
    /// The path of an argument and the header `Mcp-Param-NAME` that mirrors it.
    pub(crate) headers: Vec<(Vec<String>, String)>,
}

/// JSON with the members in the order of their names, so that a digest does not
/// depend on the order in which a server writes them.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(members) => {
            let mut names: Vec<&String> = members.keys().collect();
            names.sort();
            out.push('{');
            for name in names {
                out.push_str(&Value::from(name.as_str()).to_string());
                out.push(':');
                canonical(&members[name], out);
                out.push(',');
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for item in items {
                canonical(item, out);
                out.push(',');
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// Everything that a server says about a tool and that changes what it means.
pub(crate) fn digest(tool: &Value) -> String {
    let mut told = Map::new();
    for key in ["name", "title", "description", "inputSchema", "outputSchema", "annotations"] {
        told.insert(key.to_owned(), tool.get(key).cloned().unwrap_or(Value::Null));
    }
    let mut text = String::new();
    canonical(&Value::Object(told), &mut text);
    Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn token(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Finds `x-mcp-header`. It may stand only where `properties` alone lead to it,
/// on a text, a whole number or a bool.
fn marked(
    value: &Value,
    path: Option<&[String]>,
    found: &mut Vec<(Vec<String>, String)>,
) -> Result<(), &'static str> {
    match value {
        Value::Object(members) => {
            if let Some(header) = members.get("x-mcp-header") {
                let header = header.as_str().filter(|name| token(name)).ok_or("x-mcp-header is no header name")?;
                let path = path.filter(|path| !path.is_empty()).ok_or("x-mcp-header stands where it may not")?;
                if !matches!(value["type"].as_str(), Some("string" | "integer" | "boolean")) {
                    return Err("x-mcp-header needs a string, integer or boolean");
                }
                if found.iter().any(|(_, other)| other.eq_ignore_ascii_case(header)) {
                    return Err("x-mcp-header names one header twice");
                }
                found.push((path.to_vec(), header.to_owned()));
            }
            for (key, inner) in members {
                match (key.as_str(), inner, path) {
                    ("properties", Value::Object(properties), Some(path)) => {
                        for (name, property) in properties {
                            let mut deeper = path.to_vec();
                            deeper.push(name.clone());
                            marked(property, Some(&deeper), found)?;
                        }
                    }
                    _ => marked(inner, None, found)?,
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                marked(item, None, found)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// One tool of `tools/list`. `Err`: it cannot be used, and why.
pub(crate) fn tool(value: &Value) -> Result<Listed, &'static str> {
    let name = value["name"].as_str().filter(|name| tool_name(name)).ok_or("it has no usable name")?;
    let input = value.get("inputSchema").filter(|input| input["type"] == "object").ok_or("it has no inputSchema")?;
    let schema = input.to_string();
    if schema.len() > MOST_SCHEMA {
        return Err("its inputSchema is over 16 KiB");
    }
    let mut headers = Vec::new();
    marked(input, Some(&[]), &mut headers)?;
    let about = value["description"].as_str().unwrap_or_default();
    // Cut text would not be the text that a person agreed to.
    if about.len() > MOST_ABOUT {
        return Err("its description is over 1024 bytes");
    }
    let hints = value.get("annotations").cloned().unwrap_or_else(|| json!({}));
    Ok(Listed {
        name: name.to_owned(),
        about: about.to_owned(),
        schema,
        digest: digest(value),
        says_writes: hints["destructiveHint"] == true || hints["readOnlyHint"] == false,
        headers,
    })
}
