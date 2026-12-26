//! The tables as SQLite has them, written as `desired` writes them. SQLite keeps
//! no names for unique rules and links, so they are named from their columns, as
//! `create` names them.

use std::collections::{BTreeMap, BTreeSet};

use v2_db::names;

use crate::error::Error;
use crate::snapshot::{Snapshot, Table};
use crate::sql::Sql;
use crate::state::exec;

use super::desired::list;

pub(super) const OBJECT: &str =
    "SELECT type, sql FROM sqlite_master WHERE name = ?1 COLLATE NOCASE AND type IN ('table', 'view')";
pub(super) const COLUMNS: &str =
    "SELECT name, type, \"notnull\", dflt_value, pk, hidden FROM pragma_table_xinfo(?1) ORDER BY cid";
pub(super) const INDEXES: &str =
    "SELECT name, \"unique\", origin, partial FROM pragma_index_list(?1) ORDER BY name";
pub(super) const INDEX_COLUMNS: &str = "SELECT name FROM pragma_index_info(?1) ORDER BY seqno";
pub(super) const LINKS: &str = "SELECT id, \"table\", \"from\", \"to\", on_update, on_delete \
    FROM pragma_foreign_key_list(?1) ORDER BY id, seq";

fn odd() -> Error {
    Error::Database("the catalog of SQLite has a row of an unexpected shape".into())
}

fn cells<const N: usize>(row: Vec<String>) -> Result<[String; N], Error> {
    <[String; N]>::try_from(row).map_err(|_| odd())
}

pub(super) async fn read<S: Sql>(sql: &mut S, names: &BTreeSet<String>) -> Result<Snapshot, Error> {
    let mut out = Snapshot::new();
    for name in names {
        let found = exec(sql, OBJECT, std::slice::from_ref(name)).await?;
        let Some(row) = found.into_iter().next() else { continue };
        let [kind, made] = cells::<2>(row)?;
        if kind != "table" {
            return Err(Error::Plan(format!("{name} is a view, not a table: check its name in the models")));
        }
        out.insert(name.clone(), table(sql, name, &made).await?);
    }
    Ok(out)
}

async fn table<S: Sql>(sql: &mut S, name: &str, made: &str) -> Result<Table, Error> {
    let arg = [name.to_owned()];
    let mut out = Table::default();
    let columns = exec(sql, COLUMNS, &arg)
        .await?
        .into_iter()
        .map(cells::<6>)
        .collect::<Result<Vec<_>, _>>()?;
    let mut key: Vec<(u32, &str)> = columns
        .iter()
        .filter_map(|row| row[4].parse::<u32>().ok().filter(|place| *place > 0).map(|place| (place, row[0].as_str())))
        .collect();
    key.sort_unstable();
    // One INTEGER key is the row number.
    let row_number = key.len() == 1
        && columns.iter().any(|row| row[0] == key[0].1 && row[1].eq_ignore_ascii_case("INTEGER"));
    let counted = made.to_ascii_uppercase().contains("AUTOINCREMENT");
    for [column, kind, not_null, default, place, hidden] in &columns {
        let text = if row_number && place != "0" {
            format!("INTEGER PRIMARY KEY{}", if counted { " AUTOINCREMENT" } else { "" })
        } else {
            let mut text = kind.clone();
            if not_null == "1" {
                text.push_str(" NOT NULL");
            }
            if !default.is_empty() {
                // SQLite gives an expression back without its parentheses.
                if literal(default) {
                    text.push_str(&format!(" DEFAULT {default}"));
                } else {
                    text.push_str(&format!(" DEFAULT ({default})"));
                }
            }
            if hidden != "0" {
                text.push_str(" GENERATED");
            }
            text
        };
        out.columns.insert(column.clone(), text);
    }
    if !row_number && !key.is_empty() {
        let columns: Vec<String> = key.iter().map(|(_, column)| (*column).to_owned()).collect();
        let parts: Vec<&str> = columns.iter().map(String::as_str).collect();
        let rule = names::constraint(name, &parts, "pkey");
        out.rules.insert(rule, format!("PRIMARY KEY ({})", list(&columns)));
    }
    indexes(sql, name, &mut out).await?;
    links(sql, name, &mut out).await?;
    Ok(out)
}

async fn indexes<S: Sql>(sql: &mut S, name: &str, out: &mut Table) -> Result<(), Error> {
    for row in exec(sql, INDEXES, &[name.to_owned()]).await? {
        let [index, unique, origin, partial] = cells::<4>(row)?;
        // `pk` is the key, which is read from the columns.
        if origin == "pk" {
            continue;
        }
        let mut columns = Vec::new();
        for row in exec(sql, INDEX_COLUMNS, std::slice::from_ref(&index)).await? {
            let [column] = cells::<1>(row)?;
            // No name: the index is over an expression.
            columns.push(if column.is_empty() { "<expression>".to_owned() } else { column });
        }
        if origin == "u" {
            let parts: Vec<&str> = columns.iter().map(String::as_str).collect();
            let rule = names::constraint(name, &parts, "key");
            out.rules.insert(rule, format!("UNIQUE ({})", list(&columns)));
            continue;
        }
        let unique = if unique == "1" { "UNIQUE " } else { "" };
        let partial = if partial == "1" { " WHERE" } else { "" };
        out.indexes.insert(index, format!("{unique}({}){partial}", list(&columns)));
    }
    Ok(())
}

async fn links<S: Sql>(sql: &mut S, name: &str, out: &mut Table) -> Result<(), Error> {
    /// Columns here, table, columns there, on update, on delete.
    type Link = (Vec<String>, String, Vec<String>, String, String);
    let mut links: BTreeMap<String, Link> = BTreeMap::new();
    for row in exec(sql, LINKS, &[name.to_owned()]).await? {
        let [id, table, from, to, on_update, on_delete] = cells::<6>(row)?;
        let link = links.entry(id).or_insert_with(|| (Vec::new(), table, Vec::new(), on_update, on_delete));
        link.0.push(from);
        link.2.push(to);
    }
    for (from, table, to, on_update, on_delete) in links.into_values() {
        let parts: Vec<&str> = from.iter().map(String::as_str).collect();
        let rule = names::constraint(name, &parts, "fkey");
        let mut text = format!(
            "FOREIGN KEY ({}) REFERENCES {} ({}) ON DELETE {on_delete}",
            list(&from),
            list(std::slice::from_ref(&table)),
            list(&to)
        );
        if on_update != "NO ACTION" {
            text.push_str(&format!(" ON UPDATE {on_update}"));
        }
        out.rules.insert(rule, text);
    }
    Ok(())
}

/// A number, a word of SQLite or one quoted text: a default that needs no parentheses.
pub(super) fn literal(text: &str) -> bool {
    let word = ["NULL", "TRUE", "FALSE", "CURRENT_TIME", "CURRENT_DATE", "CURRENT_TIMESTAMP"];
    if word.iter().any(|one| text.eq_ignore_ascii_case(one)) || text.parse::<f64>().is_ok() {
        return true;
    }
    let Some(rest) = text.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\'')) else {
        return false;
    };
    !rest.replace("''", "").contains('\'')
}
