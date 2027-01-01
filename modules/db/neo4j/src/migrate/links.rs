//! The relationships of `Ref` fields against the models, beside the migrations. A
//! field that became a `Ref` has none for its old rows, and a removed or renamed
//! one keeps them. Both follow from the models and the properties, so nothing is
//! stored: a second run finds nothing to do. Missing ones are made in blocks; old
//! ones are removed only with `--approve`, as a step that loses data is.

use std::future::Future;

use v2_db::model::Catalog;
use v2_migrate::{Action, DONE, Error, Sql, WAITS, Words, digest_parts};

use crate::cypher::link::rule_word;
use crate::cypher::names::{quote, rel_of};

/// The most relationships of one transaction.
const BLOCK: u32 = 1_000;
/// The most rows without a target that are named.
const NAMED_ROWS: u32 = 10;

/// One `Ref` field. Every name is a plain one: the catalog was checked.
struct Ref {
    label: String,
    key: String,
    field: String,
    target: String,
    target_key: String,
    rule: &'static str,
    /// The tenant fields of the row and of the target, when both have one.
    tenant: Option<(String, String)>,
}

fn refs(catalog: &Catalog) -> Vec<Ref> {
    let mut out = Vec::new();
    for model in &catalog.models {
        for field in &model.fields {
            let Some(reference) = field.refers else { continue };
            let Some(target) = catalog.models.get(usize::from(reference.model.0)) else { continue };
            let tenant = model.tenant.zip(target.tenant);
            out.push(Ref {
                label: model.table.to_string(),
                key: model.field(model.key).name.to_string(),
                field: field.name.to_string(),
                target: target.table.to_string(),
                target_key: target.field(target.key).name.to_string(),
                rule: rule_word(reference.on_delete),
                tenant: tenant.map(|(own, of)| (model.field(own).name.to_string(), target.field(of).name.to_string())),
            });
        }
    }
    out
}

impl Ref {
    /// The rows that hold a value and have no relationship.
    fn without(&self) -> String {
        format!(
            "MATCH (n:{}) WHERE n.{} IS NOT NULL AND NOT (n)-[:{}]->(:{})",
            quote(&self.label),
            quote(&self.field),
            quote(&rel_of(&self.field)),
            quote(&self.target)
        )
    }

    /// `t` is the target that the value of `n` names.
    fn names(&self) -> String {
        let mut out = format!("t.{} = n.{}", quote(&self.target_key), quote(&self.field));
        if let Some((own, of)) = &self.tenant {
            out.push_str(&format!(" AND t.{} = n.{}", quote(of), quote(own)));
        }
        out
    }

    fn missing(&self) -> String {
        format!(
            "{} AND EXISTS {{ MATCH (t:{}) WHERE {} }} RETURN toString(count(n)) AS c0",
            self.without(),
            quote(&self.target),
            self.names()
        )
    }

    /// One block. The write lock on the row, then a second look: a write of the app
    /// that made the relationship meanwhile is seen.
    fn make(&self) -> String {
        let (target, rel, names) = (quote(&self.target), quote(&rel_of(&self.field)), self.names());
        format!(
            "{} MATCH (t:{target}) WHERE {names} WITH n, t LIMIT {BLOCK} \
             SET n.vector2_lock = true REMOVE n.vector2_lock \
             WITH n, t WHERE NOT (n)-[:{rel}]->(:{target}) AND {names} \
             CREATE (n)-[:{rel} {{field: '{}', on_delete: '{}'}}]->(t) \
             RETURN toString(count(*)) AS c0",
            self.without(),
            self.field,
            self.rule
        )
    }

    fn pointing_nowhere(&self) -> (String, String) {
        let base = format!(
            "{} AND NOT EXISTS {{ MATCH (t:{}) WHERE {} }}",
            self.without(),
            quote(&self.target),
            self.names()
        );
        let count = format!("{base} RETURN toString(count(n)) AS c0");
        let rows = format!(
            "{base} RETURN toString(n.{}) AS c0, toString(n.{}) AS c1 LIMIT {NAMED_ROWS}",
            quote(&self.key),
            quote(&self.field)
        );
        (count, rows)
    }
}

/// Relationships that Vector2API made from rows of one model and that no `Ref`
/// field of it makes now.
struct Old {
    label: String,
    field: String,
    target: String,
    count: String,
}

/// The relationships of `label` that no model makes.
fn old_of(label: &str, refs: &[Ref]) -> String {
    let kept: Vec<String> = refs
        .iter()
        .filter(|one| one.label == label)
        .map(|one| format!("'{}>{}'", one.field, one.target))
        .collect();
    format!(
        "MATCH (n:{})-[r]->(m) WHERE r.field IS NOT NULL AND r.on_delete IS NOT NULL \
         AND NOT (r.field + '>' + labels(m)[0]) IN [{}]",
        quote(label),
        kept.join(", ")
    )
}

async fn rows<S: Sql>(sql: &mut S, statement: &str) -> Result<Vec<Vec<String>>, Error> {
    sql.rows(statement, &[]).await.map_err(Error::Database)
}

fn first(rows: Vec<Vec<String>>) -> String {
    rows.into_iter().next().and_then(|row| row.into_iter().next()).unwrap_or_else(|| "0".into())
}

async fn old<S: Sql>(sql: &mut S, catalog: &Catalog, refs: &[Ref]) -> Result<Vec<Old>, Error> {
    let mut out = Vec::new();
    for model in &catalog.models {
        let statement = format!(
            "{} RETURN r.field AS c0, labels(m)[0] AS c1, toString(count(r)) AS c2",
            old_of(&model.table, refs)
        );
        for row in rows(sql, &statement).await? {
            let [field, target, count] = <[String; 3]>::try_from(row)
                .map_err(|_| Error::Database("a relationship row has an unexpected shape".into()))?;
            out.push(Old { label: model.table.to_string(), field, target, count });
        }
    }
    Ok(out)
}

/// What `--approve` names to remove these. Not the counts: rows come and go.
fn digest(old: &[Old]) -> String {
    let mut parts = vec!["relationships"];
    for one in old {
        parts.extend([one.label.as_str(), one.field.as_str(), one.target.as_str()]);
    }
    digest_parts(&parts)
}

async fn make<S: Sql>(sql: &mut S, refs: &[Ref], text: &mut String) -> Result<(), Error> {
    for one in refs {
        let mut made = 0_u64;
        loop {
            let block: u64 = first(rows(sql, &one.make()).await?).parse().unwrap_or(0);
            made += block;
            if block == 0 {
                break;
            }
        }
        if made > 0 {
            text.push_str(&format!("\nMade {made} relationship(s) of {}.{}", one.label, one.field));
        }
    }
    Ok(())
}

async fn plan<S: Sql>(sql: &mut S, refs: &[Ref], text: &mut String) -> Result<(), Error> {
    for one in refs {
        let count = first(rows(sql, &one.missing()).await?);
        if count != "0" {
            text.push_str(&format!("\nmigrate makes {count} missing relationship(s) of {}.{}", one.label, one.field));
        }
    }
    Ok(())
}

async fn nowhere<S: Sql>(sql: &mut S, refs: &[Ref], text: &mut String) -> Result<(), Error> {
    for one in refs {
        let (count, named) = one.pointing_nowhere();
        let count = first(rows(sql, &count).await?);
        if count == "0" {
            continue;
        }
        let named: Vec<String> = rows(sql, &named).await?.iter().map(|row| row.join(" -> ")).collect();
        text.push_str(&format!(
            "\n{count} row(s) of {} have a {} that names no {}; they stay as they are. \
             {} -> {}, up to {NAMED_ROWS}: {}",
            one.label,
            one.field,
            one.target,
            one.key,
            one.field,
            named.join(", ")
        ));
    }
    Ok(())
}

/// Runs the migration command `run` with the words it is given, and brings the
/// relationships up to the models after `migrate` and `apply`.
pub(super) async fn command<S, F, Fut>(
    sql: &mut S,
    catalog: &Catalog,
    parsed: &Words,
    mut words: Vec<String>,
    at: &str,
    run: F,
) -> Result<(i64, String), Error>
where
    S: Sql,
    F: FnOnce(S, Vec<String>) -> Fut,
    S: Clone,
    Fut: Future<Output = Result<(i64, String), Error>>,
{
    if !matches!(parsed.action, Action::Migrate | Action::Apply) {
        return run(sql.clone(), words).await;
    }
    let refs = refs(catalog);
    let old = old(sql, catalog, &refs).await?;
    let digest = digest(&old);
    let approved = !old.is_empty() && !parsed.plan && parsed.approve.as_deref() == Some(digest.as_str());
    if approved {
        // The yes is for the relationships: the migrations do not know it.
        let place = words.iter().position(|word| word.starts_with("--approve"));
        if let Some(place) = place {
            let inline = words.remove(place).contains('=');
            if !inline && place < words.len() {
                words.remove(place);
            }
        }
    }
    let (mut code, mut text) = run(sql.clone(), words).await?;
    if parsed.plan {
        plan(sql, &refs, &mut text).await?;
    } else if code == DONE {
        make(sql, &refs, &mut text).await?;
    } else {
        return Ok((code, text));
    }
    nowhere(sql, &refs, &mut text).await?;
    if approved {
        for one in &old {
            let statement = format!(
                "{} AND r.field = '{}' AND labels(m)[0] = '{}' WITH r LIMIT {BLOCK} DELETE r \
                 RETURN toString(count(*)) AS c0",
                old_of(&one.label, &refs),
                one.field.replace('\'', ""),
                one.target.replace('\'', "")
            );
            while first(rows(sql, &statement).await?) != "0" {}
            text.push_str(&format!("\nRemoved the relationships of {}.{} to {}", one.label, one.field, one.target));
        }
    } else if !old.is_empty() {
        for one in &old {
            text.push_str(&format!(
                "\n[destructive] {} relationship(s) of {}.{} to {}, which no model has: a remove of such a {} fails",
                one.count, one.label, one.field, one.target, one.target
            ));
        }
        text.push_str(&format!("\nNot removed. To remove them:\n  vector2 migrate --approve {digest} {at}"));
        code = WAITS;
    }
    Ok((code, text))
}

#[cfg(test)]
#[path = "links_tests.rs"]
mod tests;
