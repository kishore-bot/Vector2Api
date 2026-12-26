//! A link (a `Ref` field) of a write. The target is locked first and then checked
//! again in a second statement, because Neo4j judges a filter before it takes the
//! lock. The relationship is made in the same statement as the property.

use v2_db::model::{Catalog, FieldId, Kind, Model, OnDelete};
use v2_db::op::{Filter, Owned, Slot};
use v2_db::plan::Sign;

use crate::cypher::matching::matching;
use crate::cypher::names::{quote, rel_of};
use crate::cypher::read::lock_of;
use crate::cypher::stmt::{Ctx, Stmt, field_at, key_prop, model_at};

/// What a run needs to check one written link.
#[derive(Debug)]
pub struct Link {
    /// The name of the written field, for `Missing`.
    pub field: Box<str>,
    /// The slot of the value that names the target (a list for many rows).
    pub slot: u16,
    /// Locks the targets: their element id (`c0`) and key (`c1`).
    pub lock: Stmt,
    /// After the lock: the ids (`$ids`) that still match, with their keys.
    pub recheck: Stmt,
}

/// The text of the relationship of one link.
#[derive(Debug)]
pub struct Edge {
    pub rel: String,
    field: String,
    rule: &'static str,
    target: String,
}

impl Edge {
    /// The clauses that join `n` to the node with the element id `id`, or to
    /// nothing when `id` is null. `keep` are the variables to carry over, and
    /// `alias` is a name that no other part of the statement has.
    #[must_use]
    pub fn create(&self, keep: &str, alias: &str, id: &str) -> String {
        let Self { rel, field, rule, target } = self;
        format!(
            "WITH {keep} OPTIONAL MATCH ({alias}:{target}) WHERE elementId({alias}) = {id} \
             FOREACH (x IN CASE WHEN {alias} IS NULL THEN [] ELSE [1] END | \
             CREATE (n)-[:{rel} {{field: '{field}', on_delete: '{rule}'}}]->({alias}))"
        )
    }

    /// The clauses that remove the relationship of this link from `n`.
    #[must_use]
    pub fn remove(&self, keep: &str) -> String {
        format!("WITH {keep} FOREACH (r IN [(n)-[e:{}]->() | e] | DELETE r)", self.rel)
    }
}

/// The `on_delete` word that the relationship keeps, as 1.0.0 wrote it.
#[must_use]
pub fn rule_word(rule: OnDelete) -> &'static str {
    match rule {
        OnDelete::Restrict => "restrict",
        OnDelete::Cascade => "cascade",
        OnDelete::SetNull => "set_null",
    }
}

/// The link of the `Ref` field `field` of `model`, whose value is in `slot`. With
/// `owned` its filter is the owner check; without one the target is found by key.
///
/// # Errors
/// The field is no link, or the filter cannot be answered.
pub fn build(
    catalog: &Catalog,
    model: &Model,
    field: FieldId,
    owned: &[Owned],
    slot: Slot,
    many: bool,
) -> Result<(Link, Edge), String> {
    let fd = field_at(model, field)?;
    let reference = fd.refers.ok_or_else(|| format!("{} is not a link", fd.name))?;
    let target = model_at(catalog, reference.model)?;
    let filter = match owned.iter().find(|owner| owner.field == field) {
        Some(owner) => owner.filter.clone(),
        None if many => Filter::In { field: target.key, slot },
        None => Filter::Compare { field: target.key, sign: Sign::Equal, slot },
    };
    let key = key_prop(target)?;
    let key_kind: Kind = field_at(target, target.key)?.kind;
    let label = quote(&target.table);

    let mut cx = Ctx::new(catalog);
    let base = matching(&mut cx, target, "t", None, &filter)?;
    let lock = cx.finish(
        format!(
            "{base} WITH t ORDER BY t.{key} ASC {} \
             RETURN elementId(t) AS c0, t.{key} AS c1",
            lock_of("t")
        ),
        vec![Kind::Text, key_kind],
    );

    let mut cx = Ctx::new(catalog);
    let base = matching(&mut cx, target, "t", Some("elementId(t) IN $ids"), &filter)?;
    let recheck = cx.finish(
        format!("{base} RETURN elementId(t) AS c0, t.{key} AS c1"),
        vec![Kind::Text, key_kind],
    );

    let edge = Edge {
        rel: quote(&rel_of(&fd.name)),
        field: fd.name.to_string(),
        rule: rule_word(reference.on_delete),
        target: label,
    };
    Ok((Link { field: fd.name.clone(), slot: slot.0, lock, recheck }, edge))
}
