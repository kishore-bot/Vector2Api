//! Neo4j: unique rules and indexes by Cypher. The driver binds `args` as `$p1`,
//! `$p2`, answers the columns `c0`, `c1`, ... and joins a list with commas.
//! Constraints and indexes are filled beside the traffic
//! (<https://neo4j.com/docs/cypher-manual/current/indexes/>).

use std::collections::BTreeSet;

use crate::database::Database;
use crate::error::Error;
use crate::indexed::{Indexed, LEASE_MILLIS, Store, token};
use crate::snapshot::{NAMED, Snapshot, Table};
use crate::sql::Sql;
use crate::state::exec;
use crate::step::{Risk, Step};

// Filtered in the query: the built-in `LOOKUP` indexes have no label and no property.
const CONSTRAINTS: &str = "SHOW CONSTRAINTS YIELD name, type, labelsOrTypes, properties \
     WHERE type ENDS WITH 'UNIQUENESS' \
     RETURN name AS c0, type AS c1, labelsOrTypes AS c2, properties AS c3";
const INDEXES: &str = "SHOW INDEXES YIELD name, type, labelsOrTypes, properties \
     WHERE type IN ['RANGE', 'FULLTEXT'] \
     RETURN name AS c0, type AS c1, labelsOrTypes AS c2, properties AS c3";
const LOCK_RULE: &str = "CREATE CONSTRAINT vector2_migration_lock IF NOT EXISTS \
     FOR (l:Vector2MigrationLock) REQUIRE l.name IS UNIQUE";
/// The node of the lock. The first `SET` of a statement takes its write lock before it is read.
const NODE: &str = "(l:Vector2MigrationLock {name: 'migrate'})";

/// One entry of a snapshot: whether it is a unique rule, its fields with the kind
/// (`unique:a,b`) and its text with the name. `kind` is `UNIQUE`, `INDEX` or `SEARCH`.
#[must_use]
pub fn rule_entry(kind: &str, name: &str, properties: &[String]) -> (bool, String, String) {
    let fields = format!("{}:{}", kind.to_ascii_lowercase(), properties.join(","));
    (kind == "UNIQUE", fields, format!("{kind}{NAMED}{name}"))
}

/// The migrations of Neo4j. `wanted` is what the models need, made with [`rule_entry`].
#[must_use]
pub fn neo4j(wanted: Snapshot) -> impl Database {
    Indexed(Neo4j { wanted, token: token() })
}

struct Neo4j {
    wanted: Snapshot,
    /// Of this run: its lock carries it.
    token: String,
}

/// A label, name or property as Cypher takes it.
fn quoted(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

fn name_of(text: &str) -> &str {
    text.split(NAMED).nth(1).unwrap_or_default()
}

fn properties(fields: &str) -> Vec<String> {
    let list = fields.split_once(':').map_or(fields, |(_, list)| list);
    list.split(',').map(str::to_owned).collect()
}

impl Store for Neo4j {
    fn wanted(&self) -> &Snapshot {
        &self.wanted
    }

    fn history(&self) -> String {
        "MATCH (m:Vector2Migration) RETURN toString(m.version) AS c0, m.checksum AS c1 ORDER BY m.version LIMIT 1001"
            .into()
    }

    async fn try_lock<S: Sql>(&self, sql: &mut S) -> Result<bool, Error> {
        exec(sql, LOCK_RULE, &[]).await?;
        // The token is hexadecimal, so it holds no quote.
        let take = format!(
            "MERGE {NODE} SET l.seen = timestamp() WITH l WHERE l.until IS NULL OR l.until < timestamp() \
             SET l.token = '{}', l.until = timestamp() + {LEASE_MILLIS} RETURN 'true' AS c0",
            self.token
        );
        Ok(!exec(sql, &take, &[]).await?.is_empty())
    }

    fn renew(&self) -> String {
        format!(
            "MATCH {NODE} SET l.seen = timestamp() WITH l WHERE l.token = '{}' \
             SET l.until = timestamp() + {LEASE_MILLIS} RETURN 'true' AS c0",
            self.token
        )
    }

    fn unlock(&self) -> String {
        format!("MATCH {NODE} WHERE l.token = '{}' REMOVE l.until, l.token", self.token)
    }

    fn record(&self, version: u32, checksum: &str) -> String {
        // The checksum is hexadecimal, so it holds no quote.
        format!("MERGE (m:Vector2Migration {{version: {version}}}) SET m.checksum = '{checksum}'")
    }

    fn forget(&self, version: u32) -> String {
        format!("MATCH (m:Vector2Migration {{version: {version}}}) DELETE m")
    }

    fn mark(&self, version: u32) -> String {
        format!("MERGE (:Vector2MigrationRunning {{version: {version}}})")
    }

    fn unmark(&self, version: u32) -> String {
        format!("MATCH (r:Vector2MigrationRunning {{version: {version}}}) DELETE r")
    }

    fn marked(&self) -> String {
        "OPTIONAL MATCH (m:Vector2Migration) WITH coalesce(max(m.version), 0) AS done \
         OPTIONAL MATCH (r:Vector2MigrationRunning) WHERE r.version > done \
         RETURN toString(count(r) > 0) AS c0"
            .into()
    }

    async fn live<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> Result<Snapshot, Error> {
        let mut out = Snapshot::new();
        let mut ruled = BTreeSet::new();
        for (statement, constraints) in [(CONSTRAINTS, true), (INDEXES, false)] {
            for row in exec(sql, statement, &[]).await? {
                // A row with a null has fewer cells: it is of no label, so not ours.
                let Ok([name, kind, label, list]) = <[String; 4]>::try_from(row) else {
                    continue;
                };
                let kind = match (constraints, kind.as_str()) {
                    (true, kind) if kind.ends_with("UNIQUENESS") => "UNIQUE",
                    (false, "RANGE") => "INDEX",
                    (false, "FULLTEXT") => "SEARCH",
                    _ => continue,
                };
                if constraints {
                    ruled.insert(name.clone());
                } else if ruled.contains(&name) {
                    // A unique rule has an index of its own name.
                    continue;
                }
                if !names.contains(&label) {
                    continue;
                }
                let list: Vec<String> = list.split(',').map(str::to_owned).collect();
                let (unique, fields, text) = rule_entry(kind, &name, &list);
                let table = out.entry(label).or_default();
                if unique { &mut table.rules } else { &mut table.indexes }.insert(fields, text);
            }
        }
        Ok(out)
    }

    fn read_kept(&self) -> String {
        "MATCH (k:Vector2Kept) RETURN k.table AS c0, k.name AS c1 ORDER BY c0, c1 LIMIT 10001".into()
    }

    fn write_kept(&self, table: &str, name: &str) -> (String, Vec<String>) {
        ("MERGE (:Vector2Kept {table: $p1, name: $p2})".into(), vec![table.to_owned(), name.to_owned()])
    }

    fn new_table(&self, _table: &str) -> Option<Step> {
        None
    }

    fn gone(&self, table: &str, spec: &Table) -> Vec<Step> {
        // The nodes and their links stay: only what speeds up and checks them goes.
        spec.rules
            .iter()
            .chain(&spec.indexes)
            .map(|(fields, text)| {
                Step::new(self.remove(table, fields, text), Risk::Review, "remove a rule or an index, nodes stay")
            })
            .collect()
    }

    fn make(&self, table: &str, fields: &str, text: &str) -> String {
        let (name, label) = (quoted(name_of(text)), quoted(table));
        let list = properties(fields).iter().map(|one| format!("n.{}", quoted(one))).collect::<Vec<_>>().join(", ");
        if text.starts_with("UNIQUE") {
            format!("CREATE CONSTRAINT {name} IF NOT EXISTS FOR (n:{label}) REQUIRE ({list}) IS UNIQUE")
        } else if text.starts_with("SEARCH") {
            format!("CREATE FULLTEXT INDEX {name} IF NOT EXISTS FOR (n:{label}) ON EACH [{list}]")
        } else {
            format!("CREATE INDEX {name} IF NOT EXISTS FOR (n:{label}) ON ({list})")
        }
    }

    fn remove(&self, _table: &str, _fields: &str, text: &str) -> String {
        let what = if text.starts_with("UNIQUE") { "CONSTRAINT" } else { "INDEX" };
        format!("DROP {what} {} IF EXISTS", quoted(name_of(text)))
    }

    fn find_double(&self, table: &str, fields: &str) -> String {
        let list = properties(fields)
            .iter()
            .map(|one| format!("n.{} AS {}", quoted(one), quoted(one)))
            .collect::<Vec<_>>()
            .join(", ");
        format!("MATCH (n:{}) WITH {list}, count(*) AS many WHERE many > 1 RETURN *", quoted(table))
    }

    fn is_double(&self, error: &str) -> bool {
        error.contains("ConstraintValidationFailed") || error.contains("IndexEntryConflict")
            || error.contains("ConstraintCreationFailed")
    }

    fn ready(&self) -> Option<String> {
        Some("CALL db.awaitIndexes(3600)".into())
    }

    async fn occupied<S: Sql>(&self, _sql: &mut S, _table: &str) -> Result<bool, Error> {
        // Removing a rule or an index deletes nothing.
        Ok(false)
    }
}
