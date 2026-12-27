//! What the app offers: the named agents and routes, taken from
//! `engine.routes/1`: `[number, name, method, path, read, stream, public, allow,
//! about, input, output]`.

use serde_json::Value;
use v2_sdk::Val;

use crate::settings::Config;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Agent,
    Operation,
}

/// One agent or route that the card names.
#[derive(Debug)]
pub(crate) struct Skill {
    /// `Unit.method`
    pub(crate) name: String,
    pub(crate) kind: Kind,
    /// The number of the route for `engine.call/1`.
    pub(crate) route: i64,
    /// The permission of the route, checked by the engine at every call.
    pub(crate) allow: Option<String>,
    /// The docstring of the method. Never the instruction of an agent.
    pub(crate) about: String,
}

#[derive(Debug, Default)]
pub(crate) struct Catalogue {
    pub(crate) skills: Vec<Skill>,
}

struct Route<'a> {
    number: i64,
    name: &'a str,
    read: bool,
    stream: bool,
    allow: Option<&'a str>,
    about: &'a str,
    input: &'a str,
    output: Option<&'a str>,
}

fn optional(value: &Val) -> Option<Option<&str>> {
    match value {
        Val::Text(text) => Some(Some(text)),
        Val::Null => Some(None),
        _ => None,
    }
}

fn route(item: &Val) -> Option<Route<'_>> {
    let Val::List(cells) = item else { return None };
    let [Val::Int(number), Val::Text(name), _, _, Val::Bool(read), Val::Bool(stream), _, allow, Val::Text(about), Val::Text(input), output] =
        cells.as_slice()
    else {
        return None;
    };
    let (allow, output) = (optional(allow)?, optional(output)?);
    Some(Route { number: *number, name, read: *read, stream: *stream, allow, about, input, output })
}

fn has_only(object: &Value, name: &str) -> bool {
    object["properties"].as_object().is_some_and(|all| all.len() == 1 && all.contains_key(name))
}

/// The route that `@agent` makes: a command whose one parameter is
/// `body: {question}`. Its answer holds a tuple, which has no schema, so the
/// engine tells none. The answer itself is checked at each call.
fn agent_shaped(route: &Route<'_>) -> bool {
    let Ok(input) = serde_json::from_str::<Value>(route.input) else { return false };
    let answer = |schema: &str| {
        serde_json::from_str::<Value>(schema)
            .is_ok_and(|value| !value["properties"]["run"].is_null() && !value["properties"]["state"].is_null())
    };
    !route.read
        && has_only(&input, "body")
        && has_only(&input["properties"]["body"], "question")
        && route.output.is_none_or(answer)
}

impl Catalogue {
    /// Every name of the settings must fit a route, else the app does not start.
    pub(crate) fn new(config: &Config, answer: &Val) -> Result<Self, String> {
        let odd = || "engine.routes/1 answered in an unknown form. Update vector2api.".to_owned();
        let Val::List(items) = answer else { return Err(odd()) };
        let routes = items.iter().map(route).collect::<Option<Vec<_>>>().ok_or_else(odd)?;
        let groups = [(&config.agents, "agents"), (&config.reads, "routes"), (&config.writes, "writes")];
        let mut skills = Vec::new();
        for (names, key) in groups {
            for name in names {
                let found = routes.iter().find(|route| route.name == name.as_str());
                let found = found.ok_or_else(|| format!("[a2a] {key} names {name}: the app has no route of this name"))?;
                if found.stream {
                    return Err(format!("[a2a] {key} names {name}: a stream cannot be offered"));
                }
                let kind = if key == "agents" { Kind::Agent } else { Kind::Operation };
                let agent_shaped = agent_shaped(found);
                if kind == Kind::Agent && !agent_shaped {
                    return Err(format!("[a2a] agents names {name}: it is no @agent method. Name routes in routes or writes"));
                }
                if kind == Kind::Operation && agent_shaped {
                    return Err(format!("[a2a] {key} names {name}: it is an @agent method. Name it in agents"));
                }
                if key == "routes" && !found.read {
                    return Err(format!("[a2a] routes names {name}: it changes something. Name it in writes"));
                }
                skills.push(Skill {
                    name: name.clone(),
                    kind,
                    route: found.number,
                    allow: found.allow.map(str::to_owned),
                    about: found.about.to_owned(),
                });
            }
        }
        Ok(Self { skills })
    }

    pub(crate) fn find(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|skill| skill.name == name)
    }

    pub(crate) fn agents(&self) -> impl Iterator<Item = &Skill> {
        self.skills.iter().filter(|skill| skill.kind == Kind::Agent)
    }
}
