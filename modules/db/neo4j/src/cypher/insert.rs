//! `Insert` and `InsertMany`: the properties of the new node, the made key, the
//! links, and one statement that creates the node with its relationships.

use v2_db::model::{Catalog, FieldId, Kind, Made, Model};
use v2_db::op::{Owned, Put, Slot};

use crate::cypher::link::{self, Edge, Link};
use crate::cypher::names::{quote, sort_of, words_of};
use crate::cypher::read::returned;
use crate::cypher::stmt::{Ctx, Stmt, field_at};
use crate::value::encode::Enc;

/// One property of a written node, filled from a slot. A null is not stored.
#[derive(Debug)]
pub struct Written {
    pub prop: Box<str>,
    pub slot: u16,
    pub enc: Enc,
}

/// A slot that must not be empty, and the field it fills.
#[derive(Debug)]
pub struct Required {
    pub slot: u16,
    pub field: Box<str>,
}

/// The key that the driver makes when the code gives none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MadeKey {
    /// A counted int from the counter of the table.
    Counted,
    /// A UUID of version 7.
    Uuid,
}

#[derive(Debug)]
pub struct Insert {
    pub table: Box<str>,
    pub writes: Vec<Written>,
    pub required: Vec<Required>,
    /// The key property and how it is made.
    pub made: Option<(Box<str>, MadeKey)>,
    pub links: Vec<Link>,
    /// `$props` and `$tidN` for one row, `$rows` for many.
    pub create: Stmt,
    /// The relationships of `links`, in their order, for a `put`.
    pub edges: Vec<Edge>,
}

/// The properties that a slot fills for one field: the value, and the hidden ones.
pub fn written(model: &Model, id: FieldId, slot: Slot) -> Result<Vec<Written>, String> {
    let fd = field_at(model, id)?;
    let mut out = vec![Written { prop: fd.name.clone(), slot: slot.0, enc: Enc::Value(fd.kind) }];
    if fd.kind == Kind::Decimal {
        out.push(Written { prop: sort_of(&fd.name).into(), slot: slot.0, enc: Enc::Sort });
    }
    if fd.searchable {
        if fd.kind != Kind::Text {
            return Err(format!("{} is searchable, so it must be a text field", fd.name));
        }
        out.push(Written { prop: words_of(&fd.name).into(), slot: slot.0, enc: Enc::Words });
    }
    Ok(out)
}

/// The plain values of a new row, and the fields that the database clock writes.
pub type NewValues = (Vec<(FieldId, Slot)>, Vec<(FieldId, Option<Slot>)>);

/// # Errors
/// A value is arithmetic or a column.
pub fn plain_values(values: &[(FieldId, Put)]) -> Result<NewValues, String> {
    let (mut plain, mut clocks) = (Vec::with_capacity(values.len()), Vec::new());
    for (field, put) in values {
        match put {
            Put::Slot(slot) => plain.push((*field, *slot)),
            Put::Clock(plus) => clocks.push((*field, *plus)),
            Put::Column(_) | Put::Math { .. } => {
                return Err("a new row takes plain values on Neo4j; compute the value outside and send it".to_owned());
            }
        }
    }
    Ok((plain, clocks))
}

/// # Errors
/// A required field has no value, or a link or a returned field cannot be made.
pub fn insert(
    catalog: &Catalog,
    model: &Model,
    values: &[(FieldId, Slot)],
    clocks: &[(FieldId, Option<Slot>)],
    owned: &[Owned],
    give: &[FieldId],
    many: bool,
) -> Result<Insert, String> {
    let made = key_maker(model)?;
    let mut writes = Vec::with_capacity(values.len());
    let mut required = Vec::new();
    for (id, slot) in values {
        let fd = field_at(model, *id)?;
        writes.extend(written(model, *id, *slot)?);
        if !fd.nullable && !(made.is_some() && *id == model.key) {
            required.push(Required { slot: slot.0, field: fd.name.clone() });
        }
    }
    // Neo4j has no NOT NULL here, so a field that nothing fills is found now.
    for (index, fd) in model.fields.iter().enumerate() {
        let given = values.iter().any(|(id, _)| usize::from(id.0) == index)
            || clocks.iter().any(|(id, _)| usize::from(id.0) == index);
        let key_made = made.is_some() && usize::from(model.key.0) == index;
        if !given && !fd.nullable && !key_made {
            return Err(format!(
                "a new {} gets no value for {}: give it, or give the field a default",
                model.name, fd.name
            ));
        }
    }

    let keep = if many { "n, row" } else { "n" };
    let mut links = Vec::new();
    let mut edges = Vec::new();
    let mut clauses = String::new();
    for (id, slot) in values {
        if field_at(model, *id)?.refers.is_none() {
            continue;
        }
        let (link, edge) = link::build(catalog, model, *id, owned, *slot, many)?;
        let i = links.len();
        let id = if many { format!("row.l{i}") } else { format!("$tid{i}") };
        clauses.push(' ');
        clauses.push_str(&edge.create(keep, &format!("t{i}"), &id));
        links.push(link);
        edges.push(edge);
    }

    let (items, kinds) = returned(model, "n", give)?;
    let label = quote(&model.table);
    let mut cx = Ctx::new(catalog);
    let mut timed = String::new();
    for (id, plus) in clocks {
        let fd = field_at(model, *id)?;
        timed.push_str(&format!(", n.{} = {}", quote(&fd.name), crate::cypher::clock::now(&mut cx, *plus)));
    }
    let text = if many {
        format!("UNWIND $rows AS row CREATE (n:{label}) SET n = row.p{clauses} RETURN {items} ORDER BY row.i")
    } else {
        format!("CREATE (n:{label}) SET n = $props{timed}{clauses} RETURN {items}")
    };
    Ok(Insert {
        table: model.table.clone(),
        writes,
        required,
        made,
        links,
        create: cx.finish(text, kinds),
        edges,
    })
}

fn key_maker(model: &Model) -> Result<Option<(Box<str>, MadeKey)>, String> {
    let key = field_at(model, model.key)?;
    if key.made != Some(Made::Key) {
        return Ok(None);
    }
    let how = match key.kind {
        Kind::Int => MadeKey::Counted,
        Kind::Uuid => MadeKey::Uuid,
        _ => return Err(format!("a made key is an int or a UUID, and {} is neither", key.name)),
    };
    Ok(Some((key.name.clone(), how)))
}
