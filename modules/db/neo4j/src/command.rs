//! `vector2 db create` of Neo4j: the missing unique rules and indexes. It never
//! changes one that exists. Changes are the work of the migrations (`migrate`).

use neo4rs::{Graph, Query, Row};
use v2_db::backend::CommandError;

use crate::cypher::schema::{Rule, RuleKind};

pub(crate) const CONSTRAINTS: &str = "SHOW CONSTRAINTS YIELD name, type, labelsOrTypes, properties \
     RETURN name AS c0, type AS c1, labelsOrTypes AS c2, properties AS c3";
const INDEXES: &str = "SHOW INDEXES YIELD name, type, labelsOrTypes, properties \
     RETURN name AS c0, type AS c1, labelsOrTypes AS c2, properties AS c3";

/// `vector2 db create`: the missing unique rules and indexes, for a database
/// without migration files. The exit code is 1 when one differs from its model.
pub(crate) async fn create(graph: &Graph, rules: &[Rule]) -> Result<(i64, String), CommandError> {
    let existing = existing(graph).await?;
    let mut lines = Vec::new();
    let mut differs = false;
    let mut made = false;
    for rule in rules {
        let about = format!("{} on {} ({})", rule.name, rule.label, rule.properties.join(", "));
        match find(&existing, rule) {
            Found::Same => lines.push(format!("there: {about}")),
            Found::Other => {
                differs = true;
                lines.push(format!("differs: {about}; drop it in Neo4j, then run vector2 db create"));
            }
            Found::Missing => {
                graph.run(Query::new(rule.statement())).await.map_err(|error| {
                    let text = format!("{error:?}");
                    // The text of a double value has the value itself: not for the log.
                    let double = text.contains("Constraint") || text.contains("IndexEntryConflict");
                    CommandError {
                        shown: format!("cannot make {about}; the data may hold the same value twice"),
                        detail: (!double).then_some(text),
                    }
                })?;
                made = true;
                lines.push(format!("made: {about}"));
            }
        }
    }
    if made {
        graph.run(Query::new("CALL db.awaitIndexes()".to_owned())).await.map_err(unreachable_server)?;
    }
    Ok((i64::from(differs), lines.join("\n") + "\n"))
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
