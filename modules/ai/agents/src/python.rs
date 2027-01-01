//! The tool `sandbox:python`: code that the model wrote, run by the module
//! `sandbox`. It needs a declared permission and, unless the agent says `auto`,
//! a yes to exactly this code.

use v2_sdk::{Ask, Error, Reply, Val};

use crate::tool::{Target, Tool};

pub(crate) const TOOL: &str = "sandbox:python";

const ABOUT: &str = "Runs Python 3 code and returns what it printed. It has the standard library only, no \
                     network, no files of the app, and can start no process or thread. Print the result.";
const SCHEMA: &str = r#"{"type":"object","properties":{"code":{"type":"string"}},"required":["code"]}"#;

/// What the app has of the module `sandbox`.
#[derive(Debug)]
pub(crate) enum Sandbox {
    Missing,
    NoPermission,
    Permission(String),
}

pub(crate) fn tool(has: &Sandbox, auto: bool) -> Result<Tool, String> {
    let permission = match has {
        Sandbox::Permission(permission) => permission.clone(),
        Sandbox::Missing => {
            return Err(format!("{TOOL} needs the module sandbox. Add it to [modules] use."));
        }
        Sandbox::NoPermission => {
            return Err(format!(
                "{TOOL} needs a permission that says whose agent may run code: set [sandbox] permission."
            ));
        }
    };
    Ok(Tool {
        name: TOOL.to_owned(),
        model_name: crate::tool::model_name(TOOL),
        target: Target::Python,
        // Nothing outside changes, so a run that broke may simply be run again.
        writes: false,
        ask: !auto,
        allow: Some(permission),
        about: ABOUT.to_owned(),
        schema: SCHEMA.to_owned(),
    })
}

/// What the model reads of one run: the status, and a text of it.
fn told(cell: &Val) -> Option<(i64, String)> {
    let Val::List(items) = cell else { return None };
    let [Val::Int(code), Val::Bytes(out), Val::Bytes(err), Val::Bool(timed_out), Val::Bool(truncated)] =
        items.as_slice()
    else {
        return None;
    };
    let text = serde_json::json!({
        "stdout": String::from_utf8_lossy(out),
        "stderr": String::from_utf8_lossy(err),
        "exit_code": code,
        "timed_out": timed_out,
        "output_cut": truncated,
    });
    let status = if *code == 0 && !timed_out && !truncated { 200 } else { 400 };
    Some((status, text.to_string()))
}

pub(crate) async fn run(ask: Ask, caller: Val, arguments: &str, log: impl FnOnce(&Error)) -> (i64, String) {
    let given: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    let Some(code) = given.get("code").and_then(serde_json::Value::as_str) else {
        return (422, "Give a text `code`.".to_owned());
    };
    match ask.ask(Val::list([Val::from(code), Val::Null, caller])).await {
        Ok(Reply::Value(cell)) => told(&cell).unwrap_or_else(|| (500, "The sandbox gave no result.".to_owned())),
        Ok(_) => (500, "The sandbox gave no result.".to_owned()),
        Err(error) => {
            log(&error);
            (503, "The code was not run: the sandbox is not available here.".to_owned())
        }
    }
}
