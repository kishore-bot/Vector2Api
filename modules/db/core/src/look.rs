//! `vector2 db rows [TABLE] --json`: what Vector Studio shows of the tables of the
//! app. Every rule is here: the flavor dev only, a read-only transaction with a
//! time limit, names from the models only, secret columns never read, the tenant
//! chosen first, personal data only when asked.

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{Value, json};

use crate::datum::Datum;
use crate::driver::{Begin, Driver, Fault, Rows};
use crate::model::{BLIND, Catalog, Field, FieldId, Kind, Made, Model, ModelId};
use crate::op::{Filter, Op, Slot};
use crate::plan::{Order, Sign};

/// The rows of one page.
pub const PAGE: usize = 50;
/// The most letters of a shown value.
const CUT: usize = 200;
const LIMIT: Duration = Duration::from_secs(3);
/// A column or a name in a JSON value with one of these words is not shown.
const SECRET: [&str; 13] = [
    "password", "passwords", "passwd", "pwd", "secret", "secrets", "token", "tokens", "hash", "salt", "otp", "pin",
    "passphrase",
];
/// And one that holds one of these anywhere. `passw`: also a misspelled `password`.
const SECRET_PART: [&str; 6] = ["passw", "secret", "token", "apikey", "api_key", "private_key"];
const NOT_HERE: &str = "vector2 db rows is not for this database (a :memory: database, MongoDB or Neo4j)";

/// The words after `rows`.
#[derive(Debug, Default)]
struct Asked<'a> {
    table: Option<&'a str>,
    tenant: Option<&'a str>,
    after: Option<&'a str>,
    personal: bool,
}

fn asked(words: &[String]) -> Result<Asked<'_>, String> {
    let mut asked = Asked::default();
    let mut json = false;
    for word in words {
        if word == "--json" {
            json = true;
        } else if word == "--personal" {
            asked.personal = true;
        } else if let Some(value) = word.strip_prefix("--tenant=") {
            asked.tenant = Some(value);
        } else if let Some(value) = word.strip_prefix("--after=") {
            asked.after = Some(value);
        } else if !word.starts_with('-') && asked.table.is_none() {
            asked.table = Some(word);
        } else {
            return Err(format!("unknown word {word}. Write: vector2 db rows [TABLE] --json"));
        }
    }
    if !json {
        return Err("vector2 db rows answers as JSON only. Add --json".into());
    }
    Ok(asked)
}

/// Whether a name says that its value is a secret.
fn secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    SECRET_PART.iter().any(|part| name.contains(part)) || name.split('_').any(|word| SECRET.contains(&word))
}

/// Why a column is never read, when it is not.
fn hidden(field: &Field) -> Option<&'static str> {
    if field.encrypted {
        Some("encrypted")
    } else if field.name.ends_with(BLIND) {
        Some("hash")
    } else if field.made == Some(Made::Sorted) {
        Some("sort key")
    } else if field.kind == Kind::Bytes {
        Some("bytes")
    } else {
        secret(&field.name).then_some("secret name")
    }
}

fn type_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Bool => "bool",
        Kind::Int => "int",
        Kind::Float => "float",
        Kind::Text => "text",
        Kind::Date => "date",
        Kind::TimeOfDay => "time of day",
        Kind::Duration => "duration",
        Kind::Time => "time",
        Kind::Uuid => "uuid",
        Kind::Decimal => "decimal",
        Kind::Bytes => "bytes",
        Kind::Json => "json",
    }
}

fn names(model: &Model, fields: &[FieldId]) -> Vec<String> {
    fields.iter().map(|id| model.field(*id).name.to_string()).collect()
}

fn described(model: &Model, personal: bool) -> Value {
    let columns: Vec<Value> = model
        .fields
        .iter()
        .enumerate()
        .map(|(at, field)| {
            json!({
                "name": &*field.name,
                "type": type_name(field.kind),
                "nullable": field.nullable,
                "key": at == usize::from(model.key.0),
                "hidden": hidden(field),
            })
        })
        .collect();
    let unique: Vec<Vec<String>> = model.unique.iter().map(|one| names(model, &one.fields)).collect();
    let index: Vec<Vec<String>> = model.index.iter().map(|one| names(model, one)).collect();
    json!({
        "name": &*model.table,
        "tenant": model.tenant.map(|id| &*model.field(id).name),
        "personal": personal,
        "columns": columns,
        "indexes": index,
        "unique": unique,
    })
}

/// A tenant or a key, as the developer or the page before gave it.
fn value(kind: Kind, text: &str, what: &str) -> Result<Datum, String> {
    match kind {
        Kind::Int => text.parse().map(Datum::Int).map_err(|_| format!("the {what} is a whole number")),
        _ if text.is_empty() || text.contains('\0') => Err(format!("the {what} is empty or has a zero byte")),
        _ => Ok(Datum::Text(text.into())),
    }
}

fn redact(value: &mut Value) {
    match value {
        Value::Object(all) => {
            for (name, one) in all {
                if secret(name) {
                    *one = Value::String("hidden".into());
                } else {
                    redact(one);
                }
            }
        }
        Value::Array(all) => all.iter_mut().for_each(redact),
        _ => {}
    }
}

fn cut(text: String) -> String {
    match text.char_indices().nth(CUT) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text,
    }
}

/// One value out of its JSON bytes. None: the column is empty.
fn cell(kind: Kind, written: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(written).into_owned();
    if text == "null" {
        return None;
    }
    if kind == Kind::Json {
        // Names that cannot be read could be secrets.
        let Ok(mut value) = serde_json::from_str::<Value>(&text) else { return Some("hidden".into()) };
        redact(&mut value);
        return Some(cut(value.to_string()));
    }
    Some(cut(match serde_json::from_str::<String>(&text) {
        Ok(plain) if text.starts_with('"') => plain,
        _ => text,
    }))
}

fn answer(part: &str, value: Value) -> String {
    format!("{{\"database\":{{\"{part}\":{value}}}}}")
}

fn page(table: &str, columns: &[String], rows: &[Vec<Option<String>>], next: Option<String>, note: Option<&str>) -> String {
    answer("rows", json!({"table": table, "columns": columns, "rows": rows, "next": next, "note": note}))
}

/// Why nothing came. `log` gets the text of the database; the answer never does.
fn told(fault: &Fault, log: &dyn Fn(&str)) -> String {
    log(&format!("vector2 db rows: {fault:?}"));
    match fault {
        Fault::TooSlow => "the database took more than 3 seconds, so it was stopped".into(),
        _ => "the database did not give the rows. Check that it runs and vector2 db status".into(),
    }
}

/// `words` are those after `rows`, `catalog` the models of the app and `marked`
/// those of them with personal data.
///
/// # Errors
/// A word, the flavor or the table is wrong, or the database gave no rows.
pub async fn rows<D: Driver>(
    driver: &D,
    catalog: &Catalog,
    marked: &BTreeSet<ModelId>,
    words: &[String],
    flavor: &str,
    log: &dyn Fn(&str),
) -> Result<String, String> {
    if flavor != "dev" {
        return Err("vector2 db rows works only with the flavor dev".into());
    }
    let asked = asked(words)?;
    if !driver.browses() {
        return Err(NOT_HERE.into());
    }
    let personal = |at: usize| u16::try_from(at).is_ok_and(|at| marked.contains(&ModelId(at)));
    let Some(table) = asked.table else {
        let all: Vec<Value> =
            catalog.models.iter().enumerate().map(|(at, model)| described(model, personal(at))).collect();
        return Ok(answer("tables", Value::Array(all)));
    };
    let found = catalog.models.iter().position(|model| &*model.table == table);
    let Some((at, model)) = found.and_then(|at| catalog.models.get(at).map(|model| (at, model))) else {
        return Err(format!("{table:?} is not a table of the models of the app"));
    };
    let shown: Vec<FieldId> =
        (0..).map(FieldId).zip(&model.fields).filter(|(_, field)| hidden(field).is_none()).map(|one| one.0).collect();
    let columns = names(model, &shown);
    let none = |note| Ok(page(table, &columns, &[], None, Some(note)));
    // The key is the cursor of the next page, so a secret key shows no rows.
    let key = model.field(model.key);
    if hidden(key).is_some() {
        return none("key");
    }
    let mut values = Vec::new();
    let mut filters = Vec::new();
    let slot = |values: &mut Vec<Datum>, value: Datum| {
        values.push(value);
        Slot(u16::try_from(values.len() - 1).unwrap_or(u16::MAX))
    };
    let mut tenant = None;
    if let Some(field) = model.tenant {
        let Some(text) = asked.tenant else { return none("tenant") };
        let chosen = value(model.field(field).kind, text, "tenant")?;
        tenant = Some(chosen.clone());
        filters.push(Filter::Compare { field, sign: Sign::Equal, slot: slot(&mut values, chosen) });
    }
    if personal(at) && !asked.personal {
        return none("personal");
    }
    if let Some(field) = model.deleted {
        filters.push(Filter::Null { field, empty: true });
    }
    let after = match asked.after {
        Some(text) => value(key.kind, text, "key")?,
        None => Datum::Null,
    };
    let after = slot(&mut values, after);
    // One more than a page says whether there is a next one.
    let limit = slot(&mut values, Datum::Int(PAGE as i64 + 1));
    let op = Op::Page {
        model: ModelId(u16::try_from(at).map_err(|_| "too many models")?),
        fields: shown.clone(),
        filter: Filter::All(filters),
        order: vec![Order { field: model.key, down: true }],
        after: vec![after],
        limit,
    };
    let prepared = driver.prepare(catalog, &op)?;
    let begin = Begin { writes: false, limit: LIMIT };
    let mut tx = driver.begin(begin).await.map_err(|fault| told(&fault, log))?;
    let ran = async {
        if let Some(tenant) = tenant.as_ref().filter(|_| driver.tenant_scoped()) {
            driver.bind_tenant(&mut tx, tenant).await?;
        }
        driver.run(&mut tx, &prepared, &values).await
    }
    .await;
    // Nothing was written, so the end is a rollback also after a good read.
    let ended = driver.rollback(tx).await;
    let found = ran.map_err(|fault| told(&fault, log))?;
    ended.map_err(|fault| told(&fault, log))?;
    let count = found.len().min(PAGE);
    let mut out = Vec::with_capacity(count);
    for row in 0..count {
        let mut cells = Vec::with_capacity(shown.len());
        for (column, id) in shown.iter().enumerate() {
            let mut written = Vec::new();
            found.write_json(row, column, &mut written).map_err(|fault| told(&fault, log))?;
            cells.push(cell(model.field(*id).kind, &written));
        }
        out.push(cells);
    }
    let next = if found.len() > PAGE {
        // The page reads the key once more, after the shown columns.
        match found.get(PAGE - 1, shown.len()).map_err(|fault| told(&fault, log))? {
            Datum::Int(key) => Some(key.to_string()),
            Datum::Text(key) => Some(key.to_string()),
            _ => None,
        }
    } else {
        None
    };
    Ok(page(table, &columns, &out, next, None))
}

#[cfg(test)]
mod tests {
    use super::{cell, secret};
    use crate::model::Kind;

    #[test]
    fn secret_names_and_names_in_json_are_hidden() {
        for name in ["password_hash", "api_key", "refreshtoken", "otp", "client_secret", "salt", "passwort"] {
            assert!(secret(name), "{name}");
        }
        for name in ["pinned", "hashtag", "title", "key", "author"] {
            assert!(!secret(name), "{name}");
        }
        let shown = cell(Kind::Json, br#"{"a":[{"password":"x1"}],"b":2}"#).unwrap_or_default();
        assert!(shown.contains("hidden") && !shown.contains("x1"), "{shown}");
        assert_eq!(cell(Kind::Text, "\"a\\\"b\"".as_bytes()).as_deref(), Some("a\"b"));
        assert_eq!(cell(Kind::Int, b"null"), None);
        let long = format!("\"{}\"", "a".repeat(300));
        assert_eq!(cell(Kind::Text, long.as_bytes()).map(|one| one.len()), Some(203));
    }
}
