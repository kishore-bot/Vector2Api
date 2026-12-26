//! The `db` command of Neo4j. `create` makes the missing unique rules and indexes
//! and never changes one that exists; it says which differ from the models. `dev`
//! is the same, and runs before each start of `vector2 dev`. `status` only shows.
//! `migrate` (`vector2 migrate`) is `create` and also says what was not looked at,
//! as `start --migrate` (`vector2 run --migrate`). Migration files are for PostgreSQL only.

use std::time::Duration;

use neo4rs::{Graph, Query, Row};
use v2_db::backend::CommandError;
use v2_db::model::Catalog;

use crate::cypher::schema::{Rule, RuleKind, wanted};
use crate::server::connect::graph;
use crate::server::settings::Settings;

/// An index of a large table takes long to fill.
const LONG: Duration = Duration::from_secs(60 * 60);

pub(crate) const CONSTRAINTS: &str = "SHOW CONSTRAINTS YIELD name, type, labelsOrTypes, properties \
     RETURN name AS c0, type AS c1, labelsOrTypes AS c2, properties AS c3";
const INDEXES: &str = "SHOW INDEXES YIELD name, type, labelsOrTypes, properties \
     RETURN name AS c0, type AS c1, labelsOrTypes AS c2, properties AS c3";

/// What the command was asked to do: true to make what is missing.
fn makes(words: &[String]) -> Result<bool, CommandError> {
    match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["create" | "dev" | "migrate"] | ["start", "--migrate"] => Ok(true),
        ["status"] | ["migrate", "--plan"] => Ok(false),
        ["generate" | "apply" | "migrate" | "rollback" | "inspect", ..] => Err(CommandError::shown(
            "Neo4j has no migration files yet, so --approve, --rename and the words of a plan are only \
             for PostgreSQL. Neo4j takes: vector2 migrate, vector2 db create, status, dev",
        )),
        _ => Err(CommandError::shown("usage: vector2 db create | vector2 db status | vector2 db dev")),
    }
}

/// Runs one `db` command for an entry. The exit code is 1 when `create` or `dev`
/// finds a rule or an index that differs from its model.
pub(crate) async fn run(
    settings: &Settings,
    catalog: &Catalog,
    words: &[String],
) -> Result<(i64, String), CommandError> {
    let make = makes(words)?;
    let rules = wanted(catalog).map_err(CommandError::shown)?;
    // A client of its own: the pool of the requests belongs to another runtime.
    let graph = graph(settings, 2, LONG).map_err(CommandError::shown)?;
    let existing = existing(&graph).await?;
    let mut lines = Vec::new();
    let mut differs = false;
    let mut made = false;
    for rule in &rules {
        let about = format!("{} on {} ({})", rule.name, rule.label, rule.properties.join(", "));
        match find(&existing, rule) {
            Found::Same => lines.push(format!("there: {about}")),
            Found::Other => {
                differs = true;
                lines.push(format!("differs: {about}; drop it in Neo4j, then run vector2 db create"));
            }
            Found::Missing if make => {
                graph.run(Query::new(rule.statement())).await.map_err(|error| CommandError {
                    shown: format!(
                        "cannot make {about}; the data may hold the same value twice. The log says why"
                    ),
                    detail: Some(error.to_string()),
                })?;
                made = true;
                lines.push(format!("made: {about}"));
            }
            Found::Missing => lines.push(format!("missing: {about}")),
        }
    }
    if made {
        graph.run(Query::new("CALL db.awaitIndexes()".to_owned())).await.map_err(unreachable_server)?;
    }
    if make && words.first().is_some_and(|word| word == "migrate" || word == "start") {
        lines.push("not looked at: the properties of nodes and links, which need no change here".into());
    }
    Ok((i64::from(make && differs), lines.join("\n") + "\n"))
}

/// A unique rule or an index as the server has it.
struct Existing {
    rule: Rule,
}

async fn existing(graph: &Graph) -> Result<Vec<Existing>, CommandError> {
    let mut out = Vec::new();
    for (statement, constraints) in [(CONSTRAINTS, true), (INDEXES, false)] {
        let mut stream = graph.execute(Query::new(statement.to_owned())).await.map_err(unreachable_server)?;
        while let Some(row) = stream.next().await.map_err(unreachable_server)? {
            if let Some(rule) = read(&row, constraints) {
                out.push(Existing { rule });
            }
        }
    }
    Ok(out)
}

/// One row of `SHOW`. Rules of other kinds and relationship rules are left out.
pub(crate) fn read(row: &Row, constraints: bool) -> Option<Rule> {
    let name = row.get::<String>("c0").ok()?;
    let kind = row.get::<String>("c1").ok()?;
    let kind = match (constraints, kind.as_str()) {
        (true, kind) if kind.ends_with("UNIQUENESS") => RuleKind::Unique,
        (false, "RANGE") => RuleKind::Index,
        (false, "FULLTEXT") => RuleKind::Search,
        _ => return None,
    };
    let label = row.get::<Vec<String>>("c2").ok()?.into_iter().next()?;
    let properties = row.get::<Vec<String>>("c3").ok()?;
    Some(Rule { kind, name, label, properties })
}

enum Found {
    Same,
    Other,
    Missing,
}

/// A rule of the same shape under another name counts. A unique rule also makes
/// an index of its name, so only rules of the same kind are compared by name.
fn find(existing: &[Existing], want: &Rule) -> Found {
    let shape = |have: &Rule| {
        have.kind == want.kind && have.label == want.label && have.properties == want.properties
    };
    if existing.iter().any(|have| shape(&have.rule)) {
        Found::Same
    } else if existing.iter().any(|have| have.rule.name == want.name) {
        Found::Other
    } else {
        Found::Missing
    }
}

fn unreachable_server(error: neo4rs::Error) -> CommandError {
    CommandError {
        shown: "Neo4j cannot be reached or refused the command; check host, port, user, password and TLS".into(),
        detail: Some(error.to_string()),
    }
}
