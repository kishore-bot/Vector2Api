//! The commands of the migrations on MongoDB: a command as JSON in, rows of text
//! out. The keys keep their order.

use std::time::Duration;

use mongodb::Database;
use mongodb::bson::{Bson, Document, doc};
use v2_migrate::Sql;

pub(super) struct CommandSql {
    db: Database,
    /// The database `admin`, which alone takes `renameCollection`.
    admin: Database,
}

impl CommandSql {
    pub(super) fn new(db: Database, admin: Database) -> Self {
        Self { db, admin }
    }

    async fn documents(&self, command: Document) -> Result<Vec<Document>, String> {
        let mut cursor = self.db.run_cursor_command(command).await.map_err(|error| error.to_string())?;
        let mut out = Vec::new();
        while cursor.advance().await.map_err(|error| error.to_string())? {
            out.push(cursor.deserialize_current().map_err(|error| error.to_string())?);
        }
        Ok(out)
    }

    /// `true` when a revision after the history is marked as running.
    async fn marked(&self, running: &str, history: &str) -> Result<bool, String> {
        let last = self
            .documents(doc! { "find": history, "sort": { "_id": -1 }, "limit": 1 })
            .await?
            .first()
            .map_or_else(|| "0".to_owned(), |found| text(found.get("_id")));
        let last: i64 = last.parse().map_err(|_| "a version is not a number".to_owned())?;
        let found = self.documents(doc! { "find": running, "filter": { "_id": { "$gt": last } }, "limit": 1 }).await?;
        Ok(!found.is_empty())
    }
}

fn text(value: Option<&Bson>) -> String {
    match value {
        None | Some(Bson::Null) => String::new(),
        Some(Bson::String(text)) => text.clone(),
        Some(Bson::Int32(number)) => number.to_string(),
        Some(Bson::Int64(number)) => number.to_string(),
        Some(Bson::Double(number)) => number.to_string(),
        Some(other) => other.to_string(),
    }
}

/// `[name, fields, unique, partial, text field]` of one index.
fn index_row(index: &Document) -> Result<Vec<String>, String> {
    let keys = index.get_document("key").map_err(|error| error.to_string())?;
    // The direction, whatever number type it has; `text` and others as they are.
    let way = |value: &Bson| {
        let written = text(Some(value));
        written.strip_suffix(".0").map_or(written.clone(), str::to_owned)
    };
    let fields = keys.iter().map(|(field, value)| format!("{field}:{}", way(value))).collect::<Vec<_>>().join(",");
    let partial = match index.get_document("partialFilterExpression") {
        Ok(partial) => serde_json::to_string(partial).map_err(|error| error.to_string())?,
        Err(_) => String::new(),
    };
    let words = index.get_document("weights").ok().and_then(|weights| weights.keys().next().cloned());
    Ok(vec![
        text(index.get("name")),
        fields,
        index.get_bool("unique").unwrap_or(false).to_string(),
        partial,
        words.unwrap_or_default(),
    ])
}

impl Sql for CommandSql {
    async fn rows(&mut self, sql: &str, _args: &[String]) -> Result<Vec<Vec<String>>, String> {
        // Read straight into a document, which keeps the order of the keys.
        let command: Document = serde_json::from_str(sql).map_err(|error| error.to_string())?;
        let Some(first) = command.keys().next().cloned() else {
            return Err("an empty command".into());
        };
        match first.as_str() {
            // Never over a collection that is there: MongoDB refuses that by itself.
            "vector2Rename" => {
                let from = command.get_str("vector2Rename").map_err(|error| error.to_string())?;
                let to = command.get_str("to").map_err(|error| error.to_string())?;
                let name = self.db.name();
                let command = doc! { "renameCollection": format!("{name}.{from}"), "to": format!("{name}.{to}") };
                self.admin.run_command(command).await.map_err(|error| error.to_string())?;
                Ok(Vec::new())
            }
            "vector2Marked" => {
                let running = command.get_str("vector2Marked").map_err(|error| error.to_string())?;
                let history = command.get_str("history").map_err(|error| error.to_string())?;
                Ok(vec![vec![self.marked(running, history).await?.to_string()]])
            }
            // What a takeover kept: its own two words.
            "find" if matches!(command.get_str("find"), Ok("vector2_kept")) => Ok(self
                .documents(command)
                .await?
                .iter()
                .map(|found| vec![text(found.get("table")), text(found.get("name"))])
                .collect()),
            "find" => Ok(self
                .documents(command)
                .await?
                .iter()
                .map(|found| vec![text(found.get("_id")), text(found.get("checksum"))])
                .collect()),
            "listCollections" => Ok(self.documents(command).await?.iter().map(|one| vec![text(one.get("name"))]).collect()),
            "listIndexes" => self.documents(command).await?.iter().map(index_row).collect(),
            // The renewal of the lock: a row when there was a lock to renew.
            "findAndModify" => {
                let reply = self.db.run_command(command).await.map_err(|error| error.to_string())?;
                let found = reply.get_document("value").is_ok();
                Ok(if found { vec![vec!["true".to_owned()]] } else { Vec::new() })
            }
            _ => {
                let reply = self.db.run_command(command).await.map_err(|error| error.to_string())?;
                // A write that was refused comes back inside a good reply.
                match reply.get_array("writeErrors") {
                    Ok(errors) if !errors.is_empty() => Err(format!("{errors:?}")),
                    _ => Ok(Vec::new()),
                }
            }
        }
    }

    async fn rows_held(&mut self, statement: &str, renew: &str, every: Duration) -> Result<Vec<Vec<String>>, String> {
        // Another connection of the pool: the statement keeps its own.
        let db = self.db.clone();
        let renew: Document = serde_json::from_str(renew).map_err(|error| error.to_string())?;
        let beat = async move {
            loop {
                tokio::time::sleep(every).await;
                // A renewal that fails is seen by the check before the next write.
                let _ = db.run_command(renew.clone()).await;
            }
        };
        v2_migrate::beside(self.rows(statement, &[]), beat).await
    }

    async fn pause(&mut self, time: Duration) {
        tokio::time::sleep(time).await;
    }
}
