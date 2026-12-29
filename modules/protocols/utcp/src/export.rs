//! Export only the declared HTTP tools that the current caller may use.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use v2_sdk::{Args, Error, Reply, Val};

use crate::State;
use crate::config::{MAX_TOOLS, origin, path};

pub(crate) fn name(text: &str) -> bool {
    !text.is_empty() && text.len() <= 64 && text.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn invalid(message: &str) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn schema(fields: Args<'_>) -> Result<Value, Error> {
    if fields.len() > 64 {
        return Err(invalid("Use at most 64 fields for a tool."));
    }
    let mut properties = Map::new();
    let mut required = Vec::new();
    for at in 0..fields.len() {
        let field = fields.list(at)?;
        let key = field.text(0)?;
        let kind = field.text(1)?;
        if !name(key) || !matches!(kind, "string" | "integer" | "number" | "boolean") {
            return Err(invalid("Use named scalar fields in a tool schema."));
        }
        if properties.insert(key.to_owned(), json!({"type":kind})).is_some() {
            return Err(invalid("Use distinct names for the tool fields."));
        }
        if field.bool(2)? {
            required.push(key);
        }
    }
    Ok(json!({"type":"object", "properties":properties, "required":required, "additionalProperties":false}))
}

pub(crate) fn manual(_: &State, args: Args<'_>) -> Result<Reply, Error> {
    let identity = args.list(0).map_err(|_| Error::refused("E_FORBIDDEN", "Sign in to export a UTCP manual."))?;
    if identity.text(1)?.is_empty() || identity.text(2)?.is_empty() {
        return Err(Error::refused("E_FORBIDDEN", "Sign in to export a UTCP manual."));
    }
    let permissions = identity.list(3)?;
    let base = args.text(1)?;
    let tools = args.list(2)?;
    if !origin(base) || tools.len() > MAX_TOOLS {
        return Err(invalid("Use a fixed HTTPS origin and at most 32 tools."));
    }
    let mut names = BTreeSet::new();
    let mut visible = Vec::new();
    for at in 0..tools.len() {
        let tool = tools.list(at)?;
        let tool_name = tool.text(0)?;
        let description = tool.text(1)?;
        let permission = tool.text(2)?;
        let target = tool.text(3)?;
        if !name(tool_name) || !names.insert(tool_name) || description.len() > 500 || permission.is_empty() || !path(target) {
            return Err(invalid("Use distinct named tools with a permission and a literal path."));
        }
        if !(0..permissions.len()).any(|at| permissions.text(at) == Ok(permission)) {
            continue;
        }
        let body = schema(tool.list(4)?)?;
        visible.push(json!({
            "name":tool_name, "description":description,
            "inputs":{"type":"object","properties":{"body":body},"required":["body"]},
            "outputs":{"type":"object"},
            "tool_call_template":{
                "call_template_type":"http", "http_method":"POST", "url":format!("{base}{target}"), "body_field":"body",
                "auth":{"auth_type":"api_key","var_name":"Authorization","location":"header","api_key":"Bearer \u{24}{VECTOR2_TOKEN}"},
            },
        }));
    }
    let wire = json!({"manual_version":"1.0.0","utcp_version":"1.1.0","tools":visible}).to_string();
    if wire.len() > super::MAX_RESPONSE {
        return Err(invalid("Keep the manual within 64 KiB."));
    }
    Ok(Val::from(wire).into())
}
