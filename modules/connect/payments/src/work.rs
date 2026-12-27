//! The paid methods of the app, as `engine.works/1` gives them, and one run of
//! one through `engine.work/1`. They are no routes, so this is the only way in.

use std::collections::HashMap;

use v2_sdk::{Ask, Error, Reply, Val};

use crate::errors::{invalid, odd};
use crate::repo::{Ran, Runner};
use crate::wire;

/// A method marked with `@paid`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Method {
    pub(crate) number: i64,
    pub(crate) units: u128,
    /// The permission that the caller needs; "" for none.
    pub(crate) allow: String,
}

/// Reads the answer of `engine.works/1`: `[number, name, options, schema, about]`.
pub(crate) fn methods(value: &Val, decimals: u32) -> Result<HashMap<String, Method>, Error> {
    let bad = || odd("engine.works/1");
    let Val::List(items) = value else { return Err(bad()) };
    let mut found = HashMap::with_capacity(items.len());
    for item in items {
        let Val::List(item) = item else { return Err(bad()) };
        let [Val::Int(number), Val::Text(name), Val::List(options), ..] = item.as_slice() else { return Err(bad()) };
        let option = |wanted: &str| {
            options.iter().find_map(|pair| match pair {
                Val::List(pair) => match pair.as_slice() {
                    [Val::Text(key), Val::Text(text)] if key == wanted => Some(text.as_str()),
                    _ => None,
                },
                _ => None,
            })
        };
        let price = option("price").ok_or_else(bad)?;
        let units = wire::units(price, decimals).ok_or_else(|| {
            invalid(format!("{name}: @paid needs a price above 0 with up to {decimals} decimals, not {price:?}"))
        })?;
        let allow = option("allow").ok_or_else(bad)?.to_owned();
        found.insert(name.clone(), Method { number: *number, units, allow });
    }
    Ok(found)
}

/// The verified caller of the request, if it had a token.
#[derive(Clone, Debug, Default)]
pub(crate) struct Caller {
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
    pub(crate) limited: bool,
}

pub(crate) struct Engine<'a> {
    pub(crate) work: Ask,
    pub(crate) number: i64,
    pub(crate) caller: Option<&'a Caller>,
    pub(crate) seconds: i64,
}

impl Runner for Engine<'_> {
    async fn run(&self, input: &[u8]) -> Ran {
        let text = |found: Option<&str>| found.filter(|t| !t.is_empty()).map_or(Val::Null, Val::from);
        let who = self.caller;
        let names = who.map_or_else(Vec::new, |c| c.permissions.iter().map(|p| Val::from(p.as_str())).collect());
        let args = Val::list([
            Val::Int(self.number),
            text(who.map(|c| c.tenant.as_str())),
            text(who.map(|c| c.user.as_str())),
            Val::List(names),
            Val::Bytes(input.to_vec()),
            Val::Int(self.seconds),
            Val::Null,
            Val::Bool(who.is_some_and(|c| c.limited)),
        ]);
        match self.work.ask(args).await {
            Ok(Reply::Value(Val::List(items))) => match <[Val; 2]>::try_from(items) {
                Ok([Val::Int(status), Val::Bytes(body)]) => Ran::Done(status, body),
                _ => Ran::Broken,
            },
            Ok(_) => Ran::Broken,
            // These are refusals of the engine before the method starts.
            Err(error) => match error.code() {
                "E_VALIDATION" | "E_NOT_FOUND" | "E_FORBIDDEN" | "E_UNAVAILABLE" | "E_ROLES_UNREAD" => {
                    Ran::NotRun(error)
                }
                _ => Ran::Broken,
            },
        }
    }
}
