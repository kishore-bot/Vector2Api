//! `put`: the row that the unique rule picks is changed, else it is made with
//! `MERGE` on the properties of that rule. The unique constraint (made by
//! `vector2 db create`) is what makes two `MERGE` of one row wait for each other,
//! so they cannot both add.

use v2_db::model::{Catalog, FieldId, Kind, Model};
use v2_db::names::constraint;
use v2_db::op::{Filter, Owned, Put, Slot};

use crate::cypher::insert::{Insert, insert, plain_values};
use crate::cypher::matching::matching;
use crate::cypher::names::{quote, sort_of};
use crate::cypher::read::{lock_ids, returned};
use crate::cypher::stmt::{Ctx, Stmt, field_at};
use crate::cypher::update::{Assign, write_field};
use crate::value::encode::Enc;

/// The property that says, within one statement, that `MERGE` made the node.
const MADE: &str = "vector2_new";

#[derive(Debug)]
pub struct PutRow {
    /// The id (`c0`) of the row that `find` and `guard` pick, locked.
    pub lock: Stmt,
    /// `$ids`: changes that row and gives it, with `false`.
    pub found: Stmt,
    /// The checks and the key of a new row; its `create` is the `MERGE`, which
    /// gives the row and whether it made it.
    pub insert: Insert,
    /// The column of the answer that says whether the row is new.
    pub new_column: usize,
    /// The unique rule of `on`, as the core names it.
    pub rule: String,
}

pub struct Parts<'o> {
    pub values: &'o [(FieldId, Put)],
    pub conflict: &'o [FieldId],
    pub find: &'o Filter,
    pub guard: &'o Filter,
    pub set: &'o [(FieldId, Put)],
    pub owned: &'o [Owned],
    pub give: &'o [FieldId],
}

/// # Errors
/// A value cannot be written on Neo4j, or the rule has no value.
pub fn put(catalog: &Catalog, model: &Model, parts: &Parts<'_>) -> Result<PutRow, String> {
    let (values, clocks) = plain_values(parts.values)?;
    let mut insert = insert(catalog, model, &values, &clocks, parts.owned, parts.give, false)?;
    let both = Filter::All(vec![parts.find.clone(), parts.guard.clone()]);
    let new_column = parts.give.len();
    let items = |var: &str, new: &str| -> Result<(String, Vec<Kind>), String> {
        let (mut items, mut kinds) = if parts.give.is_empty() {
            (String::new(), Vec::new())
        } else {
            let (items, kinds) = returned(model, var, parts.give)?;
            (format!("{items}, "), kinds)
        };
        items.push_str(&format!("{new} AS c{new_column}"));
        kinds.push(Kind::Bool);
        Ok((items, kinds))
    };

    let lock = lock_ids(Ctx::new(catalog), model, &both)?;

    let mut cx = Ctx::new(catalog);
    let base = matching(&mut cx, model, "n", Some("elementId(n) IN $ids"), &both)?;
    let mut assign = Assign::default();
    for (id, value) in parts.set {
        let fd = field_at(model, *id)?;
        if *id == model.key || fd.refers.is_some() {
            return Err(format!("a put cannot change {}", fd.name));
        }
        write_field(&mut cx, model, fd, value, &mut assign)?;
    }
    let (returns, kinds) = items("n", "false")?;
    let text = format!("{base}{} RETURN {returns}", assign.clause());
    let found = cx.finish(text, kinds);

    let mut cx = Ctx::new(catalog);
    let same = same_properties(&mut cx, model, parts.conflict, &values)?;
    let mut sets = format!("n = $props, n.`{MADE}` = true");
    for (id, plus) in &clocks {
        let fd = field_at(model, *id)?;
        sets.push_str(&format!(", n.{} = {}", quote(&fd.name), crate::cypher::clock::now(&mut cx, *plus)));
    }
    let mut links = String::new();
    for (i, edge) in insert.edges.iter().enumerate() {
        links.push(' ');
        // No relationship is made for a row that was there.
        links.push_str(&edge.create("n, new", &format!("t{i}"), &format!("CASE WHEN new THEN $tid{i} END")));
    }
    let (returns, kinds) = items("n", "new")?;
    let text = format!(
        "MERGE (n:{} {{{same}}}) ON CREATE SET {sets} \
         WITH n, n.`{MADE}` IS NOT NULL AS new REMOVE n.`{MADE}`{links} RETURN {returns}",
        quote(&model.table)
    );
    insert.create = cx.finish(text, kinds);

    let names = parts
        .conflict
        .iter()
        .map(|id| field_at(model, *id).map(|fd| fd.name.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let borrowed: Vec<&str> = names.iter().map(|name| &**name).collect();
    let kind = if parts.conflict == [model.key] { "pkey" } else { "key" };
    Ok(PutRow { lock, found, insert, new_column, rule: constraint(&model.table, &borrowed, kind) })
}

/// The properties of the unique rule with their values, for the `MERGE` pattern.
fn same_properties(
    cx: &mut Ctx<'_>,
    model: &Model,
    conflict: &[FieldId],
    values: &[(FieldId, Slot)],
) -> Result<String, String> {
    if conflict.is_empty() {
        return Err("a put needs the unique rule that picks the row".into());
    }
    let mut same = Vec::with_capacity(conflict.len());
    for id in conflict {
        let fd = field_at(model, *id)?;
        let (_, slot) = values
            .iter()
            .find(|(field, _)| field == id)
            .ok_or_else(|| format!("a put needs a value for {}", fd.name))?;
        same.push(format!("{}: {}", quote(&fd.name), cx.slot(*slot, Enc::Value(fd.kind))));
        // A decimal is one value in two spellings of the text: its sort key decides.
        if fd.kind == Kind::Decimal {
            same.push(format!("{}: {}", quote(&sort_of(&fd.name)), cx.slot(*slot, Enc::Sort)));
        }
    }
    Ok(same.join(", "))
}
