//! The paid routes of the app: their price and permission, from the options of
//! `@paid`. `engine.works/1` lists them at the start, so a wrong price stops it.

use std::collections::HashMap;

use v2_sdk::{Error, Val};

use crate::errors::{invalid, odd};
use crate::wire;

/// What `@paid` says about one handler.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Method {
    pub(crate) units: u128,
    /// The permission that the caller needs; "" for none.
    pub(crate) allow: String,
}

impl Method {
    /// None: the price is no number above 0 with at most `decimals` decimals.
    pub(crate) fn of(price: &str, allow: &str, decimals: u32) -> Option<Self> {
        Some(Self { units: wire::units(price, decimals)?, allow: allow.to_owned() })
    }
}

/// Reads the answer of `engine.works/1`: `[number, name, options, schema, about, needs caller]`.
pub(crate) fn methods(value: &Val, decimals: u32) -> Result<HashMap<String, Method>, Error> {
    let bad = || odd("engine.works/1");
    let Val::List(items) = value else { return Err(bad()) };
    let mut found = HashMap::with_capacity(items.len());
    for item in items {
        let Val::List(item) = item else { return Err(bad()) };
        let [_, Val::Text(name), Val::List(options), ..] = item.as_slice() else { return Err(bad()) };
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
        let allow = option("allow").ok_or_else(bad)?;
        let method = Method::of(price, allow, decimals).ok_or_else(|| {
            invalid(format!("{name}: @paid needs a price above 0 with up to {decimals} decimals, not {price:?}"))
        })?;
        found.insert(name.clone(), method);
    }
    Ok(found)
}

/// The verified caller of the request, if it had a token.
#[derive(Clone, Debug, Default)]
pub(crate) struct Caller {
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
}
