//! The methods marked `@on_message`, as `engine.works/1` gives them, with every
//! option checked. A wrong one stops the start with a text that says what to
//! change.

use std::collections::HashMap;

use serde_json::Value;
use v2_sdk::Val;

use crate::{shape, topics};

/// The keys of `[mqtt]`: a sender with such a name would be read as one.
const SETTINGS: [&str; 23] = [
    "database", "servers", "user", "password", "tls", "ca_file", "send", "receive", "accept", "tenants", "secret",
    "max_open", "send_timeout", "keep_days", "client_id", "group", "session_expiry", "workers", "retries", "folder",
    "flavor", "service", "entries",
];

/// One marked method.
pub(crate) struct Declared {
    /// The number that `engine.work/1` takes.
    pub(crate) number: i64,
    /// `Class.method`
    pub(crate) name: String,
    pub(crate) filter: String,
    /// The entry `[mqtt.NAME]`; "" for `public=True`.
    pub(crate) sender: String,
    /// The parameter that gets the message, and its JSON Schema.
    pub(crate) message: String,
    pub(crate) schema: Value,
    /// The parameter of the type `Delivery`.
    pub(crate) delivery: Option<String>,
    /// A value that is injected needs a caller, so a message needs a tenant.
    pub(crate) needs_caller: bool,
}

fn odd() -> String {
    "engine.works/1 gave an answer of another form. Update vector2api".into()
}

pub(crate) fn read(works: Val) -> Result<Vec<Declared>, String> {
    let Val::List(items) = works else { return Err(odd()) };
    let mut found = Vec::with_capacity(items.len());
    for item in items {
        let Val::List(parts) = item else { return Err(odd()) };
        let Ok([Val::Int(number), Val::Text(name), Val::List(options), Val::Text(schema), _, Val::Bool(needs_caller)]) =
            <[Val; 6]>::try_from(parts)
        else {
            return Err(odd());
        };
        // Below 0: a marked route, which is no work.
        if number >= 0 {
            found.push(one(number, name, options, &schema, needs_caller)?);
        }
    }
    Ok(found)
}

fn one(number: i64, name: String, options: Vec<Val>, schema: &str, needs_caller: bool) -> Result<Declared, String> {
    let mut given = HashMap::with_capacity(options.len());
    for option in options {
        let Val::List(pair) = option else { return Err(odd()) };
        let Ok([Val::Text(key), value]) = <[Val; 2]>::try_from(pair) else { return Err(odd()) };
        given.insert(key, value);
    }
    let wrong = |what: &str| format!("@on_message of {name}: {what}");
    let text = |key: &str| match given.get(key) {
        Some(Val::Text(found)) => Ok(found.clone()),
        _ => Err(wrong(&format!("{key} must be a text"))),
    };
    let filter = text("topic")?;
    if !topics::valid_filter(&filter) {
        return Err(wrong(
            "the topic is a filter such as orders/+/paid or meters/#, up to 200 bytes, without $share and $",
        ));
    }
    let sender = text("sender")?;
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
    if sender.len() > 64 || !sender.bytes().all(plain) {
        return Err(wrong("name the sender class with ASCII letters, digits and _"));
    }
    if SETTINGS.contains(&sender.as_str()) {
        return Err(wrong(&format!("[mqtt] has a key {sender}. Give the sender class another name")));
    }
    let delivery = Some(text("delivery")?).filter(|parameter| !parameter.is_empty());

    let schema: Value = serde_json::from_str(schema).map_err(|_| odd())?;
    let properties = schema.get("properties").and_then(Value::as_object).ok_or_else(odd)?;
    let parameters = "takes the message as a dataclass, may take delivery: Delivery, and nothing else that is not \
                      injected";
    let mut others = properties.iter().filter(|(parameter, _)| delivery.as_ref() != Some(parameter));
    let (Some((message, of)), None) = (others.next(), others.next()) else { return Err(wrong(parameters)) };
    if delivery.as_ref().is_some_and(|parameter| !properties.contains_key(parameter)) {
        return Err(wrong(parameters));
    }
    if of.get("type").and_then(Value::as_str) != Some("object") {
        return Err(wrong(&format!("{message} must be a dataclass")));
    }
    shape::known(of).map_err(|why| wrong(&why))?;
    Ok(Declared {
        number,
        filter,
        sender,
        message: message.clone(),
        schema: of.clone(),
        delivery,
        needs_caller,
        name,
    })
}
