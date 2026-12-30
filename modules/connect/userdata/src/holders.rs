//! The places of one app: the modules that hold persons, then the methods of the
//! app marked `@person_export` and `@person_erase`, then every database that
//! holds models of the app. The database is last: a method may need its rows to
//! find the files of a user.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use v2_sdk::{Ask, Error, Reply, Uses, Val};
use v2_userdata_contract as contract;
use v2_userdata_contract::{Part, Removed};

use crate::database::{self, Database};
use crate::errors::{invalid, odd};
use crate::people::People;

/// The place of `engine.work/1` in `uses`; three services for each module follow.
const FIRST: usize = 11;

/// The modules that hold persons, in the order of an erase: the account first, so
/// that nothing new comes while the rest goes.
const MODULES: [&str; 9] = ["login", "roles", "jobs", "agents", "rag", "notify", "payments", "uploads", "flags"];
const EVENTS: usize = FIRST + 3 * MODULES.len();
const WEBHOOKS: usize = EVENTS + 1;

/// A module that holds persons.
#[derive(Clone, Copy)]
pub(crate) struct Module {
    name: &'static str,
    export: Ask,
    erase: Ask,
}

/// The modules of the app and what the report says about the rest.
pub(crate) struct Modules {
    held: Vec<Module>,
    notes: Vec<String>,
}

/// What a report says of the stored data that no erase searches, by the modules
/// of the app.
pub(crate) fn unsearched(notify: bool, events: bool, webhooks: bool) -> Vec<String> {
    let mut notes = Vec::new();
    if notify {
        notes.push(
            "notify: a mail job from before the update keeps its address and text, with no user, until [jobs] \
             removes it (keep, keep_dead). It is not sent after this erase.",
        );
    }
    if events {
        notes.push("events: stored event bodies name no user field, so they are not searched.");
    }
    if webhooks && notify {
        // `notify` puts the user, the title and the text into the event of a notice.
        notes.push(
            "webhooks: stored bodies are not searched. The events of notices (notify) hold the user id, title and \
             text; they stay until they are older than [webhooks] keep_days (30 by default).",
        );
    } else if webhooks {
        notes.push("webhooks: stored bodies name no user field, so they are not searched.");
    }
    notes.into_iter().map(str::to_owned).collect()
}

pub(crate) fn modules(uses: Uses) -> Result<Modules, Error> {
    let mut held = Vec::new();
    let mut notes: Vec<String> = [
        "This report covers the tables of this service only.",
        "Stored files (storage, files, finished uploads) name no user: mark a method of the app for them.",
        "userdata: the row of each export and erase stays as the audit record; it holds who asked, \
         counts and a hash of the user.",
    ]
    .map(str::to_owned)
    .to_vec();
    for (at, name) in MODULES.iter().enumerate() {
        let place = FIRST + 3 * at;
        match (uses.maybe_ask(place)?, uses.maybe_ask(place + 1)?) {
            (Some(export), Some(erase)) => held.push(Module { name, export, erase }),
            _ if uses.maybe_ask(place + 2)?.is_some() => notes.push(format!(
                "NOT COVERED: the module {name} is in use and holds persons, but gives no export and erase. \
                 Update it."
            )),
            _ => {}
        }
    }
    let notify = held.iter().any(|one| one.name == "notify");
    let (events, webhooks) = (uses.maybe_ask(EVENTS)?.is_some(), uses.maybe_ask(WEBHOOKS)?.is_some());
    notes.extend(unsearched(notify, events, webhooks));
    Ok(Modules { held, notes })
}

/// The marked methods of one name.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Marked {
    export: Option<i64>,
    erase: Option<i64>,
    /// Why the rows stay; "" when they are erased.
    keep: String,
}

/// The input of a marked method has `user` and `after`, and nothing else.
fn takes_user_and_after(schema: &str) -> bool {
    let Ok(schema) = serde_json::from_str::<Value>(schema) else { return false };
    let Some(properties) = schema["properties"].as_object() else { return false };
    properties.len() == 2 && properties.contains_key("user") && properties.contains_key("after")
}

/// Reads the answer of `engine.works/1`: `[number, name, options, schema, ..]`.
pub(crate) fn marked(works: &Val) -> Result<BTreeMap<String, Marked>, Error> {
    let bad = || odd("engine.works/1");
    let Val::List(items) = works else { return Err(bad()) };
    let mut found: BTreeMap<String, Marked> = BTreeMap::new();
    for item in items {
        let Val::List(item) = item else { return Err(bad()) };
        let [Val::Int(number), Val::Text(method), Val::List(options), Val::Text(schema), ..] = item.as_slice()
        else {
            return Err(bad());
        };
        let option = |wanted: &str| {
            options.iter().find_map(|pair| match pair {
                Val::List(pair) => match pair.as_slice() {
                    [Val::Text(key), Val::Text(text)] if key == wanted => Some(text.clone()),
                    _ => None,
                },
                _ => None,
            })
        };
        let (Some(kind), Some(name), Some(keep)) = (option("kind"), option("name"), option("keep")) else {
            return Err(bad());
        };
        if !takes_user_and_after(schema) {
            return Err(invalid(format!("{method}: write it as (self, user: str, after: str = \"\")")));
        }
        let one = found.entry(name.clone()).or_default();
        let slot = if kind == "export" { &mut one.export } else { &mut one.erase };
        if slot.replace(*number).is_some() {
            return Err(invalid(format!("two methods are @person_{kind}({name:?}); keep one")));
        }
        if !keep.is_empty() {
            one.keep = keep;
        }
    }
    for (name, one) in &found {
        match (one.export, one.erase, one.keep.is_empty()) {
            (None, _, _) => {
                return Err(invalid(format!("@person_erase({name:?}) needs a @person_export of the same name")));
            }
            (Some(_), None, true) => {
                return Err(invalid(format!(
                    "@person_export({name:?}) needs a @person_erase of the same name, or keep=\"why the rows stay\""
                )));
            }
            (Some(_), Some(_), false) => {
                return Err(invalid(format!("{name:?}: keep= says the rows stay, so remove its @person_erase")));
            }
            _ => {}
        }
    }
    Ok(found)
}

enum Place {
    Module(Module),
    App { name: String, marked: Marked },
    Database(Database),
}

pub(crate) struct Holders {
    places: Vec<Place>,
    pub(crate) notes: Vec<String>,
    work: Option<Ask>,
    seconds: i64,
}

impl Holders {
    pub(crate) fn new(
        modules: &Modules,
        app: BTreeMap<String, Marked>,
        databases: database::Found,
        work: Option<Ask>,
        seconds: i64,
    ) -> Self {
        let mut notes = modules.notes.clone();
        if app.is_empty() && databases.places.is_empty() {
            notes.push("NOT COVERED: no model and no method of the app is marked, so no table of the app is in this report.".into());
        }
        notes.extend(databases.notes);
        let mut places: Vec<Place> = modules.held.iter().copied().map(Place::Module).collect();
        places.extend(app.into_iter().map(|(name, marked)| Place::App { name, marked }));
        places.extend(databases.places.into_iter().map(Place::Database));
        Self { places, notes, work, seconds }
    }

    /// Runs a marked method for `tenant`, without a user: it has no rights of
    /// anybody, and no rule of `only` counts.
    async fn run(&self, number: i64, ask: &contract::Ask, name: &str) -> Result<Value, Error> {
        let work = self.work.ok_or_else(|| invalid("this engine does not run marked methods. Update vector2api"))?;
        let input = json!({"user": ask.user, "after": ask.after.as_deref().unwrap_or("")}).to_string();
        let args = Val::list([
            Val::Int(number),
            Val::from(ask.tenant.as_str()),
            Val::Null,
            Val::list(std::iter::empty::<Val>()),
            Val::Bytes(input.into_bytes()),
            Val::Int(self.seconds),
            Val::from("userdata"),
            Val::Bool(true),
        ]);
        let Reply::Value(Val::List(items)) = work.ask(args).await? else { return Err(odd("engine.work/1")) };
        // The body can hold values of the person: it goes into no error.
        let failed = || Error::failed("app_failed", format!("the marked method of {name:?} failed"));
        match <[Val; 2]>::try_from(items) {
            Ok([Val::Int(200..=299), Val::Bytes(body)]) => serde_json::from_slice(&body).map_err(|_| failed()),
            _ => Err(failed()),
        }
    }
}

fn next_of(answer: &Value) -> Option<String> {
    answer["next"].as_str().filter(|next| !next.is_empty()).map(str::to_owned)
}

impl People for Holders {
    fn names(&self) -> Vec<String> {
        self.places
            .iter()
            .map(|place| match place {
                Place::Module(module) => module.name.to_owned(),
                Place::App { name, .. } => format!("app:{name}"),
                Place::Database(database) => format!("database:{}", database.entry),
            })
            .collect()
    }

    async fn export(&self, at: usize, ask: &contract::Ask) -> Result<(Vec<Part>, Option<String>), Error> {
        match &self.places[at] {
            Place::Module(module) => match module.export.ask(args(ask)).await? {
                Reply::Value(value) => contract::read_export(value),
                _ => Err(odd("person_export/1")),
            },
            Place::App { name, marked } => {
                let number = marked.export.ok_or_else(|| odd("engine.works/1"))?;
                let answer = self.run(number, ask, name).await?;
                let rows = answer["rows"].as_array().ok_or_else(|| {
                    invalid(format!("@person_export({name:?}) returns a class with `rows: list` and `next: str`"))
                })?;
                let rows = rows.iter().map(Value::to_string).collect();
                let part = Part { table: name.clone(), kept: marked.keep.clone(), rows };
                Ok((vec![part], next_of(&answer)))
            }
            Place::Database(database) => database.export(ask).await,
        }
    }

    async fn erase(&self, at: usize, ask: &contract::Ask) -> Result<(Vec<Removed>, Option<String>), Error> {
        match &self.places[at] {
            Place::Module(module) => match module.erase.ask(args(ask)).await? {
                Reply::Value(value) => contract::read_erase(value),
                _ => Err(odd("person_erase/1")),
            },
            Place::App { name, marked } => {
                let Some(number) = marked.erase else { return Ok((Vec::new(), None)) };
                let answer = self.run(number, ask, name).await?;
                let count = answer["count"].as_i64().ok_or_else(|| {
                    invalid(format!("@person_erase({name:?}) returns Erased(count, next)"))
                })?;
                Ok((vec![Removed { table: name.clone(), count }], next_of(&answer)))
            }
            Place::Database(database) => database.erase(ask).await,
        }
    }
}

fn args(ask: &contract::Ask) -> Val {
    Val::list([
        Val::from(ask.tenant.as_str()),
        Val::from(ask.user.as_str()),
        ask.after.as_deref().map_or(Val::Null, Val::from),
    ])
}
