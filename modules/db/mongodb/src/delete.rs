//! `remove` of a model without a `deleted` field. MongoDB has no foreign keys,
//! so restrict, set null and cascade are done here, in the same transaction, as
//! the database of SQL does them.

use std::collections::HashSet;

use mongodb::bson::{Bson, Document, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{Catalog, Model, ModelId, OnDelete};
use v2_db::names::constraint;
use v2_db::op::Filter;

use crate::compile::Compiler;
use crate::cond::Cond;
use crate::fill;
use crate::io::{Ask, Link};
use crate::rows::MongoRows;
use crate::spec::{Coll, Key, LOCK, MAX_KEYS, key, one, projection, words_field};

/// A field of another model that points to a row of this one.
#[derive(Debug)]
struct Child {
    node: usize,
    field: Key,
    words: Option<Box<str>>,
    on_delete: OnDelete,
    rule: String,
}

#[derive(Debug)]
struct Node {
    coll: Coll,
    key: Key,
    children: Vec<Child>,
}

#[derive(Debug)]
pub(crate) struct Delete {
    pub filter: Cond,
    root: usize,
    /// One for each model of the catalog, by its number.
    nodes: Vec<Node>,
}

fn node(catalog: &Catalog, to: usize, model: &Model) -> Result<Node, String> {
    let mut children = Vec::new();
    for (at, other) in catalog.models.iter().enumerate() {
        for field in &other.fields {
            let Some(reference) = field.refers else { continue };
            if usize::from(reference.model.0) != to {
                continue;
            }
            if reference.on_delete == OnDelete::SetNull && !field.nullable {
                return Err(format!(
                    "{}.{} cannot be set to empty when {} is removed: make it nullable, or use cascade or restrict",
                    other.name, field.name, model.name
                ));
            }
            children.push(Child {
                node: at,
                field: Key::of(field),
                words: field.searchable.then(|| words_field(&field.name)),
                on_delete: reference.on_delete,
                rule: constraint(&other.table, &[&field.name], "fkey"),
            });
        }
    }
    Ok(Node { coll: Coll::new(&model.table), key: key(model, model.key)?, children })
}

pub(crate) fn prepare(compiler: &mut Compiler<'_>, id: ModelId, filter: &Filter) -> Result<Delete, String> {
    let model = compiler.model(id)?;
    let filter = compiler.filter(model, filter)?;
    let catalog = compiler.catalog;
    let nodes = catalog
        .models
        .iter()
        .enumerate()
        .map(|(at, other)| node(catalog, at, other))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Delete { filter, root: usize::from(id.0), nodes })
}

/// The keys of the rows of `filter`, at most `MAX_KEYS`.
async fn keys(link: &mut Link<'_>, node: &Node, filter: Document) -> Result<Vec<Bson>, Fault> {
    let name = &*node.key.name;
    let ask = Ask {
        projection: projection([name]),
        limit: Some(MAX_KEYS as i64 + 1),
        ..Ask::default()
    };
    let found = link.find(node.coll.get(link.db), filter, ask).await?;
    if found.len() > MAX_KEYS {
        return Err(Fault::Form(format!("a remove reaches more than {MAX_KEYS} rows")));
    }
    found
        .iter()
        .map(|document| {
            let raw = document.get(name).ok().flatten();
            raw.and_then(|raw| Bson::try_from(raw).ok())
                .ok_or_else(|| Fault::Form("a stored row has no key".into()))
        })
        .collect()
}

pub(crate) async fn run(
    link: &mut Link<'_>,
    plan: &Delete,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    let filter = fill::filter(&plan.filter, values, subs)?;
    let root = plan.nodes.get(plan.root).ok_or_else(|| Fault::Broken("a model is missing".into()))?;
    if root.children.is_empty() {
        return link.delete(root.coll.get(link.db), filter).await.map(MongoRows::changed);
    }
    let first = keys(link, root, filter).await?;
    let removed = first.len() as u64;

    // Every row that goes: the rows of the filter, and all that cascade from them.
    let mut doomed: Vec<Vec<Bson>> = vec![Vec::new(); plan.nodes.len()];
    let mut seen: Vec<HashSet<String>> = vec![HashSet::new(); plan.nodes.len()];
    let mut queue = vec![(plan.root, first)];
    let mut total = 0;
    while let Some((at, found)) = queue.pop() {
        let fresh: Vec<Bson> = found.into_iter().filter(|key| seen[at].insert(key.to_string())).collect();
        if fresh.is_empty() {
            continue;
        }
        total += fresh.len();
        if total > MAX_KEYS {
            return Err(Fault::Form(format!("a remove reaches more than {MAX_KEYS} rows")));
        }
        for child in &plan.nodes[at].children {
            if child.on_delete == OnDelete::Cascade {
                let filter = one(&child.field.name, doc! { "$in": fresh.clone() });
                let below = keys(link, &plan.nodes[child.node], filter).await?;
                queue.push((child.node, below));
            }
        }
        doomed[at].extend(fresh);
    }

    for (at, gone) in doomed.iter().enumerate().filter(|(_, gone)| !gone.is_empty()) {
        for child in &plan.nodes[at].children {
            if child.on_delete == OnDelete::Cascade {
                continue;
            }
            let other = &plan.nodes[child.node];
            // Rows that point here and stay.
            let pointing = doc! { "$and": [
                one(&child.field.name, doc! { "$in": gone.clone() }),
                one(&other.key.name, doc! { "$nin": doomed[child.node].clone() }),
            ] };
            if child.on_delete == OnDelete::Restrict {
                let ask = Ask { projection: projection([]), limit: Some(1), ..Ask::default() };
                if !link.find(other.coll.get(link.db), pointing, ask).await?.is_empty() {
                    return Err(Fault::InUse { rule: child.rule.clone() });
                }
            } else {
                let mut empty = one(&child.field.name, Bson::Null);
                if let Some(words) = &child.words {
                    empty.insert(&**words, Bson::Null);
                }
                let change = doc! { "$set": empty, "$inc": one(LOCK, 1) };
                link.update(other.coll.get(link.db), pointing, change).await?;
            }
        }
    }

    for (node, gone) in plan.nodes.iter().zip(doomed).filter(|(_, gone)| !gone.is_empty()) {
        let filter = one(&node.key.name, doc! { "$in": gone });
        link.delete(node.coll.get(link.db), filter).await?;
    }
    Ok(MongoRows::changed(removed))
}
