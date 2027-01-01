//! MongoDB: the statements are database commands as JSON, with their keys in
//! order. The driver answers a list of indexes as rows `[name, fields, unique,
//! partial, text field]`, where `fields` is `a:1,b:1`. An index is built beside
//! the traffic since MongoDB 4.2
//! (<https://www.mongodb.com/docs/manual/core/index-creation/>).

use std::collections::BTreeSet;

use crate::aside::SIDE;
use crate::database::Database;
use crate::error::Error;
use crate::indexed::{Indexed, LEASE_MILLIS, Store, token};
use crate::snapshot::{NAMED, Snapshot, Table};
use crate::sql::Sql;
use crate::state::exec;
use crate::step::{Breaks, Loss, Risk, Step};

const HISTORY: &str = "vector2_migrations";
const RUNNING: &str = "vector2_migration_running";
const LOCK: &str = "vector2_migration_lock";
/// Read by the driver as `[table, name]`.
const KEPT: &str = "vector2_kept";

/// One entry of a snapshot: its fields (`a:1,b:1`, or `name:text`) and its text,
/// and whether it is a unique rule.
#[must_use]
pub fn index_entry(name: &str, fields: &str, unique: bool, partial: &str, words: bool) -> (bool, String, String) {
    let kind = match () {
        () if words => "WORDS".to_owned(),
        () if unique && !partial.is_empty() => format!("UNIQUE PARTIAL {partial}"),
        () if unique => "UNIQUE".to_owned(),
        () => "INDEX".to_owned(),
    };
    (unique, fields.to_owned(), format!("{kind}{NAMED}{name}"))
}

/// The migrations of MongoDB. `wanted` is what the models need, made with [`index_entry`].
#[must_use]
pub fn mongo(wanted: Snapshot) -> impl Database {
    Indexed(Mongo { wanted, token: token() })
}

struct Mongo {
    wanted: Snapshot,
    /// Of this run: its lock carries it.
    token: String,
}

/// A text as JSON.
fn quoted(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// `{"a":1,"b":1}` of `a:1,b:1`, in this order.
fn keys(fields: &str) -> String {
    let one = |part: &str| {
        let (field, way) = part.split_once(':').unwrap_or((part, "1"));
        let way = if way == "text" { quoted(way) } else { way.to_owned() };
        format!("{}:{way}", quoted(field))
    };
    format!("{{{}}}", fields.split(',').map(one).collect::<Vec<_>>().join(","))
}

fn name_of(text: &str) -> &str {
    text.split(NAMED).nth(1).unwrap_or_default()
}

impl Store for Mongo {
    fn wanted(&self) -> &Snapshot {
        &self.wanted
    }

    fn history(&self) -> String {
        format!("{{\"find\":\"{HISTORY}\",\"sort\":{{\"_id\":1}},\"batchSize\":1001}}")
    }

    async fn try_lock<S: Sql>(&self, sql: &mut S) -> Result<bool, Error> {
        // First the lock of a migration that died. `$expr` is not allowed in the query
        // of an upsert, so that is a command of its own.
        let expired = format!(
            "{{\"delete\":\"{LOCK}\",\"deletes\":[{{\"q\":{{\"_id\":\"migrate\",\"$expr\":{{\"$lt\":[\"$until\",\
             \"$$NOW\"]}}}},\"limit\":1}}]}}"
        );
        exec(sql, &expired, &[]).await?;
        // A lock that is held has `until`, so nothing matches, and the upsert meets
        // its `_id`, which is refused.
        let command = format!(
            "{{\"update\":\"{LOCK}\",\"updates\":[{{\"q\":{{\"_id\":\"migrate\",\"until\":{{\"$exists\":false}}}},\
             \"u\":[{{\"$set\":{{\"token\":\"{}\",\"until\":{{\"$add\":[\"$$NOW\",{LEASE_MILLIS}]}}}}}}],\"upsert\":true}}]}}",
            self.token
        );
        match sql.rows(&command, &[]).await {
            Ok(_) => Ok(true),
            Err(error) if self.is_double(&error) => Ok(false),
            Err(error) => Err(Error::Database(error)),
        }
    }

    fn renew(&self) -> String {
        format!(
            "{{\"findAndModify\":\"{LOCK}\",\"query\":{{\"_id\":\"migrate\",\"token\":\"{}\"}},\"update\":[{{\"$set\":\
             {{\"until\":{{\"$add\":[\"$$NOW\",{LEASE_MILLIS}]}}}}}}]}}",
            self.token
        )
    }

    fn unlock(&self) -> String {
        format!(
            "{{\"delete\":\"{LOCK}\",\"deletes\":[{{\"q\":{{\"_id\":\"migrate\",\"token\":\"{}\"}},\"limit\":1}}]}}",
            self.token
        )
    }

    fn record(&self, version: u32, checksum: &str) -> String {
        format!(
            "{{\"update\":\"{HISTORY}\",\"updates\":[{{\"q\":{{\"_id\":{version}}},\"u\":{{\"checksum\":{}}},\
             \"upsert\":true}}]}}",
            quoted(checksum)
        )
    }

    fn forget(&self, version: u32) -> String {
        format!("{{\"delete\":\"{HISTORY}\",\"deletes\":[{{\"q\":{{\"_id\":{version}}},\"limit\":1}}]}}")
    }

    fn mark(&self, version: u32) -> String {
        format!(
            "{{\"update\":\"{RUNNING}\",\"updates\":[{{\"q\":{{\"_id\":{version}}},\"u\":{{\"_id\":{version}}},\
             \"upsert\":true}}]}}"
        )
    }

    fn unmark(&self, version: u32) -> String {
        format!("{{\"delete\":\"{RUNNING}\",\"deletes\":[{{\"q\":{{\"_id\":{version}}},\"limit\":1}}]}}")
    }

    fn marked(&self) -> String {
        // The driver answers `true` when a mark has a higher number than the history.
        format!("{{\"vector2Marked\":\"{RUNNING}\",\"history\":\"{HISTORY}\"}}")
    }

    async fn live<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> Result<Snapshot, Error> {
        let mut out = Snapshot::new();
        for name in names {
            let list = format!(
                "{{\"listCollections\":1,\"filter\":{{\"name\":{}}},\"nameOnly\":true}}",
                quoted(name)
            );
            if exec(sql, &list, &[]).await?.is_empty() {
                continue;
            }
            let mut table = Table::default();
            let indexes = format!("{{\"listIndexes\":{}}}", quoted(name));
            for row in exec(sql, &indexes, &[]).await? {
                let [index, fields, unique, partial, words] = <[String; 5]>::try_from(row)
                    .map_err(|_| Error::Database("an index row has an unexpected shape".into()))?;
                // The index of `_id` is MongoDB's own.
                if fields == "_id:1" {
                    continue;
                }
                let fields = if words.is_empty() { fields } else { format!("{words}:text") };
                let (unique, fields, text) =
                    index_entry(&index, &fields, unique == "true", &partial, !words.is_empty());
                if unique { &mut table.rules } else { &mut table.indexes }.insert(fields, text);
            }
            out.insert(name.clone(), table);
        }
        Ok(out)
    }

    fn read_kept(&self) -> String {
        format!("{{\"find\":\"{KEPT}\",\"batchSize\":10001}}")
    }

    fn write_kept(&self, table: &str, name: &str) -> (String, Vec<String>) {
        let (table, name) = (quoted(table), quoted(name));
        let row = format!("{{\"table\":{table},\"name\":{name}}}");
        let command = format!("{{\"update\":\"{KEPT}\",\"updates\":[{{\"q\":{row},\"u\":{row},\"upsert\":true}}]}}");
        (command, Vec::new())
    }

    fn new_table(&self, table: &str) -> Option<Step> {
        let statement = format!("{{\"create\":{}}}", quoted(table));
        Some(Step::new(statement, Risk::Safe, "create collection"))
    }

    fn gone(&self, table: &str, _spec: &Table) -> Vec<Step> {
        let statement = format!("{{\"drop\":{}}}", quoted(table));
        let step = Step::new(statement, Risk::Destructive, "deletes the collection with all documents");
        vec![step.breaking(Breaks::DropTable(table.to_owned())).lossy(Loss::Table(table.to_owned()))]
    }

    fn make(&self, table: &str, fields: &str, text: &str) -> String {
        let mut index = format!("\"key\":{},\"name\":{}", keys(fields), quoted(name_of(text)));
        if text.starts_with("UNIQUE") {
            index.push_str(",\"unique\":true");
        }
        if let Some(rest) = text.strip_prefix("UNIQUE PARTIAL ") {
            index.push_str(&format!(",\"partialFilterExpression\":{}", rest.split(NAMED).next().unwrap_or("{}")));
        }
        if text.starts_with("WORDS") {
            index.push_str(",\"default_language\":\"none\",\"language_override\":\"vector2_language\"");
        }
        format!("{{\"createIndexes\":{},\"indexes\":[{{{index}}}]}}", quoted(table))
    }

    fn remove(&self, table: &str, fields: &str, text: &str) -> String {
        // By its fields, whatever the server called it; a text index only by name.
        let index = if text.starts_with("WORDS") { quoted(name_of(text)) } else { keys(fields) };
        format!("{{\"dropIndexes\":{},\"index\":{index}}}", quoted(table))
    }

    fn find_double(&self, table: &str, fields: &str) -> String {
        let group = fields
            .split(',')
            .map(|part| part.split(':').next().unwrap_or(part))
            .map(|field| format!("{field}: \"${field}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "db.{table}.aggregate([{{$group: {{_id: {{{group}}}, n: {{$sum: 1}}}}}}, {{$match: {{n: {{$gt: 1}}}}}}])"
        )
    }

    fn is_double(&self, error: &str) -> bool {
        error.contains("E11000") || error.contains("DuplicateKey")
    }

    fn present(&self, table: &str) -> Option<String> {
        Some(format!("{{\"listCollections\":1,\"filter\":{{\"name\":{}}},\"nameOnly\":true}}", quoted(table)))
    }

    fn sides(&self) -> Option<String> {
        let filter = format!("{{\"name\":{{\"$regex\":\"^{SIDE}\"}}}}");
        Some(format!("{{\"listCollections\":1,\"filter\":{filter},\"nameOnly\":true}}"))
    }

    fn rename(&self, from: &str, to: &str) -> Option<String> {
        // A word of the driver: the command of MongoDB needs the name of the database.
        Some(format!("{{\"vector2Rename\":{},\"to\":{}}}", quoted(from), quoted(to)))
    }

    async fn occupied<S: Sql>(&self, sql: &mut S, table: &str) -> Result<bool, Error> {
        let command = format!("{{\"find\":{},\"limit\":1,\"singleBatch\":true}}", quoted(table));
        Ok(!exec(sql, &command, &[]).await?.is_empty())
    }
}
