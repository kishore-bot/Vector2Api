//! The `[key, value]` pairs of one table. Every read takes the pair out, so what is
//! left at the end is a key that nobody knows.

use std::ops::RangeInclusive;

use v2_sdk::{Error, Val};

use super::refuse;

pub(crate) struct Pairs {
    /// The table, for messages: `oidc` or `oidc.google`.
    place: String,
    pairs: Vec<(String, Val)>,
}

/// An entry name and its own pairs.
type Entry = (String, Pairs);

impl Pairs {
    pub(crate) fn read(place: &str, items: Vec<Val>) -> Result<Self, Error> {
        let pairs = items
            .into_iter()
            .map(|item| match item {
                Val::List(pair) => match <[Val; 2]>::try_from(pair) {
                    Ok([Val::Text(key), value]) => Ok((key, value)),
                    _ => Err(refuse("each setting must be a [key, value] pair")),
                },
                _ => Err(refuse("each setting must be a [key, value] pair")),
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { place: place.to_owned(), pairs })
    }

    pub(crate) fn place(&self) -> &str {
        &self.place
    }

    pub(crate) fn take(&mut self, key: &str) -> Option<Val> {
        let at = self.pairs.iter().position(|(name, _)| name == key)?;
        Some(self.pairs.remove(at).1)
    }

    pub(crate) fn first_key(&self) -> Option<&str> {
        self.pairs.first().map(|(key, _)| key.as_str())
    }

    /// The key of a pair that is a sub-table (it comes as its TOML text).
    pub(crate) fn a_table(&self) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(_, value)| matches!(value, Val::Text(text) if text.starts_with('{')))
            .map(|(key, _)| key.as_str())
    }

    fn wrong(&self, key: &str, what: &str) -> Error {
        refuse(format!("[{}] {key} must be {what}", self.place))
    }

    /// A text that is not empty.
    pub(crate) fn text(&mut self, key: &str) -> Result<Option<String>, Error> {
        match self.take(key) {
            None => Ok(None),
            Some(Val::Text(text)) if !text.is_empty() => Ok(Some(text)),
            Some(_) => Err(self.wrong(key, "a text")),
        }
    }

    pub(crate) fn number(&mut self, key: &str, range: RangeInclusive<u64>, default: u64) -> Result<u64, Error> {
        let what = format!("a number from {} to {}", range.start(), range.end());
        match self.take(key) {
            None => Ok(default),
            Some(Val::Int(number)) => u64::try_from(number)
                .ok()
                .filter(|number| range.contains(number))
                .ok_or_else(|| self.wrong(key, &what)),
            Some(_) => Err(self.wrong(key, &what)),
        }
    }

    /// A text, or a list of texts. `None`: not set.
    pub(crate) fn texts(&mut self, key: &str) -> Result<Option<Vec<String>>, Error> {
        let what = "a text or a list of texts that are not empty";
        let Some(text) = self.text(key)? else {
            return Ok(None);
        };
        if !text.starts_with('[') {
            return Ok(Some(vec![text]));
        }
        // The engine sends a TOML array as its text.
        let table: toml::Table = format!("v = {text}").parse().map_err(|_| self.wrong(key, what))?;
        let items = table.get("v").and_then(toml::Value::as_array).ok_or_else(|| self.wrong(key, what))?;
        let list: Option<Vec<String>> = items
            .iter()
            .map(|item| item.as_str().filter(|text| !text.is_empty()).map(str::to_owned))
            .collect();
        match list {
            Some(list) if !list.is_empty() => Ok(Some(list)),
            _ => Err(self.wrong(key, what)),
        }
    }

    /// The named entries (`[oidc.NAME]` with a `kind`).
    pub(crate) fn entries(&mut self) -> Result<Vec<Entry>, Error> {
        let broken = || refuse("the entries of [oidc] have an unknown form. Update vector2api.");
        let list = match self.take("entries") {
            None => return Ok(Vec::new()),
            Some(Val::List(list)) => list,
            Some(_) => return Err(broken()),
        };
        list.into_iter()
            .map(|entry| {
                let Val::List(entry) = entry else {
                    return Err(broken());
                };
                let Ok([Val::Text(name), Val::List(items)]) = <[Val; 2]>::try_from(entry) else {
                    return Err(broken());
                };
                let place = format!("oidc.{name}");
                Ok((name, Self::read(&place, items)?))
            })
            .collect()
    }
}
