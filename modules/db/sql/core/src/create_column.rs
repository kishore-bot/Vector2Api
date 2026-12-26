//! One column of `CREATE TABLE`: the type, the rules of the field and its default.

use v2_db::datum::Datum;
use v2_db::model::{Field, Kind, Made as Gen};

use crate::script_dialect::{Engine, ScriptDialect};

/// One column line: name, type and the rules of the field.
pub(crate) fn column(
    d: &dyn ScriptDialect,
    field: &Field,
    is_key: bool,
    indexed: &[String],
) -> Result<String, String> {
    let name = &field.name;
    if field.made.is_some() && field.nullable {
        return Err(format!("field {name}: a key, now() or version() cannot be nullable"));
    }
    if field.made.is_some() && field.default.is_some() {
        return Err(format!("field {name}: a default and a made= rule cannot both be set"));
    }
    if field.encrypted {
        return Err(format!("field {name}: encrypted fields are not available; make it a plain field"));
    }
    let engine = d.engine();
    let mysql = engine == Engine::MySql;
    let mut kind = d.type_name(field.kind).to_owned();
    if mysql && field.kind == Kind::Text && indexed.iter().any(|n| n.as_str() == &**name) {
        kind = "VARCHAR(255)".to_owned();
    }
    // MySQL takes a default of these types only as an expression, in parentheses.
    let expression = mysql && matches!(kind.as_str(), "TEXT" | "JSON");
    if mysql && field.searchable {
        kind.push_str(" CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci");
    }
    let mut out = format!("{} {kind}", d.quote(name));
    if is_key && field.kind == Kind::Int && engine == Engine::Sqlite {
        out = format!("{} INTEGER PRIMARY KEY", d.quote(name));
        if field.made == Some(Gen::Key) {
            out.push_str(" AUTOINCREMENT");
        }
        return Ok(out);
    }
    if is_key && field.made == Some(Gen::Key) && field.kind == Kind::Int && mysql {
        return Ok(format!("{} BIGINT NOT NULL AUTO_INCREMENT", d.quote(name)));
    }
    if !field.nullable {
        out.push_str(" NOT NULL");
    }
    match field.made {
        Some(Gen::Now) => {
            out.push_str(match engine {
                Engine::Sqlite => " DEFAULT (strftime('%Y-%m-%dT%H:%M:%f', 'now') || '000Z')",
                Engine::MySql => " DEFAULT CURRENT_TIMESTAMP(6)",
            });
        }
        Some(Gen::Version) => out.push_str(" DEFAULT 1"),
        Some(Gen::Key) | None => {}
    }
    if let Some(text) = field.default.as_ref().map_or(Ok(None), |value| literal(field.kind, value, name))? {
        if expression {
            out.push_str(&format!(" DEFAULT ({text})"));
        } else {
            out.push_str(&format!(" DEFAULT {text}"));
        }
    }
    Ok(out)
}

/// A default as a literal of the column. Values come from the model, never a request.
fn literal(kind: Kind, value: &Datum, name: &str) -> Result<Option<String>, String> {
    Ok(Some(match (kind, value) {
        (_, Datum::Null) => return Ok(None),
        (Kind::Bool, Datum::Bool(flag)) => if *flag { "1" } else { "0" }.to_owned(),
        (Kind::Int | Kind::Float, Datum::Int(number)) => number.to_string(),
        (Kind::Float, Datum::Float(number)) if number.is_finite() => number.to_string(),
        // Quoted: SQLite keeps a decimal as text.
        (Kind::Decimal, Datum::Int(number)) => format!("'{number}'"),
        (Kind::Decimal, Datum::Float(number)) if number.is_finite() => format!("'{number}'"),
        (Kind::Text | Kind::Uuid | Kind::Date | Kind::Decimal | Kind::Json, Datum::Text(text))
            if !text.contains('\0') =>
        {
            format!("'{}'", text.replace('\'', "''"))
        }
        (Kind::Time, _) => {
            return Err(format!("field {name}: a time default is not supported, use made=now() instead"));
        }
        _ => return Err(format!("field {name}: the default does not have the type of the field")),
    }))
}
