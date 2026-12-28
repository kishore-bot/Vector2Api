//! The files of a whole feature, from the templates of `full_in/`. Only names
//! that `names.rs` and `fields.rs` passed are put into them.

use super::fields::{Base, Field, ordered};
use super::names::{Names, plural};

const INIT: &str = include_str!("full_in/init.py.in");
const MODEL: &str = include_str!("full_in/model.py.in");
const DTO: &str = include_str!("full_in/dto.py.in");
const ERRORS: &str = include_str!("full_in/errors.py.in");
const REPO: &str = include_str!("full_in/repo.py.in");
const SERVICE: &str = include_str!("full_in/service.py.in");
const SERVICE_MEMORY: &str = include_str!("full_in/service_memory.py.in");
const UNIT: &str = include_str!("full_in/unit.py.in");
const TEST: &str = include_str!("full_in/test.py.in");

/// What the app has, which decides what the feature gets.
pub(super) struct Plan<'a> {
    pub name: &'a str,
    pub fields: &'a [Field],
    /// A database module is in use. Else the service keeps the rows.
    pub database: bool,
    /// Only with a database: a table of the app says `tenant=True`.
    pub tenants: bool,
}

/// `{{key}}` in `text` becomes its value.
fn fill(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut rest = text;
    while let Some(at) = rest.find("{{") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let found = after.find("}}").and_then(|end| {
            let value = values.iter().find(|(key, _)| *key == &after[..end])?;
            Some((value.1, end))
        });
        match found {
            Some((value, end)) => {
                out.push_str(value);
                rest = &after[end + 2..];
            }
            None => {
                out.push_str("{{");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `head(a, b)`, or one argument on each line when that is too long.
fn call(indent: usize, head: &str, args: &[String], tail: &str) -> String {
    let pad = " ".repeat(indent);
    let short = format!("{pad}{head}{}{tail}", args.join(", "));
    if short.len() <= 100 {
        return short;
    }
    let lines: String = args.iter().map(|one| format!("{pad}    {one},\n")).collect();
    format!("{pad}{}\n{lines}{pad}{tail}", head.trim_end())
}

fn has(fields: &[Field], base: Base) -> bool {
    fields.iter().any(|one| one.base == base)
}

/// The imports of the types that the fields use. `always`: `created` needs it.
fn type_imports(fields: &[Field], input: bool) -> String {
    let mut out = String::new();
    let mut times = vec!["datetime"];
    if has(fields, Base::Date) {
        times.insert(0, "date");
    }
    for (base, word) in [(Base::Time, "time"), (Base::Timedelta, "timedelta")] {
        if has(fields, base) {
            times.push(word);
        }
    }
    out.push_str(&format!("from datetime import {}\n", times.join(", ")));
    if has(fields, Base::Decimal) {
        out.push_str("from decimal import Decimal\n");
    }
    let mut marks = Vec::new();
    if has(fields, Base::Bytes) || input && fields.iter().any(|one| one.filled) {
        out.push_str("from typing import Annotated\n");
        marks.push("MaxLen");
        if input && fields.iter().any(|one| one.filled) {
            marks.push("MinLen");
        }
    }
    if has(fields, Base::Uuid) {
        out.push_str("from uuid import UUID\n");
    }
    if !marks.is_empty() {
        out.push_str(&format!("\nfrom vector2 import {}\n", marks.join(", ")));
    }
    out
}

fn lines(fields: &[&Field], hint: impl Fn(&Field) -> String, left: bool) -> String {
    fields
        .iter()
        .map(|one| {
            let default = if left && one.optional { " = None" } else { "" };
            format!("    {}: {}{default}\n", one.name, hint(one))
        })
        .collect()
}

fn values(plan: &Plan<'_>, one: &str) -> String {
    let block = |label: &str, second: bool| {
        // Only the first field differs, so the test sees that a change arrived.
        let args: Vec<String> = ordered(plan.fields)
            .iter()
            .enumerate()
            .map(|(at, field)| format!("{}={}", field.name, field.sample(second && at == 0)))
            .collect();
        call(0, &format!("{label} = New{one}("), &args, ")")
    };
    format!("{}\n{}\n", block("NEW", false), block("CHANGED", true))
}

fn test_imports(fields: &[Field]) -> String {
    let mut out = "from dataclasses import fields\n".to_owned();
    let mut times = Vec::new();
    if has(fields, Base::Datetime) {
        times.push("UTC");
    }
    if has(fields, Base::Date) {
        times.push("date");
    }
    if has(fields, Base::Datetime) {
        times.push("datetime");
    }
    if has(fields, Base::Time) {
        times.push("time");
    }
    if has(fields, Base::Timedelta) {
        times.push("timedelta");
    }
    if !times.is_empty() {
        out.push_str(&format!("from datetime import {}\n", times.join(", ")));
    }
    if has(fields, Base::Decimal) {
        out.push_str("from decimal import Decimal\n");
    }
    if has(fields, Base::Uuid) {
        out.push_str("from uuid import UUID\n");
    }
    out.push('\n');
    out
}

/// `(path, text)` of every file of the feature, the test last.
pub(super) fn files(plan: &Plan<'_>) -> Vec<(String, String)> {
    let name = plan.name;
    let names = Names::of(name);
    let (one, row) = (names.one.as_str(), names.row.as_str());
    let all = ordered(plan.fields);
    let mut table = String::new();
    if plural(row) != name {
        table.push_str(&format!(", table=\"{name}\""));
    }
    if plan.tenants {
        table.push_str(", tenant=True");
    }
    let args: Vec<String> = all.iter().map(|one| format!("{0}=new.{0}", one.name)).collect();
    let add_row = if args.join(", ").len() < 60 {
        format!("        return add({row}({}))", args.join(", "))
    } else {
        let inner: String = args.iter().map(|one| format!("                {one},\n")).collect();
        format!("        return add(\n            {row}(\n{inner}            )\n        )")
    };
    let mut changed = vec![row.to_owned(), format!("where=[{row}.id == id]")];
    changed.extend(args.iter().cloned());
    let change_row = call(8, "change(", &changed, ")");
    let mut kept = vec!["id=id".to_owned(), "created=created".to_owned()];
    kept.extend(args.iter().cloned());
    let keep_row = call(8, &format!("self.rows[id] = {one}Out("), &kept, ")");
    // A cursor of rows in memory is a number, and the engine checks it.
    let (cursor, vector_words) = match plan.database {
        true => ("str | None", "Range, "),
        false => ("Annotated[str, Pattern(\"[0-9]{1,18}\")] | None", "Pattern, Range, "),
    };
    let other_tenant = match plan.tenants {
        true => "    other = caller(\"eve\", tenant=\"other\", allow=[*ADA.permissions])\n    \
                 assert client.get(f\"/{{name}}/{one.id}\", caller=other).status == 404\n",
        false => "",
    };
    let other_tenant = fill(other_tenant, &[("name", name)]);
    let values = values(plan, one);
    let imports = type_imports(plan.fields, false);
    let dto_imports = type_imports(plan.fields, true);
    let new_fields = lines(&all, Field::input_hint, true);
    let out_fields = lines(&all, Field::hint, false);
    let model_fields = lines(&all, Field::hint, true);
    let test_imports = test_imports(plan.fields);
    let tenant_field = if plan.tenants { "    tenant_id: str\n" } else { "" };
    let filled = |text: &str, imports: &str| {
        fill(
            text,
            &[
                ("name", name),
                ("Unit", &names.unit),
                ("One", one),
                ("Row", row),
                ("words", &names.words),
                ("CODE", &names.code),
                ("imports", imports),
                ("table", &table),
                ("tenant_field", tenant_field),
                ("fields", &model_fields),
                ("new_fields", &new_fields),
                ("out_fields", &out_fields),
                ("add_row", &add_row),
                ("change_row", &change_row),
                ("cursor", cursor),
                ("vector_words", vector_words),
                ("keep_row", &keep_row),
                ("values", &values),
                ("first", &all[0].name),
                ("other_tenant", &other_tenant),
            ],
        )
    };
    let file = |file: &str, text: String| (format!("features/{name}/{file}"), text);
    let mut out = vec![
        file("__init__.py", filled(INIT, "")),
        file("dto.py", filled(DTO, &dto_imports)),
        file("errors.py", filled(ERRORS, "")),
    ];
    match plan.database {
        true => out.extend([
            file("model.py", filled(MODEL, &imports)),
            file("repo.py", filled(REPO, "")),
            file("service.py", filled(SERVICE, "")),
        ]),
        false => out.push(file("service.py", filled(SERVICE_MEMORY, ""))),
    }
    out.push(file("unit.py", filled(UNIT, "")));
    out.push(file(&format!("test_{name}.py"), filled(TEST, &test_imports)));
    out
}
