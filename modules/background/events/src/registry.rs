//! The listeners that the app declares, as `engine.works/1` gives them.

use std::collections::HashMap;

use v2_sdk::{Error, Val};

use crate::duration::{seconds, whole};

const MOST: usize = 128;
const DAY: f64 = 86400.0;

#[derive(Clone, Debug)]
pub(crate) struct Listener {
    /// The number that `engine.work/1` takes.
    pub(crate) number: i64,
    /// `Class.method`
    pub(crate) name: String,
    /// The name of the event type.
    pub(crate) event: String,
    /// The one parameter of the method.
    pub(crate) param: String,
    pub(crate) retries: i64,
    pub(crate) deadline: i64,
    pub(crate) concurrency: usize,
    pub(crate) aliases: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Registry {
    listeners: Vec<Listener>,
}

fn odd() -> Error {
    Error::failed("bad_answer", "engine.works/1 gave an answer of another form. Update vector2api")
}

fn refused(message: String) -> Error {
    Error::refused("E_VALIDATION", message)
}

impl Registry {
    pub(crate) fn listeners(&self) -> &[Listener] {
        &self.listeners
    }

    /// Every name that takes deliveries: the listeners, their old names and the
    /// brokers of `forward`.
    pub(crate) fn receivers(&self, forward: &[String]) -> Vec<String> {
        let own = self.listeners.iter().flat_map(|one| std::iter::once(&one.name).chain(&one.aliases));
        own.chain(forward).cloned().collect()
    }

    /// The listeners of one event type.
    pub(crate) fn of_event<'a>(&'a self, event: &'a str) -> impl Iterator<Item = &'a Listener> {
        self.listeners.iter().filter(move |listener| listener.event == event)
    }

    pub(crate) fn read(value: Val) -> Result<Self, Error> {
        let Val::List(items) = value else { return Err(odd()) };
        if items.len() > MOST {
            return Err(refused(format!("an app can have up to {MOST} listeners")));
        }
        Self::of(items.into_iter().map(listener).collect::<Result<_, _>>()?)
    }

    pub(crate) fn of(listeners: Vec<Listener>) -> Result<Self, Error> {
        let mut names = HashMap::new();
        for listener in &listeners {
            for name in std::iter::once(&listener.name).chain(&listener.aliases) {
                if names.insert(name.clone(), ()).is_some() {
                    return Err(refused(format!("two listeners or aliases are named {name}")));
                }
            }
        }
        Ok(Self { listeners })
    }
}

/// `[number, name, options, input schema, about, needs caller]`.
fn listener(item: Val) -> Result<Listener, Error> {
    let Val::List(parts) = item else { return Err(odd()) };
    let Ok([Val::Int(number), Val::Text(name), Val::List(options), _, _, _]) = <[Val; 6]>::try_from(parts) else {
        return Err(odd());
    };
    let mut given = HashMap::with_capacity(options.len());
    for option in options {
        let Val::List(pair) = option else { return Err(odd()) };
        let Ok([Val::Text(key), value]) = <[Val; 2]>::try_from(pair) else { return Err(odd()) };
        given.insert(key, value);
    }
    let at = |key: &str| given.get(key).cloned().unwrap_or(Val::Null);
    let wrong = |what: &str| refused(format!("@listen of {name}: {what}"));
    let text = |key: &str| match at(key) {
        Val::Text(found) => Ok(found),
        _ => Err(odd()),
    };
    let number_in = |key: &str, low: i64, high: i64| match at(key) {
        Val::Int(found) if (low..=high).contains(&found) => Ok(found),
        _ => Err(wrong(&format!("{key} must be a whole number from {low} to {high}"))),
    };
    let deadline = seconds(&at("deadline"))
        .filter(|found| (0.001..=DAY).contains(found))
        .ok_or_else(|| wrong("deadline must be a time up to 24h, such as \"30s\""))?;
    let aliases = match at("aliases") {
        Val::List(items) if items.len() <= 8 => items
            .into_iter()
            .map(|alias| match alias {
                Val::Text(alias) if alias.contains('.') && alias.len() <= 160 => Ok(alias),
                _ => Err(wrong("aliases are old Class.method names")),
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(wrong("aliases is a tuple of up to eight names")),
    };
    Ok(Listener {
        number,
        event: text("event")?,
        param: text("param")?,
        retries: number_in("retries", 0, 20)?,
        deadline: whole(deadline),
        concurrency: number_in("concurrency", 1, 64)? as usize,
        aliases,
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(name: &str, aliases: &[&str]) -> Listener {
        Listener {
            number: 0,
            name: name.into(),
            event: "Paid".into(),
            param: "paid".into(),
            retries: 1,
            deadline: 30,
            concurrency: 1,
            aliases: aliases.iter().map(|&alias| alias.to_owned()).collect(),
        }
    }

    #[test]
    fn a_name_belongs_to_one_listener() {
        assert!(Registry::of(vec![one("A.a", &[]), one("B.b", &["A.a"])]).is_err());
        let registry = Registry::of(vec![one("A.a", &["A.old"])]).expect("good");
        assert_eq!(registry.of_event("Paid").count(), 1);
        assert_eq!(registry.of_event("Other").count(), 0);
        assert_eq!(registry.receivers(&["kafka/out".into()]), ["A.a", "A.old", "kafka/out"]);
    }
}
