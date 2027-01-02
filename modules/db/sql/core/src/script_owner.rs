//! Owner checks of a write. Before the write, the owner rows are locked (where the
//! database has row locks), then one statement counts the values that point to no
//! owner: the answer is `Role::Owner`, and the driver refuses when it is above 0.
//! An empty optional link has no owner to check.

use v2_db::model::{Kind, Model};
use v2_db::op::Owned;

use crate::compiled::Column;
use crate::cx::{Cx, field_of};
use crate::script::Role;
use crate::script_build::Raw;
use crate::script_dialect::ScriptDialect;

/// Where the values of the owned field come from.
pub(crate) enum Source {
    /// One value, as text (a placeholder or a computed value).
    One(String),
    /// A list: the text of its placeholder, and the kind of its items.
    List(String, Kind),
}

/// Adds the lock (where the database has row locks) and the count of one owner check.
/// `owner_field` is the field of the written model that points to the owner.
pub(crate) fn check(
    cx: &mut Cx<'_>,
    d: &dyn ScriptDialect,
    owner: &Model,
    owned: &Owned,
    nullable: bool,
    source: Source,
    out: &mut Vec<Raw>,
) -> Result<(), String> {
    let key = field_of(owner, owner.key)?;
    let table = d.quote(&owner.table);
    let key_name = d.quote(&key.name);
    // One value stands in the text itself: MySQL would guess the type of a
    // parameter in a derived table, and could compare a key as a float.
    let (from, value) = match &source {
        Source::One(text) => ("(SELECT 1 AS \"one\") AS \"x\"".to_owned(), text.clone()),
        Source::List(text, kind) => (d.json_list(text, "v", *kind, "x"), "\"x\".\"v\"".to_owned()),
    };
    if d.row_locks() {
        let alias = cx.scope();
        let cond = cx.filter(owner, &alias, &owned.filter)?;
        let key_col = format!("{}.{key_name}", d.quote(&alias));
        let matches = match &source {
            Source::One(text) => d.equal(&key_col, text, key.kind),
            Source::List(text, kind) => d.in_list(&key_col, text, *kind),
        };
        let sql = format!(
            "SELECT {key_col} FROM {table} AS {} WHERE {matches} AND ({cond}) ORDER BY {key_col} ASC{}",
            d.quote(&alias),
            d.lock(&alias, true)
        );
        // Not `Column::Field`: a driver reads that as a field of the written model.
        let columns = vec![Column::Number(key.kind)];
        out.push(Raw::once(sql, Vec::new(), Role::Keys, columns));
    }
    let alias = cx.scope();
    let cond = cx.filter(owner, &alias, &owned.filter)?;
    let present = if nullable {
        format!("{value} IS NOT NULL AND ")
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT COUNT(*) FROM {from} WHERE {present}NOT EXISTS \
         (SELECT 1 FROM {table} AS {} WHERE {} AND ({cond}))",
        d.quote(&alias),
        d.equal(&format!("{}.{key_name}", d.quote(&alias)), &value, key.kind)
    );
    out.push(Raw::once(sql, Vec::new(), Role::Owner { field: owned.field }, vec![Column::Owner]));
    Ok(())
}
