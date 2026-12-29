//! `UpdateMany`: different values for many rows in one statement. The rows are
//! locked in the order of the key, then written from a list of maps.

use v2_db::model::{Catalog, FieldId, Kind, Model};
use v2_db::op::{Filter, Owned, Slot};

use crate::cypher::filter::condition;
use crate::cypher::insert::{Required, written};
use crate::cypher::link::{self, Link};
use crate::cypher::matching::matching;
use crate::cypher::names::quote;
use crate::cypher::read::lock_of;
use crate::cypher::stmt::{Ctx, Stmt, field_at, key_prop};
use crate::value::encode::Enc;

/// One property of each row: the key `name` in its map, filled from the list in `slot`.
#[derive(Debug)]
pub struct Cell {
    pub name: String,
    pub slot: u16,
    pub enc: Enc,
}

#[derive(Debug)]
pub struct UpdateMany {
    pub key_slot: u16,
    pub key_kind: Kind,
    pub cells: Vec<Cell>,
    pub required: Vec<Required>,
    pub links: Vec<Link>,
    /// The first owned field: it is named when a row could not be changed.
    pub owner: Option<Box<str>>,
    /// `$keys`: the ids (`c0`) and keys (`c1`) of the rows, locked.
    pub lock: Stmt,
    /// `$rows`. Returns the number of changed rows.
    pub write: Stmt,
}

/// # Errors
/// A value cannot be written on Neo4j, or a link cannot be made.
pub fn update_many(
    catalog: &Catalog,
    model: &Model,
    filter: &Filter,
    key: Slot,
    set: &[(FieldId, Slot)],
    owned: &[Owned],
    bump: Option<FieldId>,
) -> Result<UpdateMany, String> {
    if set.is_empty() {
        return Err("say what to change: an update needs at least one field".into());
    }
    let key_name = key_prop(model)?;
    let key_kind = field_at(model, model.key)?.kind;

    let mut cx = Ctx::new(catalog);
    let only = format!("n.{key_name} IN $keys");
    let base = matching(&mut cx, model, "n", Some(&only), filter)?;
    let lock = cx.finish(
        format!(
            "{base} WITH n ORDER BY n.{key_name} ASC {} RETURN elementId(n) AS c0, n.{key_name} AS c1",
            lock_of("n")
        ),
        vec![Kind::Text, key_kind],
    );

    let mut cx = Ctx::new(catalog);
    let cond = condition(&mut cx, model, "n", filter)?;
    let mut cells = Vec::new();
    let mut sets = Vec::new();
    let mut required = Vec::new();
    let mut links = Vec::new();
    let mut edges = String::new();
    for (id, slot) in set {
        let fd = field_at(model, *id)?;
        if *id == model.key {
            return Err(format!("the key {} cannot change on Neo4j", fd.name));
        }
        for property in written(model, *id, *slot)? {
            let name = format!("v{}", cells.len());
            sets.push(format!("n.{} = row.{name}", quote(&property.prop)));
            cells.push(Cell { name, slot: property.slot, enc: property.enc });
        }
        if !fd.nullable {
            required.push(Required { slot: slot.0, field: fd.name.clone() });
        }
        if fd.refers.is_some() {
            let (link, edge) = link::build(catalog, model, *id, owned, *slot, true)?;
            let i = links.len();
            edges.push(' ');
            edges.push_str(&edge.remove("n, row"));
            edges.push(' ');
            edges.push_str(&edge.create("n, row", &format!("t{i}"), &format!("row.l{i}")));
            links.push(link);
        }
    }
    if let Some(id) = bump {
        let name = quote(&field_at(model, id)?.name);
        sets.push(format!("n.{name} = n.{name} + 1"));
    }
    let text = format!(
        "UNWIND $rows AS row MATCH (n:{}) WHERE elementId(n) = row.id AND ({cond}) \
         WITH n, row SET {}{edges} RETURN count(n) AS c0",
        quote(&model.table),
        sets.join(", ")
    );
    let owner = owned
        .first()
        .map(|check| field_at(model, check.field).map(|fd| fd.name.clone()))
        .transpose()?;
    Ok(UpdateMany {
        key_slot: key.0,
        key_kind,
        cells,
        required,
        links,
        owner,
        lock,
        write: cx.finish(text, vec![Kind::Int]),
    })
}
