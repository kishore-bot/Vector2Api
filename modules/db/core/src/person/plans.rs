//! The statements of the marks, as ordinary plans, so every database runs them
//! with its tenant condition, its encryption and its cache.

use std::collections::BTreeMap;

use crate::datum::Datum;
use crate::model::{BLIND, Catalog, FieldId, Made, Model, ModelId};
use crate::person::check::Path;
use crate::person::marks::{Marks, Mode, Owner};
use crate::person::{Level, Source};
use crate::plan::{Answer, Cond, Order, Plan, Sign, Step, StepId, Value};

/// The rows of one page.
pub(crate) const PART: i64 = 200;

fn arg(arg: u16) -> Value {
    Value::Arg { arg, path: Vec::new() }
}

/// Every field but the hash columns of encrypted fields and the sort columns.
fn shown(model: &Model) -> Vec<(Box<str>, FieldId)> {
    let hash = |name: &str| {
        name.strip_suffix(BLIND)
            .is_some_and(|base| model.fields.iter().any(|field| field.encrypted && *field.name == *base))
    };
    (0_u16..)
        .zip(&model.fields)
        .filter(|(_, field)| !hash(&field.name) && field.made != Some(Made::Sorted))
        .map(|(at, field)| (field.name.clone(), FieldId(at)))
        .collect()
}

/// `[users or parent keys, cursor]` -> a page of the rows.
fn page(catalog: &Catalog, model: ModelId, field: FieldId) -> Plan {
    let found = catalog.model(model);
    let step = Step::Page {
        model,
        wheres: vec![Cond::In { field, values: arg(0) }],
        order: vec![Order { field: found.key, down: false }],
        size: Value::Const(Datum::Int(PART)),
        cursor: arg(1),
    };
    let answer = Answer::Page { step: StepId(0), fields: shown(found) };
    Plan { name: format!("person page of {}", found.name).into(), steps: vec![step], answer }
}

/// Of a chain: the parent of a row, its parent and so on still lead to the user
/// (argument 2), in the same statement. A row that changed owner since it was
/// read stays. None for a field that holds the user id itself.
fn owned(catalog: &Catalog, path: &[(ModelId, FieldId)]) -> Option<Cond> {
    let (&(_, first), rest) = path.split_first()?;
    if rest.is_empty() {
        return None;
    }
    let mut cond = Cond::In { field: first, values: arg(2) };
    for pair in path.windows(2) {
        let ((above, _), (_, field)) = (pair[0], pair[1]);
        let take = catalog.model(above).key;
        cond = Cond::InRows { field, model: above, take, wheres: vec![cond] };
    }
    Some(cond)
}

/// `[keys, users or parent keys, users]` -> how many rows went; the last one for a
/// chain only. To empty, `keys` is one key: an encrypted field is written for one
/// row at a time.
fn drop(catalog: &Catalog, marks: &Marks, model: ModelId, owner: &Owner, path: &[(ModelId, FieldId)]) -> Plan {
    let found = catalog.model(model);
    let named = Cond::In { field: owner.field, values: arg(1) };
    let owned = owned(catalog, path);
    let step = if owner.mode == Mode::Blank {
        let emptied = marks.personal.iter().filter(|(of, _)| *of == model).map(|(_, field)| *field);
        let set = std::iter::once(owner.field).chain(emptied.filter(|field| *field != owner.field));
        let one = Cond::Compare { field: found.key, sign: Sign::Equal, value: arg(0) };
        let set = set.map(|field| (field, Value::Const(Datum::Null))).collect();
        Step::Change { model, wheres: [one, named].into_iter().chain(owned).collect(), set }
    } else {
        let keys = Cond::In { field: found.key, values: arg(0) };
        Step::Remove { model, wheres: [keys, named].into_iter().chain(owned).collect() }
    };
    let answer = Answer::Value(Value::Counted(StepId(0)));
    Plan { name: format!("person erase of {}", found.name).into(), steps: vec![step], answer }
}

/// The plans and the sources that use them. `paths` are those of the marks.
pub(crate) fn build(catalog: &Catalog, marks: &Marks, paths: &[Path], entry: &str) -> (Vec<Plan>, Vec<Source>) {
    let mut plans = Vec::new();
    // (model, field) -> the number of its page plan.
    let mut pages: BTreeMap<(ModelId, FieldId), usize> = BTreeMap::new();
    for (&model, owners) in &marks.owners {
        for owner in owners {
            pages.insert((model, owner.field), plans.len());
            plans.push(page(catalog, model, owner.field));
        }
    }
    let mut sources: Vec<Source> = paths
        .iter()
        .filter_map(|path| {
            let &(model, field) = path.last()?;
            let owners = &marks.owners[&model];
            let owner = owners.iter().find(|owner| owner.field == field)?;
            let found = catalog.model(model);
            let mut table = String::from("db.");
            if !entry.is_empty() {
                table.push_str(entry);
                table.push('.');
            }
            table.push_str(&found.table);
            if owners.len() > 1 {
                table.push('.');
                table.push_str(&found.field(field).name);
            }
            let gone = (owner.mode != Mode::Keep).then(|| {
                plans.push(drop(catalog, marks, model, owner, path));
                plans.len() - 1
            });
            let path = path.iter().map(|&(model, field)| Level { model, field, page: pages[&(model, field)] });
            Some(Source {
                table,
                kept: owner.reason.clone(),
                mode: owner.mode,
                path: path.collect(),
                drop: gone,
            })
        })
        .collect();
    // A way through a row is longer than the way to that row, so it goes first.
    sources.sort_by_key(|source| std::cmp::Reverse(source.path.len()));
    (plans, sources)
}
