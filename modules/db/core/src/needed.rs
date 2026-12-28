//! Which fields of each step are read later: by an answer, or by another step
//! through `Row`. A step gives back only these, so a read never fetches more.

use crate::model::{Catalog, FieldId};
use crate::plan::{Answer, Cond, Plan, Step, Test, Value};

/// A sealed field opens only with the key of its row: a step that gives one
/// gives the key too.
pub(crate) fn with_keys(cat: &Catalog, plan: &Plan, need: &mut [Vec<FieldId>]) {
    for (step, list) in plan.steps.iter().zip(need) {
        let Some(owner) = crate::compile_step::model_of(step).and_then(|id| cat.models.get(usize::from(id.0))) else {
            continue;
        };
        let sealed = |id: &FieldId| owner.fields.get(usize::from(id.0)).is_some_and(|field| field.encrypted);
        if list.iter().any(sealed) && !list.contains(&owner.key) {
            list.push(owner.key);
        }
    }
}

/// One list of fields for each step, without duplicates, in first-seen order.
#[must_use]
pub fn fields(plan: &Plan) -> Vec<Vec<FieldId>> {
    let mut need: Vec<Vec<FieldId>> = vec![Vec::new(); plan.steps.len()];
    let mut values: Vec<&Value> = Vec::new();
    for step in &plan.steps {
        step_values(step, &mut values);
    }
    answer_values(&plan.answer, &mut need, &mut values);
    for value in values {
        row_refs(value, &mut need);
    }
    for list in &mut need {
        let mut seen: Vec<FieldId> = Vec::with_capacity(list.len());
        list.retain(|field| {
            if seen.contains(field) {
                false
            } else {
                seen.push(*field);
                true
            }
        });
    }
    need
}

fn step_values<'a>(step: &'a Step, out: &mut Vec<&'a Value>) {
    match step {
        Step::Get { key, wheres, .. } => {
            out.push(key);
            conds(wheres, out);
        }
        Step::Find { wheres, limit, .. } | Step::Group { wheres, limit, .. } => {
            conds(wheres, out);
            out.extend(limit.iter());
        }
        Step::Count { wheres, .. } | Step::Remove { wheres, .. } => conds(wheres, out),
        Step::Add { values, each, .. } => {
            out.extend(values.iter().map(|(_, value)| value));
            out.extend(each.iter());
        }
        Step::Change { wheres, set, .. } => {
            conds(wheres, out);
            out.extend(set.iter().map(|(_, value)| value));
        }
        Step::Save { key, wheres, set, version, .. } => {
            out.push(key);
            conds(wheres, out);
            out.extend(set.iter().map(|(_, value)| value));
            out.extend(version.iter());
        }
        Step::SetMany { wheres, each, key, set, .. } => {
            conds(wheres, out);
            out.push(each);
            out.push(key);
            out.extend(set.iter().map(|(_, value)| value));
        }
        Step::Check { test, .. } => tests(test, out),
        Step::Take { wheres, limit, set, .. } => {
            conds(wheres, out);
            out.push(limit);
            out.extend(set.iter().map(|(_, value)| value));
        }
        Step::Put { values, set, .. } => {
            out.extend(values.iter().map(|(_, value)| value));
            out.extend(set.iter().map(|(_, value)| value));
        }
        Step::Page { wheres, size, cursor, .. } => {
            conds(wheres, out);
            out.push(size);
            out.push(cursor);
        }
    }
}

fn answer_values<'a>(answer: &'a Answer, need: &mut [Vec<FieldId>], out: &mut Vec<&'a Value>) {
    match answer {
        Answer::Nothing => {}
        Answer::Value(value) => out.push(value),
        Answer::Rows { step, fields } | Answer::Page { step, fields } | Answer::NamedPage { step, fields, .. } => {
            if let Some(list) = need.get_mut(usize::from(step.0)) {
                list.extend(fields.iter().map(|(_, field)| *field));
            }
        }
        Answer::Column { step, field } => {
            if let Some(list) = need.get_mut(usize::from(step.0)) {
                list.push(*field);
            }
        }
        Answer::Groups { .. } => {}
        Answer::Object(items) => {
            for (_, inner) in items {
                answer_values(inner, need, out);
            }
        }
        Answer::List(items) => {
            for inner in items {
                answer_values(inner, need, out);
            }
        }
    }
}

fn conds<'a>(items: &'a [Cond], out: &mut Vec<&'a Value>) {
    for item in items {
        match item {
            Cond::Compare { value, .. }
            | Cond::Contains { value, .. }
            | Cond::StartsWith { value, .. }
            | Cond::Search { value, .. } => out.push(value),
            Cond::In { values, .. } => out.push(values),
            Cond::InRows { wheres, .. } | Cond::All(wheres) | Cond::Any(wheres) => {
                conds(wheres, out);
            }
            Cond::Not(inner) => conds(std::slice::from_ref(inner.as_ref()), out),
            Cond::Given { value, part } => {
                out.push(value);
                conds(std::slice::from_ref(part.as_ref()), out);
            }
        }
    }
}

fn tests<'a>(test: &'a Test, out: &mut Vec<&'a Value>) {
    match test {
        Test::Compare { left, right, .. } => {
            out.push(left);
            out.push(right);
        }
        Test::All(items) | Test::Any(items) => {
            for item in items {
                tests(item, out);
            }
        }
        Test::Not(inner) => tests(inner, out),
    }
}

/// A `Row` reads a field of an earlier step, so that step must give it.
fn row_refs(value: &Value, need: &mut [Vec<FieldId>]) {
    match value {
        Value::Row { step, field } => {
            if let Some(list) = need.get_mut(usize::from(step.0)) {
                list.push(*field);
            }
        }
        Value::Math { left, right, .. } => {
            row_refs(left, need);
            row_refs(right, need);
        }
        Value::Clock(Some(plus)) => row_refs(plus, need),
        Value::Const(_)
        | Value::Clock(None)
        | Value::Inserted(_)
        | Value::Arg { .. }
        | Value::Counted(_)
        | Value::Now
        | Value::Caller(_)
        | Value::Item { .. }
        | Value::Column(_) => {}
    }
}
