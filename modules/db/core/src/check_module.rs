//! Startup checks of `take` and `put`, the steps of modules.

use crate::check_plan::{check_add, check_set};
use crate::check_value::Ctx;
use crate::error::Res;
use crate::model::{FieldId, Kind, Model, ModelId};
use crate::plan::Value;

/// The new values of a `take` or of the found row of a `put`. A link is not
/// written here: its owner check is only made for a new row.
pub(crate) fn change(ctx: &Ctx<'_>, model: ModelId, set: &[(FieldId, Value)], step: &str) -> Res<()> {
    if set.is_empty() && step == "take" {
        return Err(ctx.fail("take needs a value in set, else the next take gets the same rows"));
    }
    check_set(ctx, model, set)?;
    for (id, _) in set {
        let field = ctx.field(model, *id)?;
        if field.refers.is_some() {
            return Err(ctx.fail(format!(
                "{step} cannot set \"{}\", which links to another model; use change for it",
                field.name
            )));
        }
    }
    Ok(())
}

pub(crate) fn put(
    ctx: &Ctx<'_>,
    model: ModelId,
    values: &[(FieldId, Value)],
    on: &[FieldId],
    set: &[(FieldId, Value)],
) -> Res<()> {
    let owner = ctx.model(model)?;
    check_add(ctx, model, values, false)?;
    change(ctx, model, set, "put")?;
    for (index, id) in on.iter().enumerate() {
        let field = ctx.field(model, *id)?;
        if on[..index].contains(id) {
            return Err(ctx.fail(format!("put names \"{}\" twice in on=", field.name)));
        }
        if owner.tenant == Some(*id) {
            return Err(ctx.fail("leave the tenant out of on=; the engine adds it"));
        }
        if field.nullable {
            return Err(ctx.fail(format!(
                "\"{}\" can be empty, and two empty values are never equal; use a field that cannot be empty in on=",
                field.name
            )));
        }
        if field.kind == Kind::Json {
            return Err(ctx.fail(format!("\"{}\" is stored as JSON, so it cannot be in on=", field.name)));
        }
        let given = values
            .iter()
            .any(|(written, value)| written == id && !matches!(value, Value::Clock(_) | Value::Const(crate::datum::Datum::Null)));
        if !given {
            return Err(ctx.fail(format!("\"{}\" is in on=, so give it a value in values", field.name)));
        }
        if set.iter().any(|(written, _)| written == id) {
            return Err(ctx.fail(format!("\"{}\" picks the row, so remove it from set", field.name)));
        }
    }
    if rule_of(owner, on).is_none() {
        return Err(ctx.fail(format!(
            "put on {}: on= must be its key, or all fields of one unique rule (without the tenant)",
            owner.name
        )));
    }
    Ok(())
}

/// The columns, as the database has them, of the key or the unique rule whose
/// fields are `on` (the tenant of the rule is not written by the code).
pub(crate) fn rule_of(owner: &Model, on: &[FieldId]) -> Option<Vec<FieldId>> {
    if on == [owner.key] {
        return Some(vec![owner.key]);
    }
    owner.unique.iter().find_map(|rule| {
        // As `migrate` builds it: the tenant first, once, unless it is across tenants.
        let mut columns = Vec::with_capacity(rule.fields.len() + 1);
        if let Some(tenant) = owner.tenant.filter(|_| !rule.across_tenants) {
            columns.push(tenant);
        }
        for field in &rule.fields {
            if !columns.contains(field) {
                columns.push(*field);
            }
        }
        let named: Vec<FieldId> = columns.iter().copied().filter(|field| Some(*field) != owner.tenant).collect();
        let same = named.len() == on.len() && on.iter().all(|field| named.contains(field));
        same.then_some(columns)
    })
}
