//! Runs a delete as PostgreSQL does it: `restrict` refuses, `cascade` removes the
//! rows that refer, `set_null` empties their link. Every node is locked before
//! the rows that refer to it are read, so none can appear after the read.

use std::collections::{HashMap, HashSet};

use neo4rs::{BoltString, BoltType, Query, Row};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::OnDelete;

use crate::cypher::delete::{Delete, Label, empty_link};
use crate::cypher::read::lock_of;
use crate::run::rows::NeoRows;
use crate::server::tx::NeoTx;
use crate::value::encode::strings;

/// The rows that refer to the nodes `$ids`, with what their relationship says.
const INCOMING: &str = "MATCH (c)-[r]->(p) WHERE elementId(p) IN $ids \
     RETURN elementId(c) AS c0, labels(c)[0] AS c1, r.on_delete AS c2, r.field AS c3, \
     properties(c) AS c4, labels(p)[0] AS c5, properties(p) AS c6";

/// Every relationship of the removed nodes, then the nodes. Never `DETACH`: a
/// relationship that was not seen must stop the delete.
const REMOVE: [&str; 3] = [
    "MATCH ()-[r]->(n) WHERE elementId(n) IN $ids DELETE r",
    "MATCH (n)-[r]->() WHERE elementId(n) IN $ids DELETE r",
    "MATCH (n) WHERE elementId(n) IN $ids DELETE n",
];

/// The rows to remove and the links to empty.
struct Walk {
    all: Vec<String>,
    seen: HashSet<String>,
    empty: HashMap<(Box<str>, Box<str>), Vec<String>>,
}

pub(super) async fn delete(tx: &mut NeoTx, plan: &Delete, values: &[Datum]) -> Result<NeoRows, Fault> {
    let locked = super::ids(tx, &plan.lock, values).await?;
    if locked.is_empty() {
        return Ok(NeoRows::counted(0));
    }
    let rows = tx.rows(plan.recheck.query(values)?.param("ids", strings(&locked))).await?;
    let roots = rows.iter().map(|row| super::text(row, "c0")).collect::<Result<Vec<_>, _>>()?;
    let count = roots.len() as u64;
    if count == 0 {
        return Ok(NeoRows::counted(0));
    }
    let mut walk = Walk { all: roots.clone(), seen: roots.iter().cloned().collect(), empty: HashMap::new() };
    let mut level = roots;
    while !level.is_empty() {
        let rows = tx.rows(Query::new(INCOMING.to_owned()).param("ids", strings(&level))).await?;
        level = Vec::new();
        for row in &rows {
            visit(plan, row, &mut walk, &mut level)?;
        }
        if !level.is_empty() {
            let lock = format!(
                "MATCH (n) WHERE elementId(n) IN $ids WITH n ORDER BY elementId(n) ASC {}",
                lock_of("n")
            );
            tx.exec(Query::new(lock).param("ids", strings(&level))).await?;
        }
    }
    for ((label, field), children) in &walk.empty {
        let left: Vec<String> = children.iter().filter(|child| !walk.seen.contains(*child)).cloned().collect();
        if !left.is_empty() {
            tx.exec(Query::new(empty_link(label, field)).param("ids", strings(&left))).await?;
        }
    }
    let ids = strings(&walk.all);
    for statement in REMOVE {
        tx.exec(Query::new(statement.to_owned()).param("ids", ids.clone())).await?;
    }
    Ok(NeoRows::counted(count))
}

/// What happens to a row that refers to a removed one. The model of the running app
/// decides; `stored`, the word on the relationship, is from the day when it was made,
/// and says only that Vector2API made it.
fn rule_of(model: Option<&Label>, label: &str, field: &str, stored: &str) -> Result<OnDelete, Fault> {
    let link = model.and_then(|model| model.refs.iter().find(|(name, _)| **name == *field));
    if let Some((_, rule)) = link {
        return Ok(*rule);
    }
    // Nobody says now what may happen to the row, so nothing does.
    if stored == "restrict" {
        return Err(Fault::InUse { rule: label.into() });
    }
    Err(Fault::Broken(match model {
        Some(_) => format!("{label} has no link {field:?}, but a relationship names it"),
        None => format!(
            "a {label} row refers to this row, but no @db function of this database uses its model; \
             use it in one, so its rules are known"
        ),
    }))
}

/// One row that refers to a removed node.
fn visit(plan: &Delete, row: &Row, walk: &mut Walk, next: &mut Vec<String>) -> Result<(), Fault> {
    let child = super::text(row, "c0")?;
    let label = super::text(row, "c1")?;
    // A relationship without the rule was not made by Vector2API: nothing says what
    // may happen to it, so the row stays in use.
    let Ok(stored) = row.get::<String>("c2") else {
        return Err(Fault::InUse { rule: label });
    };
    let found = |name: &str| plan.labels.iter().find(|known| *known.table == *name);
    let field = row.get::<String>("c3").unwrap_or_default();
    let model = found(&label);
    let rule = rule_of(model, &label, &field, &stored)?;
    let (Some(model), true) = (model, rule != OnDelete::Restrict) else {
        return Err(Fault::InUse { rule: label });
    };
    let parent = super::text(row, "c5")?;
    same_tenant(row, model, found(&parent))?;
    if rule == OnDelete::SetNull {
        walk.empty.entry((model.table.clone(), field.into())).or_default().push(child);
    } else if walk.seen.insert(child.clone()) {
        walk.all.push(child.clone());
        next.push(child);
    }
    Ok(())
}

/// A link that crosses tenants is refused, as 1.0.0 refused it.
fn same_tenant(row: &Row, child: &Label, parent: Option<&Label>) -> Result<(), Fault> {
    let (Some(mine), Some(theirs)) = (&child.tenant, parent.and_then(|parent| parent.tenant.as_ref())) else {
        return Ok(());
    };
    let read = |column: &str, name: &str| -> Result<Option<BoltType>, Fault> {
        match row.get::<BoltType>(column) {
            Ok(BoltType::Map(mut map)) => Ok(map.value.remove(&BoltString::from(name))),
            _ => Err(Fault::Form("the properties of a node are not a map".into())),
        }
    };
    if read("c4", mine)? == read("c6", theirs)? {
        Ok(())
    } else {
        Err(Fault::Broken("a reference crosses tenants, so the delete is refused".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(rule: OnDelete) -> Label {
        Label { table: "task".into(), tenant: None, refs: vec![("project".into(), rule)] }
    }

    #[test]
    fn the_model_of_now_decides_and_not_the_word_of_an_old_relationship() {
        for rule in [OnDelete::Restrict, OnDelete::Cascade, OnDelete::SetNull] {
            for stored in ["restrict", "cascade", "set_null", "a word of tomorrow"] {
                assert_eq!(rule_of(Some(&task(rule)), "task", "project", stored).ok(), Some(rule), "{stored}");
            }
        }
    }

    #[test]
    fn a_link_that_no_model_has_deletes_nothing() {
        let known = task(OnDelete::Cascade);
        for model in [None, Some(&known)] {
            assert!(matches!(rule_of(model, "task", "old", "restrict"), Err(Fault::InUse { .. })));
            for stored in ["cascade", "set_null"] {
                assert!(matches!(rule_of(model, "task", "old", stored), Err(Fault::Broken(_))), "{stored}");
            }
        }
    }
}
