//! Startup checks of one plan: every step and the answer. Values, kinds and
//! encryption are in `check_value`; this file knows the shape of each step.

use crate::check_value::{self as cv, plain, scalar, Allow, Ctx};
use crate::datum::Datum;
use crate::search;
use crate::error::{Error, Res};
use crate::model::{Catalog, Field, FieldId, Kind, ModelId};
use crate::plan::{Answer, Cond, Order, Plan, Step, Sum, Test, Value};

pub const MAX_STEPS: usize = 512;
/// Each `optional(...)` doubles the variants of a plan: 2^12 = 4096, most of them
/// made at their first use (`variants.rs`).
pub const MAX_GIVEN: usize = 12;
/// The most rows one read or group may return. A bigger answer needs a page.
pub const MAX_ROWS: i64 = 10_000;
pub const MAX_PAGE: i64 = 1_000;
/// The most rows of one `set_many`.
pub const MAX_SET: usize = 1_000;

/// Checks the plan. Returns the number of `optional(...)` conditions.
pub fn check(cat: &Catalog, plan: &Plan) -> Res<usize> {
    let at = format!("check_plan: plan \"{}\"", plan.name);
    if plan.steps.len() > MAX_STEPS {
        return Err(Error::new(
            at,
            format!("{} steps; split the function, the limit is {MAX_STEPS}", plan.steps.len()),
        ));
    }
    let mut givens = 0;
    for (index, step) in plan.steps.iter().enumerate() {
        let ctx = Ctx {
            cat,
            steps: &plan.steps,
            index,
            rule: false,
            at: format!("{at} step {index}"),
        };
        check_step(&ctx, step, &mut givens)?;
    }
    let ctx = Ctx {
        cat,
        steps: &plan.steps,
        index: plan.steps.len(),
        rule: false,
        at: format!("{at} answer"),
    };
    check_answer(&ctx, &plan.answer)?;
    if givens > MAX_GIVEN {
        return Err(Error::new(
            at,
            format!("{givens} optional(...) conditions; the limit is {MAX_GIVEN}; use a second function"),
        ));
    }
    Ok(givens)
}

fn check_step(ctx: &Ctx<'_>, step: &Step, givens: &mut usize) -> Res<()> {
    match step {
        Step::Get { model, key, wheres, .. } => {
            check_wheres(ctx, *model, wheres, givens)?;
            let key_field = key_of(ctx, *model)?;
            cv::value(ctx, key, Allow::NONE)?;
            cv::fits(ctx, key_field, key)?;
            plain(ctx, key_field, "compared")
        }
        Step::Find { model, wheres, order, limit, .. } => {
            ctx.model(*model)?;
            check_wheres(ctx, *model, wheres, givens)?;
            check_orders(ctx, *model, order)?;
            check_size(ctx, limit.as_ref(), MAX_ROWS)
        }
        Step::Count { model, wheres } | Step::Remove { model, wheres } => {
            ctx.model(*model)?;
            check_wheres(ctx, *model, wheres, givens)
        }
        Step::Add { model, values, each } => {
            check_add(ctx, *model, values, each.is_some())?;
            match each {
                Some(each) => cv::value(ctx, each, Allow::NONE),
                None => Ok(()),
            }
        }
        Step::Change { model, wheres, set } => {
            check_wheres(ctx, *model, wheres, givens)?;
            check_set(ctx, *model, set)
        }
        Step::Save { model, key, wheres, set, version } => {
            check_wheres(ctx, *model, wheres, givens)?;
            let key_field = key_of(ctx, *model)?;
            cv::value(ctx, key, Allow::NONE)?;
            cv::fits(ctx, key_field, key)?;
            plain(ctx, key_field, "compared")?;
            check_set(ctx, *model, set)?;
            if let Some(version) = version {
                let owner = ctx.model(*model)?;
                let Some(version_id) = owner.version else {
                    return Err(ctx.fail(format!(
                        "save with a version, but {} has no version field; add one or drop the version",
                        owner.name
                    )));
                };
                cv::value(ctx, version, Allow::NONE)?;
                cv::fits(ctx, ctx.field(*model, version_id)?, version)?;
            }
            Ok(())
        }
        Step::SetMany { model, wheres, each, key, set } => {
            check_wheres(ctx, *model, wheres, givens)?;
            check_set_many(ctx, *model, each, key, set)
        }
        Step::Check { test, .. } => check_test(ctx, test),
        Step::Group { model, wheres, by, sums, order, limit } => {
            ctx.model(*model)?;
            check_wheres(ctx, *model, wheres, givens)?;
            for id in by {
                plain(ctx, ctx.field(*model, *id)?, "grouped")?;
                scalar(ctx, ctx.field(*model, *id)?, "grouped")?;
            }
            for (sum, field) in sums {
                check_sum(ctx, *model, *sum, *field)?;
            }
            let places = by.len() + sums.len();
            for (place, _) in order {
                if usize::from(*place) >= places {
                    return Err(ctx.fail(format!(
                        "order place {place} is out of range; the group has {places} columns"
                    )));
                }
            }
            check_size(ctx, limit.as_ref(), MAX_ROWS)
        }
        Step::Take { model, wheres, order, limit, set } => {
            ctx.model(*model)?;
            check_wheres(ctx, *model, wheres, givens)?;
            check_orders(ctx, *model, order)?;
            check_size(ctx, Some(limit), MAX_ROWS)?;
            cv::value(ctx, limit, Allow::NONE)?;
            for (field, _) in set {
                if ctx.field(*model, *field)?.encrypted {
                    return Err(ctx.fail("take cannot write an encrypted field, because it is bound to one row; use save"));
                }
            }
            crate::check_module::change(ctx, *model, set, "take")
        }
        Step::Put { model, values, on, set } => {
            for (field, _) in values.iter().chain(set) {
                if ctx.field(*model, *field)?.encrypted {
                    return Err(ctx.fail("put cannot write an encrypted field, because the key of an existing row is not known; use get, then add or save"));
                }
            }
            crate::check_module::put(ctx, *model, values, on, set)
        }
        Step::Page { model, wheres, order, size, cursor } => {
            ctx.model(*model)?;
            check_wheres(ctx, *model, wheres, givens)?;
            if order.is_empty() {
                return Err(ctx.fail("a page needs an order, for example its key; a page cannot be cut without one"));
            }
            check_orders(ctx, *model, order)?;
            check_page_size(ctx, size)?;
            // None: always the first page.
            if !matches!(cursor, Value::Arg { .. } | Value::Const(Datum::Null)) {
                return Err(ctx.fail("the cursor must be an argument, so the caller sends back the last values, or None"));
            }
            cv::value(ctx, cursor, Allow::NONE)
        }
    }
}

/// The key field of a model, checked as a value that is compared.
fn key_of<'c>(ctx: &'c Ctx<'_>, model: ModelId) -> Res<&'c Field> {
    let owner = ctx.model(model)?;
    ctx.field(model, owner.key)
}

pub(crate) fn check_wheres(ctx: &Ctx<'_>, model: ModelId, wheres: &[Cond], givens: &mut usize) -> Res<()> {
    for cond in wheres {
        check_cond(ctx, cond, model, true, givens)?;
    }
    Ok(())
}

/// `given_ok` is true where `optional(...)` may stand: at the top of `where=`,
/// inside `all(...)`, and under `optional(...)` itself.
fn check_cond(ctx: &Ctx<'_>, cond: &Cond, model: ModelId, given_ok: bool, givens: &mut usize) -> Res<()> {
    match cond {
        Cond::Compare { field, sign, value } => {
            let owner = ctx.field(model, *field)?;
            if owner.encrypted && ctx.model(model)?.blind_of(*field).is_some() {
                if !matches!(sign, crate::plan::Sign::Equal | crate::plan::Sign::NotEqual) {
                    return Err(ctx.fail(format!("field \"{}\" is encrypted: it is compared with == and != only", owner.name)));
                }
                cv::value(ctx, value, Allow::NONE)?;
                return cv::fits(ctx, owner, value);
            }
            plain(ctx, owner, "compared")?;
            // Whether it is empty can be asked of any field.
            if !matches!(value, Value::Const(Datum::Null)) {
                let equality = matches!(sign, crate::plan::Sign::Equal | crate::plan::Sign::NotEqual);
                if !(owner.kind == Kind::Bytes && equality) {
                    scalar(ctx, owner, "compared")?;
                }
            }
            if let Value::Clock(plus) = value {
                return cv::clock(ctx, owner, plus.as_deref());
            }
            cv::value(ctx, value, Allow::NONE)?;
            cv::fits(ctx, owner, value)?;
            if matches!(value, Value::Const(Datum::Null))
                && !matches!(sign, crate::plan::Sign::Equal | crate::plan::Sign::NotEqual)
            {
                return Err(ctx.fail(format!(
                    "field \"{}\" compared with None: only equal and not_equal can ask for empty; write the sign as equal or not_equal",
                    owner.name
                )));
            }
            Ok(())
        }
        Cond::In { field, values } => {
            let owner = ctx.field(model, *field)?;
            plain(ctx, owner, "compared")?;
            scalar(ctx, owner, "compared")?;
            cv::value(ctx, values, Allow::NONE)?;
            match values {
                Value::Const(Datum::List(items)) => {
                    for item in items.iter() {
                        cv::fits(ctx, owner, &Value::Const(item.clone()))?;
                    }
                    Ok(())
                }
                Value::Const(_) => Err(ctx.fail("in needs a list; write a list of values or an arg")),
                _ => Ok(()),
            }
        }
        Cond::InRows { field, model: other, take, wheres } => {
            plain(ctx, ctx.field(model, *field)?, "compared")?;
            plain(ctx, ctx.field(*other, *take)?, "compared")?;
            scalar(ctx, ctx.field(model, *field)?, "compared")?;
            scalar(ctx, ctx.field(*other, *take)?, "compared")?;
            check_wheres(ctx, *other, wheres, givens)
        }
        Cond::Contains { field, value, .. } | Cond::StartsWith { field, value, .. } => {
            let owner = ctx.field(model, *field)?;
            plain(ctx, owner, "searched by text")?;
            if !matches!(owner.kind, Kind::Text | Kind::Uuid) {
                return Err(ctx.fail(format!("field \"{}\" is {}; contains and starts_with need text", owner.name, cv::kind_name(owner.kind))));
            }
            cv::value(ctx, value, Allow::NONE)
        }
        Cond::Search { field, value } => {
            let owner = ctx.field(model, *field)?;
            plain(ctx, owner, "searched")?;
            if !owner.searchable {
                return Err(ctx.fail(format!("field \"{}\" is not searchable; mark it searchable or use contains", owner.name)));
            }
            if let Value::Const(Datum::Text(text)) = value
                && let Some(why) = search::refusal(text)
            {
                return Err(ctx.fail(why));
            }
            cv::value(ctx, value, Allow::NONE)
        }
        Cond::All(items) => {
            for item in items {
                check_cond(ctx, item, model, given_ok, givens)?;
            }
            Ok(())
        }
        Cond::Any(items) => {
            for item in items {
                check_cond(ctx, item, model, false, givens)?;
            }
            Ok(())
        }
        Cond::Not(inner) => check_cond(ctx, inner, model, false, givens),
        Cond::Given { value, part } => {
            if !given_ok {
                return Err(ctx.fail(
                    "optional(...) works only at the top of where= or inside all(...); move it there",
                ));
            }
            if !matches!(value, Value::Arg { .. }) {
                return Err(ctx.fail("optional(...) checks an argument; pass the argument itself, not a computed value"));
            }
            *givens += 1;
            check_cond(ctx, part, model, true, givens)
        }
    }
}

pub(crate) fn check_orders(ctx: &Ctx<'_>, model: ModelId, order: &[Order]) -> Res<()> {
    for item in order {
        plain(ctx, ctx.field(model, item.field)?, "sorted")?;
        scalar(ctx, ctx.field(model, item.field)?, "sorted")?;
    }
    Ok(())
}

fn check_sum(ctx: &Ctx<'_>, model: ModelId, sum: Sum, field: Option<FieldId>) -> Res<()> {
    let Some(id) = field else {
        return match sum {
            Sum::Count => Ok(()),
            _ => Err(ctx.fail(format!("sum {sum:?} needs a field; name the field to sum"))),
        };
    };
    let owner = ctx.field(model, id)?;
    match sum {
        Sum::Count => Ok(()),
        Sum::Sum | Sum::Average => {
            plain(ctx, owner, "summed")?;
            // Durations add up; their average is not a whole number of microseconds.
            if matches!(owner.kind, Kind::Int | Kind::Float | Kind::Decimal) || (sum == Sum::Sum && owner.kind == Kind::Duration) {
                Ok(())
            } else {
                Err(ctx.fail(format!("field \"{}\" is {}; sum needs int, float, decimal or timedelta, and average int, float or decimal", owner.name, cv::kind_name(owner.kind))))
            }
        }
        Sum::CountDistinct | Sum::Least | Sum::Most => {
            plain(ctx, owner, "compared")?;
            scalar(ctx, owner, "compared")
        }
    }
}

/// A limit: a number from 1 to `max`, or an argument.
pub(crate) fn check_size(ctx: &Ctx<'_>, limit: Option<&Value>, max: i64) -> Res<()> {
    match limit {
        None | Some(Value::Arg { .. }) => Ok(()),
        Some(Value::Const(Datum::Int(n))) if (1..=max).contains(n) => Ok(()),
        Some(Value::Const(Datum::Int(n))) => Err(ctx.fail(format!(
            "limit {n} is out of range; write 1 to {max}, or use a page for more rows"
        ))),
        Some(_) => Err(ctx.fail("limit must be a whole number or an argument")),
    }
}

fn check_page_size(ctx: &Ctx<'_>, size: &Value) -> Res<()> {
    match size {
        Value::Arg { .. } => Ok(()),
        Value::Const(Datum::Int(n)) if (1..=MAX_PAGE).contains(n) => Ok(()),
        _ => Err(ctx.fail(format!("page size must be a number from 1 to {MAX_PAGE}, or an argument"))),
    }
}

/// `set_many`: the key picks each row, and the other fields are written as they are.
fn check_set_many(ctx: &Ctx<'_>, model: ModelId, each: &Value, key: &Value, set: &[(FieldId, Value)]) -> Res<()> {
    if !matches!(each, Value::Arg { .. }) || !matches!(key, Value::Item { .. }) {
        return Err(ctx.fail("set_many takes its rows from one list argument, such as set_many(Task, new.moves)"));
    }
    if set.is_empty() {
        return Err(ctx.fail("set_many has nothing to write; give the rows a field besides the key"));
    }
    ctx.model(model)?;
    for (place, (id, value)) in set.iter().enumerate() {
        let field = ctx.field(model, *id)?;
        reject_engine_field(ctx, model, *id, true)?;
        if set[..place].iter().any(|(before, _)| before == id) {
            return Err(ctx.fail(format!("\"{}\" is written twice; name each field once", field.name)));
        }
        if !matches!(value, Value::Item { .. }) {
            return Err(ctx.fail(format!("the value of \"{}\" must come from the rows of set_many", field.name)));
        }
    }
    cv::value(ctx, each, Allow::NONE)
}

/// `add`: no engine field, no `Column`; every required field is given.
pub(crate) fn check_add(ctx: &Ctx<'_>, model: ModelId, values: &[(FieldId, Value)], each: bool) -> Res<()> {
    let owner = ctx.model(model)?;
    for (id, value) in values {
        let field = ctx.field(model, *id)?;
        reject_engine_field(ctx, model, *id, false)?;
        if let Value::Clock(plus) = value {
            cv::new_clock(ctx, field, plus.as_deref())?;
            continue;
        }
        cv::value(ctx, value, Allow { column: None, item: each })?;
        cv::fits(ctx, field, value)?;
        if matches!(value, Value::Const(Datum::Null)) && !field.nullable {
            return Err(ctx.fail(format!("field \"{}\" is not nullable; give it a value", field.name)));
        }
    }
    for (index, field) in owner.fields.iter().enumerate() {
        let id = FieldId(index as u16);
        if values.iter().any(|(given, _)| *given == id) || is_engine_made(owner, id, field) {
            continue;
        }
        if !field.nullable && field.default.is_none() {
            return Err(ctx.fail(format!(
                "field \"{}\" is required; give it in add(...) or give it a default",
                field.name
            )));
        }
    }
    Ok(())
}

/// Fields the engine fills itself on `add`.
fn is_engine_made(owner: &crate::model::Model, id: FieldId, field: &Field) -> bool {
    owner.tenant == Some(id)
        || owner.version == Some(id)
        || owner.deleted == Some(id)
        || field.made.is_some()
}

/// `change` and `save`: the same rules, and `Column` is allowed.
pub(crate) fn check_set(ctx: &Ctx<'_>, model: ModelId, set: &[(FieldId, Value)]) -> Res<()> {
    for (id, value) in set {
        let field = ctx.field(model, *id)?;
        reject_engine_field(ctx, model, *id, true)?;
        if let Value::Clock(plus) = value {
            cv::new_clock(ctx, field, plus.as_deref())?;
            continue;
        }
        cv::value(ctx, value, Allow { column: Some(model), item: false })?;
        cv::fits(ctx, field, value)?;
        if matches!(value, Value::Const(Datum::Null)) && !field.nullable {
            return Err(ctx.fail(format!("field \"{}\" is not nullable; give it a value", field.name)));
        }
    }
    Ok(())
}

/// The engine owns the tenant, the version, the deleted mark and a made key. A key
/// does not change once it is set. A write that names one of these is refused.
fn reject_engine_field(ctx: &Ctx<'_>, model: ModelId, id: FieldId, in_set: bool) -> Res<()> {
    let owner = ctx.model(model)?;
    let name = ctx.field(model, id)?.name.clone();
    if owner.tenant == Some(id) {
        return Err(ctx.fail(format!("\"{name}\" is the tenant; the engine fills it from the request, so remove it")));
    }
    if owner.version == Some(id) {
        return Err(ctx.fail(format!("\"{name}\" is the version; the engine counts it, so remove it")));
    }
    if owner.deleted == Some(id) {
        return Err(ctx.fail(format!("\"{name}\" marks deleted rows; use remove(...) instead of setting it")));
    }
    let field = ctx.field(model, id)?;
    // An add may give a UUID key; a counted key is the database's own.
    if field.made == Some(crate::model::Made::Key) && (in_set || field.kind != Kind::Uuid) {
        return Err(ctx.fail(format!("\"{name}\" is a made key; the database makes it, so remove it")));
    }
    if in_set && owner.key == id {
        return Err(ctx.fail(format!("\"{name}\" is the key of the row; a key does not change, so remove it from set")));
    }
    Ok(())
}

fn check_test(ctx: &Ctx<'_>, test: &Test) -> Res<()> {
    match test {
        Test::Compare { left, right, .. } => {
            cv::value(ctx, left, Allow::NONE)?;
            cv::value(ctx, right, Allow::NONE)?;
            cv::comparable(ctx, left, right)
        }
        Test::All(items) | Test::Any(items) => items.iter().try_for_each(|item| check_test(ctx, item)),
        Test::Not(inner) => check_test(ctx, inner),
    }
}

fn check_answer(ctx: &Ctx<'_>, answer: &Answer) -> Res<()> {
    match answer {
        Answer::Nothing => Ok(()),
        Answer::Value(value) => cv::value(ctx, value, Allow::NONE),
        Answer::Rows { step, fields } => {
            let wanted = [StepKind::Get, StepKind::Find, StepKind::Add, StepKind::Take, StepKind::Put];
            let model = rows_model(ctx, *step, &wanted)?;
            fields.iter().try_for_each(|(_, id)| ctx.field(model, *id).map(|_| ()))
        }
        Answer::Page { step, fields } | Answer::NamedPage { step, fields, .. } => {
            let model = rows_model(ctx, *step, &[StepKind::Page])?;
            fields.iter().try_for_each(|(_, id)| ctx.field(model, *id).map(|_| ()))
        }
        Answer::Column { step, field } => {
            let model = rows_model(ctx, *step, &[StepKind::Get, StepKind::Find])?;
            ctx.field(model, *field).map(|_| ())
        }
        Answer::Groups { step, names } => {
            rows_model(ctx, *step, &[StepKind::Group])?;
            match &ctx.steps[usize::from(step.0)] {
                Step::Group { by, sums, .. } if by.len() + sums.len() == names.len() => Ok(()),
                _ => Err(ctx.fail(format!(
                    "the group names are {}; write one name for each field of by= and each sum",
                    names.len()
                ))),
            }
        }
        Answer::Object(items) => items.iter().try_for_each(|(_, inner)| check_answer(ctx, inner)),
        Answer::List(items) => items.iter().try_for_each(|inner| check_answer(ctx, inner)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepKind {
    Get,
    Find,
    Add,
    Page,
    Group,
    Take,
    Put,
}

/// The model of a step that the answer reads. The kind must be one of `wanted`.
fn rows_model(ctx: &Ctx<'_>, step: crate::plan::StepId, wanted: &[StepKind]) -> Res<ModelId> {
    let index = usize::from(step.0);
    let Some(found) = ctx.steps.get(index) else {
        return Err(ctx.fail(format!("step {} does not exist", step.0)));
    };
    let (kind, model) = match found {
        Step::Get { model, .. } => (StepKind::Get, *model),
        Step::Find { model, .. } => (StepKind::Find, *model),
        Step::Add { model, .. } => (StepKind::Add, *model),
        Step::Page { model, .. } => (StepKind::Page, *model),
        Step::Group { model, .. } => (StepKind::Group, *model),
        Step::Take { model, .. } => (StepKind::Take, *model),
        Step::Put { model, .. } => (StepKind::Put, *model),
        _ => return Err(ctx.fail(format!("step {} gives no rows; answer with a get, find, add, page or group", step.0))),
    };
    if wanted.contains(&kind) {
        Ok(model)
    } else {
        Err(ctx.fail(format!("step {} is the wrong kind for this answer; answer with its own kind", step.0)))
    }
}
