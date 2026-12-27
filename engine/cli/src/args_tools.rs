//! Reads the words after `explain` and `call`.

use v2_config::FLAVORS;

use crate::target::Target;
use crate::texts;

/// `explain [TARGET] [--app FILE] [--flavor F] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explain {
    pub target: Target,
    pub flavor: String,
    pub json: bool,
}

/// What `call` is asked to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// `call GET /orders/1`
    Route { method: String, path: String },
    /// `call Orders.get id=1`: the handler's name, and its path and query values.
    Handler { name: String, values: Vec<(String, String)> },
}

/// `call (METHOD PATH | NAME [key=value...]) [--url URL] [--app FILE] [--flavor F] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub asked: Asked,
    /// `--form name=value` or `name=@file`, in the order given.
    pub form: Vec<String>,
    pub url: Option<String>,
    pub target: Target,
    pub flavor: String,
    pub json: bool,
}

#[derive(Default)]
struct Found {
    app: Option<String>,
    flavor: Option<String>,
    url: Option<String>,
    json: bool,
    words: Vec<String>,
    form: Vec<String>,
}

fn read(command: &str, rest: &[String]) -> Result<Found, String> {
    let mut found = Found::default();
    let mut words = rest.iter();
    while let Some(arg) = words.next() {
        if !arg.starts_with('-') {
            found.words.push(arg.clone());
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        if name == "--json" && inline.is_none() {
            found.json = true;
            continue;
        }
        if name == "--token" {
            return Err("there is no --token: a command line is seen by others. Put the token in \
                        the variable VECTOR_TOKEN"
                .into());
        }
        if name == "--form" && command == "call" {
            let value = inline.or_else(|| words.next().cloned());
            found.form.push(value.filter(|value| value.contains('=')).ok_or_else(|| texts::needs_value(name))?);
            continue;
        }
        let slot = match name {
            "--app" => &mut found.app,
            "--flavor" => &mut found.flavor,
            "--url" if command == "call" => &mut found.url,
            _ => return Err(texts::unknown_option(name, command)),
        };
        let value = match inline {
            Some(value) => value,
            None => words.next().cloned().ok_or_else(|| texts::needs_value(name))?,
        };
        if value.is_empty() {
            return Err(texts::needs_value(name));
        }
        *slot = Some(value);
    }
    if let Some(flavor) = &found.flavor
        && !FLAVORS.contains(&flavor.as_str())
    {
        return Err(texts::bad_flavor(flavor));
    }
    Ok(found)
}

fn target(text: Option<String>) -> Target {
    Target::parse(text.as_deref().unwrap_or("app.py"))
}

/// The words after `explain`.
///
/// # Errors
/// An unknown option, or two targets.
pub fn parse_explain(rest: &[String]) -> Result<Explain, String> {
    let mut found = read("explain", rest)?;
    if let Some(word) = found.words.pop() {
        if found.app.is_some() || !found.words.is_empty() {
            return Err(texts::extra_target(&word));
        }
        found.app = Some(word);
    }
    Ok(Explain {
        target: target(found.app),
        flavor: found.flavor.unwrap_or_else(|| "dev".into()),
        json: found.json,
    })
}

/// The words after `call`.
///
/// # Errors
/// No route is named, or a word does not fit.
pub fn parse_call(rest: &[String]) -> Result<Call, String> {
    const USAGE: &str = "call needs a route: vector2 call GET /orders/1, or vector2 call \
                         Orders.get id=1";
    let found = read("call", rest)?;
    let (first, others) = found.words.split_first().ok_or(USAGE)?;
    let method = !first.is_empty() && first.bytes().all(|byte| byte.is_ascii_uppercase());
    let asked = if method {
        match others {
            [path] if path.starts_with('/') => Asked::Route { method: first.clone(), path: path.clone() },
            _ => return Err(format!("after {first} comes one path that starts with /. {USAGE}")),
        }
    } else {
        let values = others.iter().map(|word| {
            word.split_once('=')
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .ok_or_else(|| format!("write {word} as name=value. The body comes on standard input"))
        });
        Asked::Handler { name: first.clone(), values: values.collect::<Result<_, _>>()? }
    };
    Ok(Call {
        asked,
        form: found.form,
        url: found.url,
        target: target(found.app),
        flavor: found.flavor.unwrap_or_else(|| "dev".into()),
        json: found.json,
    })
}

#[cfg(test)]
mod tests {
    use super::{Asked, parse_call, parse_explain};

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn explain_takes_one_target() {
        assert_eq!(parse_explain(&words("shop.py --json")).expect("ok").target.source, "shop.py");
        assert_eq!(parse_explain(&words("--app shop.py")).expect("ok").flavor, "dev");
        assert!(parse_explain(&words("a.py b.py")).is_err());
        assert!(parse_explain(&words("--url x")).is_err());
    }

    #[test]
    fn call_takes_a_path_or_a_name_and_never_a_token() {
        let call = parse_call(&words("POST /a --url https://localhost:1 --app x.py --flavor dev --json"))
            .expect("ok");
        assert_eq!(call.asked, Asked::Route { method: "POST".into(), path: "/a".into() });
        let call = parse_call(&words("Orders.get id=1")).expect("ok");
        assert_eq!(call.asked, Asked::Handler { name: "Orders.get".into(), values: vec![("id".into(), "1".into())] });
        assert!(parse_call(&words("GET a")).is_err());
        assert!(parse_call(&words("Orders.get 1")).is_err());
        assert!(parse_call(&words("GET /a --token t")).unwrap_err().contains("VECTOR_TOKEN"));
    }
}
