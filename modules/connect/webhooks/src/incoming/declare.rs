//! The methods marked `@webhook`, as `engine.works/1` gives them, with every
//! option checked. A wrong one stops the start with a text that says what to
//! change.

use std::collections::HashMap;

use serde_json::Value;
use v2_sdk::Val;

use crate::incoming::scheme::{Encoding, Own, Scheme};
use crate::incoming::shape;

/// The longest path, and the longest name of a sender.
const MOST_PATH: usize = 200;
const MOST_NAME: usize = 64;
/// The keys of `[webhooks]`: a sender with such a name would be read as one.
const SETTINGS: [&str; 12] = [
    "database", "data", "previous_data", "timeout", "workers", "per_endpoint", "pause_after", "pause", "keep_days",
    "max_endpoints", "folder", "flavor",
];

/// One marked method.
pub(crate) struct Declared {
    /// The number that `engine.work/1` takes.
    pub(crate) number: i64,
    /// `Class.method`
    pub(crate) name: String,
    pub(crate) path: String,
    /// The entry `[webhooks.NAME]`.
    pub(crate) sender: String,
    pub(crate) scheme: Scheme,
    pub(crate) mail: bool,
    /// Empty: every kind.
    pub(crate) kinds: Vec<String>,
    /// The parameter that gets the event, and its JSON Schema.
    pub(crate) event: String,
    pub(crate) schema: Value,
    /// The parameter of the type `Delivery`.
    pub(crate) delivery: Option<String>,
    /// `requests/unit` for each client address, as `rate` in module.toml.
    pub(crate) rate: String,
    /// A value that is injected needs a caller, so a call needs a tenant.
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
    let wrong = |what: &str| format!("@webhook of {name}: {what}");
    let text = |key: &str| match given.get(key) {
        Some(Val::Text(found)) => Ok(found.clone()),
        _ => Err(wrong(&format!("{key} must be a text"))),
    };
    let path = text("path")?;
    let fixed = |b: u8| b.is_ascii_graphic() && !b"{}?#".contains(&b);
    if !path.starts_with('/') || path.len() > MOST_PATH || !path.bytes().all(fixed) {
        return Err(wrong("the path starts with / and has no {, }, ?, # or space, up to 200 bytes"));
    }
    let sender = text("sender")?;
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
    if sender.is_empty() || sender.len() > MOST_NAME || !sender.bytes().all(plain) {
        return Err(wrong("name the sender class with ASCII letters, digits and _"));
    }
    if SETTINGS.contains(&sender.as_str()) || sender == "entries" {
        return Err(wrong(&format!("[webhooks] has a key {sender}. Give the sender class another name")));
    }
    let scheme = match text("scheme")?.as_str() {
        "stripe" => Scheme::Stripe,
        "github" => Scheme::GitHub,
        "standard" => Scheme::Standard,
        "stored" => Scheme::Stored,
        "hmac" => {
            let header = |key: &str| {
                let found = text(key)?.to_ascii_lowercase();
                let token = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
                if found == "authorization" || found == "cookie" {
                    return Err(wrong("the engine never gives a module the headers authorization and cookie"));
                }
                if found.len() > 64 || !found.bytes().all(token) {
                    return Err(wrong(&format!("{key} must be a header name: letters, digits, - and _")));
                }
                Ok(found)
            };
            let encoding = match text("encoding")?.as_str() {
                "hex" => Encoding::Hex,
                "base64" => Encoding::Base64,
                _ => return Err(wrong("encoding must be \"hex\" or \"base64\"")),
            };
            let own = Own {
                signature_header: header("signature_header")?,
                timestamp_header: header("timestamp_header")?,
                prefix: text("prefix")?,
                encoding,
                id_field: text("id_field")?,
                kind_field: text("kind_field")?,
            };
            if own.signature_header.is_empty() || own.id_field.is_empty() {
                return Err(wrong("signature_header and id_field must not be empty"));
            }
            Scheme::Hmac(own)
        }
        _ => return Err(wrong("sender= takes Stripe, GitHub, Standard, Stored or a subclass of Hmac")),
    };
    let mail = match given.get("mail") {
        None | Some(Val::Bool(false)) => false,
        Some(Val::Bool(true)) => true,
        _ => return Err(wrong("mail must be a boolean")),
    };
    if mail && !matches!(&scheme, Scheme::Hmac(own) if !own.timestamp_header.is_empty()) {
        return Err(wrong("a mail gateway needs HMAC with a timestamp header"));
    }
    let kinds = match given.get("kinds") {
        Some(Val::List(items)) => items
            .iter()
            .map(|kind| match kind {
                Val::Text(kind) if !kind.is_empty() => Ok(kind.clone()),
                _ => Err(wrong("kinds is a tuple of names such as (\"payment.paid\",)")),
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(wrong("kinds is a tuple of names such as (\"payment.paid\",)")),
    };
    let rate = text("rate")?;
    let delivery = Some(text("delivery")?).filter(|parameter| !parameter.is_empty());

    let schema: Value = serde_json::from_str(schema).map_err(|_| odd())?;
    let properties = schema.get("properties").and_then(Value::as_object).ok_or_else(odd)?;
    let parameters = "takes the event as a dataclass, may take delivery: Delivery, and nothing else that is not injected";
    let mut others = properties.iter().filter(|(parameter, _)| delivery.as_ref() != Some(parameter));
    let (Some((event, of)), None) = (others.next(), others.next()) else { return Err(wrong(parameters)) };
    if delivery.as_ref().is_some_and(|parameter| !properties.contains_key(parameter)) {
        return Err(wrong(parameters));
    }
    if of.get("type").and_then(Value::as_str) != Some("object") {
        return Err(wrong(&format!("{event} must be a dataclass")));
    }
    shape::known(of).map_err(|why| wrong(&why))?;
    Ok(Declared {
        number,
        path,
        sender,
        scheme,
        mail,
        kinds,
        event: event.clone(),
        schema: of.clone(),
        delivery,
        name,
        rate,
        needs_caller,
    })
}
