//! The cells of `db.load/1`: the inverse of `v2_db::decode`.

use v2_db::datum::Datum;
use v2_db::model::{Catalog, Field, Kind, Made, Model, OnDelete};
use v2_db::plan::{Answer, CallerPart, Cond, Math, Plan, Sign, Step, Test, Value};
use v2_sdk::{Error, Val};

use crate::schema::refused;

fn list(items: impl IntoIterator<Item = Val>) -> Val {
    Val::list(items)
}

fn word(word: &str) -> Val {
    Val::Text(word.to_owned())
}

fn int(number: impl Into<i64>) -> Val {
    Val::Int(number.into())
}

fn variant<const N: usize>(name: &str, parts: [Val; N]) -> Val {
    list(std::iter::once(word(name)).chain(parts))
}

fn maybe<T>(value: Option<T>, cell: impl FnOnce(T) -> Val) -> Val {
    value.map_or(Val::Null, cell)
}

/// A value: a time and a list are tagged.
pub fn datum(value: &Datum) -> Val {
    match value {
        Datum::Null => Val::Null,
        Datum::Bool(flag) => Val::Bool(*flag),
        Datum::Int(number) => Val::Int(*number),
        Datum::Float(number) => Val::Float(*number),
        Datum::Text(text) => Val::Text(text.to_string()),
        Datum::Bytes(bytes) => Val::Bytes(bytes.to_vec()),
        Datum::Time(micros) => variant("time", [Val::Int(*micros)]),
        Datum::Duration(micros) => variant("span", [Val::Int(*micros)]),
        Datum::List(items) => list(std::iter::once(word("list")).chain(items.iter().map(datum))),
    }
}

pub(crate) fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Bool => "bool",
        Kind::Int => "int",
        Kind::Float => "float",
        Kind::Text => "text",
        Kind::Date => "date",
        Kind::TimeOfDay => "timeofday",
        Kind::Duration => "duration",
        Kind::Time => "time",
        Kind::Uuid => "uuid",
        Kind::Bytes => "bytes",
        Kind::Decimal => "decimal",
        Kind::Json => "json",
    }
}

fn field(field: &Field) -> Val {
    let made = |made| {
        word(match made {
            Made::Key => "key",
            Made::Now => "now",
            Made::Version => "version",
            Made::Sorted => "sorted",
        })
    };
    list([
        word(&field.name),
        word(kind(field.kind)),
        Val::Bool(field.nullable),
        maybe(field.made, made),
        maybe(field.default.as_ref(), datum),
        maybe(field.refers, |link| {
            let on_delete = match link.on_delete {
                OnDelete::Restrict => "restrict",
                OnDelete::Cascade => "cascade",
                OnDelete::SetNull => "set_null",
            };
            list([int(link.model.0), word(on_delete)])
        }),
        Val::Bool(field.encrypted),
        Val::Bool(field.searchable),
        // A module table has no JSON field and no bytes field.
        Val::Null,
        Val::Int(i64::from(field.max_bytes)),
    ])
}

fn model(model: &Model) -> Val {
    let ids = |ids: &[v2_db::model::FieldId]| list(ids.iter().map(|id| int(id.0)));
    list([
        word(&model.name),
        word(&model.table),
        list(model.fields.iter().map(field)),
        int(model.key.0),
        // "none" says on purpose that the rows belong to no tenant.
        model.tenant.map_or_else(|| word("none"), |id| int(id.0)),
        maybe(model.deleted, |id| int(id.0)),
        maybe(model.version, |id| int(id.0)),
        list(model.unique.iter().map(|rule| list([ids(&rule.fields), Val::Bool(rule.across_tenants)]))),
        list(model.index.iter().map(|index| ids(index))),
    ])
}

/// The catalog cell.
pub fn catalog(catalog: &Catalog) -> Val {
    list([list(catalog.models.iter().map(model))])
}

fn value(said: &Value) -> Val {
    match said {
        Value::Const(constant) => variant("const", [datum(constant)]),
        Value::Arg { arg, path } => variant("arg", [int(*arg), list(path.iter().map(|at| int(*at)))]),
        Value::Row { step, field } => variant("row", [int(step.0), int(field.0)]),
        Value::Counted(step) => variant("counted", [int(step.0)]),
        Value::Inserted(step) => variant("was_new", [int(step.0)]),
        Value::Clock(plus) => variant("clock", [maybe(plus.as_deref(), value)]),
        Value::Now => variant("now", []),
        // Only the app has rules of `only`; the database refuses this from a module.
        Value::Caller(part) => variant("caller", [Val::from(match part {
            CallerPart::User => "user",
            CallerPart::Tenant => "tenant",
            CallerPart::Permissions => "permissions",
        })]),
        Value::Item { path } => variant("item", [list(path.iter().map(|at| int(*at)))]),
        Value::Column(field) => variant("column", [int(field.0)]),
        Value::Math { op, left, right } => {
            let op = match op {
                Math::Add => "add",
                Math::Sub => "sub",
                Math::Mul => "mul",
            };
            variant("math", [word(op), value(left), value(right)])
        }
    }
}

fn sign(sign: Sign) -> Val {
    word(match sign {
        Sign::Equal => "equal",
        Sign::NotEqual => "not_equal",
        Sign::Less => "less",
        Sign::LessEqual => "less_equal",
        Sign::Greater => "greater",
        Sign::GreaterEqual => "greater_equal",
    })
}

fn conds(said: &[Cond]) -> Val {
    list(said.iter().map(cond))
}

fn cond(said: &Cond) -> Val {
    match said {
        Cond::Compare { field, sign: how, value: to } => variant("compare", [int(field.0), sign(*how), value(to)]),
        Cond::In { field, values } => variant("in", [int(field.0), value(values)]),
        Cond::InRows { field, model, take, wheres } => {
            variant("in_rows", [int(field.0), int(model.0), int(take.0), conds(wheres)])
        }
        Cond::Contains { field, value: text, fold } => {
            variant(if *fold { "contains_nocase" } else { "contains" }, [int(field.0), value(text)])
        }
        Cond::StartsWith { field, value: text, fold } => {
            variant(if *fold { "starts_with_nocase" } else { "starts_with" }, [int(field.0), value(text)])
        }
        Cond::Search { field, value: text } => variant("search", [int(field.0), value(text)]),
        Cond::All(all) => variant("all", [conds(all)]),
        Cond::Any(any) => variant("any", [conds(any)]),
        Cond::Not(inner) => variant("not", [cond(inner)]),
        Cond::Given { value: when, part } => variant("given", [value(when), cond(part)]),
    }
}

fn test(said: &Test) -> Val {
    match said {
        Test::Compare { left, sign: how, right } => variant("compare", [value(left), sign(*how), value(right)]),
        Test::All(all) => variant("all", [list(all.iter().map(test))]),
        Test::Any(any) => variant("any", [list(any.iter().map(test))]),
        Test::Not(inner) => variant("not", [test(inner)]),
    }
}

fn pairs(set: &[(v2_db::model::FieldId, Value)]) -> Val {
    list(set.iter().map(|(field, to)| list([int(field.0), value(to)])))
}

fn step(said: &Step) -> Result<Val, Error> {
    let order = |order: &[v2_db::plan::Order]| list(order.iter().map(|one| list([int(one.field.0), Val::Bool(one.down)])));
    Ok(match said {
        Step::Get { model, key, lock, wheres: _ } => variant("get", [int(model.0), value(key), Val::Bool(*lock)]),
        Step::Find { model, wheres, order: by, limit, lock } => variant(
            "find",
            [int(model.0), conds(wheres), order(by), maybe(limit.as_ref(), value), Val::Bool(*lock)],
        ),
        Step::Count { model, wheres } => variant("count", [int(model.0), conds(wheres)]),
        Step::Add { model, values, each } => variant("add", [int(model.0), pairs(values), maybe(each.as_ref(), value)]),
        Step::Change { model, wheres, set } => variant("change", [int(model.0), conds(wheres), pairs(set)]),
        Step::Remove { model, wheres } => variant("remove", [int(model.0), conds(wheres)]),
        Step::Check { test: what, error } => {
            variant("check", [test(what), list([word(&error.code), word(&error.message)])])
        }
        Step::Page { model, wheres, order: by, size, cursor } => {
            variant("page", [int(model.0), conds(wheres), order(by), value(size), value(cursor)])
        }
        Step::Take { model, wheres, order: by, limit, set } => {
            variant("take", [int(model.0), conds(wheres), order(by), value(limit), pairs(set)])
        }
        Step::Put { model, values, on, set } => {
            let on = list(on.iter().map(|id| int(id.0)));
            variant("put", [int(model.0), pairs(values), on, pairs(set)])
        }
        Step::Save { .. } | Step::Group { .. } | Step::SetMany { .. } => {
            return Err(refused("a module function", "it has no save, group or set_many step"));
        }
    })
}

fn answer(said: &Answer) -> Result<Val, Error> {
    let named = |fields: &[(Box<str>, v2_db::model::FieldId)]| {
        list(fields.iter().map(|(name, id)| list([word(name), int(id.0)])))
    };
    Ok(match said {
        Answer::Nothing => variant("nothing", []),
        Answer::Value(of) => variant("value", [value(of)]),
        Answer::Rows { step, fields } => variant("rows", [int(step.0), named(fields)]),
        Answer::Page { step, fields } => variant("page", [int(step.0), named(fields)]),
        Answer::NamedPage { .. } => return Err(refused("a module function", "its page is `items` and `next`")),
        Answer::Column { .. } => return Err(refused("a module function", "it has no `load`")),
        Answer::Groups { .. } => return Err(refused("a module function", "it has no groups")),
        Answer::Object(items) => {
            let items = items
                .iter()
                .map(|(name, inner)| Ok(list([word(name), answer(inner)?])))
                .collect::<Result<Vec<_>, Error>>()?;
            variant("object", [Val::List(items)])
        }
        Answer::List(items) => {
            let items = items.iter().map(answer).collect::<Result<Vec<_>, Error>>()?;
            variant("list", [Val::List(items)])
        }
    })
}

/// The cell of one plan.
pub fn plan(plan: &Plan) -> Result<Val, Error> {
    let steps = plan.steps.iter().map(step).collect::<Result<Vec<_>, _>>()?;
    Ok(list([word(&plan.name), Val::List(steps), answer(&plan.answer)?]))
}
