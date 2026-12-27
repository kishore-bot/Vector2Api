//! The database entries of the app: each one shows and erases the rows of the
//! app's models by their marks. One that cannot be asked is named NOT COVERED,
//! never left out in silence.

use std::cell::OnceCell;

use v2_sdk::{AsyncHost, Error, Level, Remote, Reply, Val};
use v2_userdata_contract as contract;
use v2_userdata_contract::{Part, Removed};

use crate::core::Core;
use crate::errors::odd;

/// The database of one entry.
pub(crate) struct Database {
    pub(crate) entry: String,
    export: Remote,
    erase: Remote,
}

thread_local! {
    /// The host that asks a database found by name. It stays on the thread of the
    /// instance, where every service and the runner of erases run.
    static HOST: OnceCell<AsyncHost> = const { OnceCell::new() };
}

async fn ask(service: Remote, args: Val) -> Result<Reply, Error> {
    let host = HOST.with(|host| host.get().cloned());
    host.ok_or_else(|| odd("userdata.ready/1"))?.ask(service, args).await
}

/// The databases that can be asked, and what the report says about the rest.
#[derive(Default)]
pub(crate) struct Found {
    pub(crate) places: Vec<Database>,
    pub(crate) notes: Vec<String>,
}

fn named(entry: &str) -> String {
    if entry.is_empty() { "[db]".into() } else { format!("[db.{entry}]") }
}

fn texts(value: &Val) -> Result<Vec<String>, Error> {
    let Val::List(items) = value else { return Err(odd("db.person_notes/1")) };
    items
        .iter()
        .map(|item| match item {
            Val::Text(text) => Ok(text.clone()),
            _ => Err(odd("db.person_notes/1")),
        })
        .collect()
}

/// Asked once, at the start. In `dev` it also logs the fields that look personal
/// and have no mark.
pub(crate) async fn find(core: &Core, asker: &AsyncHost) -> Result<Found, Error> {
    HOST.with(|host| drop(host.set(asker.clone())));
    let mut found = Found::default();
    let Some(entries) = core.databases.get() else {
        found.notes.push(
            "NOT COVERED: the app did not say which databases hold its models. Import vector2.userdata in the app."
                .into(),
        );
        return Ok(found);
    };
    let host = core.host;
    for entry in entries {
        let services = ["db.person_export/1", "db.person_erase/1", "db.person_notes/1"];
        let [export, erase, notes] = services.map(|service| host.find(service, entry));
        let (Some(export), Some(erase), Some(notes)) = (export, erase, notes) else {
            found.notes.push(format!(
                "NOT COVERED: the database {} cannot be asked for the rows of a person. Update its module.",
                named(entry)
            ));
            continue;
        };
        let Reply::Value(Val::List(answer)) = ask(notes, Val::list([Val::from(entry.as_str())])).await? else {
            return Err(odd("db.person_notes/1"));
        };
        let [warnings, others] = answer.as_slice() else { return Err(odd("db.person_notes/1")) };
        let warnings = texts(warnings)?;
        if core.settings.flavor == "dev" {
            for warning in &warnings {
                host.log(Level::Warn, &format!("userdata: {}: {warning}", named(entry)));
            }
        }
        let others = texts(others)?;
        found.notes.extend(warnings.into_iter().chain(others).map(|note| format!("{}: {note}", named(entry))));
        found.places.push(Database { entry: entry.clone(), export, erase });
    }
    Ok(found)
}

impl Database {
    fn args(&self, asked: &contract::Ask) -> Val {
        Val::list([
            Val::from(asked.tenant.as_str()),
            Val::from(asked.user.as_str()),
            asked.after.as_deref().map_or(Val::Null, Val::from),
            Val::from(self.entry.as_str()),
        ])
    }

    pub(crate) async fn export(&self, asked: &contract::Ask) -> Result<(Vec<Part>, Option<String>), Error> {
        match ask(self.export, self.args(asked)).await? {
            Reply::Value(value) => contract::read_export(value),
            _ => Err(odd("db.person_export/1")),
        }
    }

    pub(crate) async fn erase(&self, asked: &contract::Ask) -> Result<(Vec<Removed>, Option<String>), Error> {
        match ask(self.erase, self.args(asked)).await? {
            Reply::Value(value) => contract::read_erase(value),
            _ => Err(odd("db.person_erase/1")),
        }
    }
}
