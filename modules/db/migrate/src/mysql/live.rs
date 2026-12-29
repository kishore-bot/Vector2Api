//! The tables as MySQL and MariaDB have them, from `information_schema`, written
//! as `desired` writes them. MariaDB quotes a text and leaves an expression bare
//! (<https://mariadb.com/docs/server/reference/system-tables/information-schema/information-schema-tables/information-schema-columns-table>);
//! MySQL writes the bare value and marks an expression `DEFAULT_GENERATED`. How a
//! number is quoted is not relied on: quotes around it are taken off first.

use std::collections::{BTreeMap, BTreeSet};

use v2_db::names;

use crate::error::Error;
use crate::snapshot::{Snapshot, Table};
use crate::sql::Sql;
use crate::state::exec;

use super::desired::{list, plain_decimal};

pub(super) const VERSION: &str = "SELECT VERSION()";
pub(super) const TABLE: &str = "SELECT table_type FROM information_schema.tables \
    WHERE table_schema = DATABASE() AND table_name = ?";
pub(super) const COLUMNS: &str = "SELECT column_name, column_type, is_nullable, \
    CASE WHEN column_default IS NULL THEN '0' ELSE '1' END, COALESCE(column_default, ''), extra, \
    COALESCE(collation_name, '') FROM information_schema.columns \
    WHERE table_schema = DATABASE() AND table_name = ? ORDER BY ordinal_position";
pub(super) const INDEXES: &str = "SELECT index_name, non_unique, index_type, column_name \
    FROM information_schema.statistics WHERE table_schema = DATABASE() AND table_name = ? \
    ORDER BY index_name, seq_in_index";
pub(super) const LINKS: &str = "SELECT k.constraint_name, k.column_name, k.referenced_table_name, \
    k.referenced_column_name, r.delete_rule FROM information_schema.key_column_usage k \
    JOIN information_schema.referential_constraints r \
    ON r.constraint_schema = k.constraint_schema AND r.constraint_name = k.constraint_name \
    AND r.table_name = k.table_name \
    WHERE k.table_schema = DATABASE() AND k.table_name = ? AND k.referenced_table_name IS NOT NULL \
    ORDER BY k.constraint_name, k.ordinal_position";

fn cells<const N: usize>(row: Vec<String>) -> Result<[String; N], Error> {
    <[String; N]>::try_from(row)
        .map_err(|_| Error::Database("information_schema gave a row of an unexpected shape".into()))
}

pub(super) async fn read<S: Sql>(sql: &mut S, names: &BTreeSet<String>) -> Result<Snapshot, Error> {
    let mut out = Snapshot::new();
    if names.is_empty() {
        return Ok(out);
    }
    let maria = exec(sql, VERSION, &[]).await?.iter().flatten().any(|text| text.contains("MariaDB"));
    for name in names {
        let found = exec(sql, TABLE, std::slice::from_ref(name)).await?;
        let Some(row) = found.into_iter().next() else { continue };
        let [kind] = cells::<1>(row)?;
        if kind != "BASE TABLE" {
            return Err(Error::Plan(format!("{name} is not a plain table, check its name in the models")));
        }
        out.insert(name.clone(), table(sql, name, maria).await?);
    }
    Ok(out)
}

async fn table<S: Sql>(sql: &mut S, name: &str, maria: bool) -> Result<Table, Error> {
    let arg = [name.to_owned()];
    let mut out = Table::default();
    for row in exec(sql, COLUMNS, &arg).await? {
        let [column, kind, nullable, has_default, default, extra, collation] = cells::<7>(row)?;
        let default = (has_default == "1").then_some(default.as_str());
        out.columns.insert(column, column_text(&kind, nullable == "NO", default, &extra, &collation, maria));
    }
    let mut links: BTreeMap<String, (Vec<String>, String, Vec<String>, String)> = BTreeMap::new();
    for row in exec(sql, LINKS, &arg).await? {
        let [link, column, table, key, rule] = cells::<5>(row)?;
        let one = links.entry(link).or_insert_with(|| (Vec::new(), table, Vec::new(), rule));
        one.0.push(column);
        one.2.push(key);
    }
    let mut indexes: BTreeMap<String, (bool, String, Vec<String>)> = BTreeMap::new();
    for row in exec(sql, INDEXES, &arg).await? {
        let [index, many, kind, column] = cells::<4>(row)?;
        let one = indexes.entry(index).or_insert_with(|| (many == "0", kind, Vec::new()));
        one.2.push(column);
    }
    for (index, (unique, kind, columns)) in indexes {
        let parts: Vec<&str> = columns.iter().map(String::as_str).collect();
        if index == "PRIMARY" {
            let rule = names::constraint(name, &parts, "pkey");
            out.rules.insert(rule, format!("PRIMARY KEY ({})", list(&columns)));
        } else if unique {
            out.rules.insert(index, format!("UNIQUE ({})", list(&columns)));
        } else if kind == "FULLTEXT" {
            out.indexes.insert(index, format!("FULLTEXT ({})", list(&columns)));
        } else if !links.contains_key(&index) {
            // MySQL makes an index of the name of a link when there is none.
            out.indexes.insert(index, format!("({})", list(&columns)));
        }
    }
    for (link, (columns, table, keys, rule)) in links {
        let text = format!(
            "FOREIGN KEY ({}) REFERENCES {} ({}) ON DELETE {rule}",
            list(&columns),
            list(std::slice::from_ref(&table)),
            list(&keys)
        );
        out.rules.insert(link, text);
    }
    Ok(out)
}

/// One column in the words of `create`.
pub(super) fn column_text(
    kind: &str,
    not_null: bool,
    default: Option<&str>,
    extra: &str,
    collation: &str,
    maria: bool,
) -> String {
    let lower = kind.to_ascii_lowercase();
    let kind = match lower.as_str() {
        "tinyint" | "tinyint(1)" => "BOOLEAN".to_owned(),
        "bigint" | "bigint(20)" => "BIGINT".to_owned(),
        // MariaDB keeps JSON as longtext with a check.
        "longtext" => "JSON".to_owned(),
        other => other.to_ascii_uppercase(),
    };
    let extra = extra.to_ascii_lowercase();
    let mut out = kind.clone();
    if collation == "utf8mb4_unicode_ci" && kind != "JSON" {
        out.push_str(" CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci");
    }
    if extra.contains("auto_increment") {
        out.push_str(" NOT NULL AUTO_INCREMENT");
        return out;
    }
    if not_null {
        out.push_str(" NOT NULL");
    }
    let Some(value) = default.filter(|value| !(maria && *value == "NULL")) else { return out };
    if value.to_ascii_lowercase().starts_with("current_timestamp") {
        out.push_str(&format!(" DEFAULT {}", value.to_ascii_uppercase()));
        return out;
    }
    // `create` writes the default of these as an expression.
    let expression = matches!(kind.as_str(), "TEXT" | "JSON");
    let number = matches!(kind.as_str(), "BOOLEAN" | "BIGINT" | "DOUBLE");
    let literal = if number {
        value.trim_matches('\'').to_owned()
    } else if kind.starts_with("DECIMAL") {
        format!("'{}'", value.trim_matches('\''))
    } else if maria {
        value.to_owned()
    } else if extra.contains("default_generated") {
        // `_utf8mb4\'x\'`
        let value = value.replace("\\'", "'");
        value.find('\'').map_or(value.clone(), |at| value[at..].to_owned())
    } else {
        format!("'{}'", value.replace('\'', "''"))
    };
    if expression {
        out.push_str(&format!(" DEFAULT ({literal})"));
        out
    } else {
        out.push_str(&format!(" DEFAULT {literal}"));
        plain_decimal(&out)
    }
}
