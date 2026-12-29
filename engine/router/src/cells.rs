//! What was read so far of one parameter.

use v2_schema::{Data, Fault, Place, Problem, Type, Value, arrange};

use crate::param::Param;

/// Takes one text for `param`: a single value once, a list value each time.
pub(crate) fn take(
    param: &Param,
    cell: &mut Option<Data>,
    place: Place,
    text: &str,
    problems: &mut Vec<Problem>,
) {
    let Type::List { item, max_len, .. } = param.ty.unwrapped() else {
        if cell.is_some() {
            problems.push(param.problem(place, "duplicate", "is given twice"));
            return;
        }
        let value = param.parse(place, text).unwrap_or_else(|problem| {
            problems.push(problem);
            Value::Null
        });
        *cell = Some(Data::Value(value));
        return;
    };
    let Data::List(items) = cell.get_or_insert_with(|| Data::List(Vec::new())) else {
        return;
    };
    // One over the limit is enough to say so; more are not kept.
    if items.len() > *max_len {
        return;
    }
    let value = item.parse_text(text).unwrap_or_else(|fault| {
        let field = format!("{}[{}]", param.name, items.len());
        problems.push(Problem::new(place, field, fault));
        Value::Null
    });
    items.push(Data::Value(value));
}

/// The argument of `param` after all of the request was read.
pub(crate) fn finish(
    param: &Param,
    cell: Option<Data>,
    place: Place,
    problems: &mut Vec<Problem>,
) -> Data {
    let Some(data) = cell else {
        if let Some(default) = &param.default {
            return Data::Value(default.clone());
        }
        problems.push(param.problem(place, "required", "is required"));
        return Data::Value(Value::Null);
    };
    let mut data = data;
    if let (Type::List { item, unique: true, .. }, Data::List(items)) = (param.ty.unwrapped(), &mut data) {
        for at in arrange(item, items) {
            let field = format!("{}[{at}]", param.name);
            problems.push(Problem::new(place, field, Fault::new("duplicate", "is given twice")));
        }
    }
    if let (Type::List { min_len, max_len, .. }, Data::List(items)) = (param.ty.unwrapped(), &data) {
        let fault = if items.len() > *max_len {
            let message = format!("must have at most {max_len} items");
            Some(Fault::with("max_items", max_len, message))
        } else if items.len() < *min_len {
            let message = format!("must have at least {min_len} items");
            Some(Fault::with("min_items", min_len, message))
        } else {
            None
        };
        if let Some(fault) = fault {
            problems.push(Problem::new(place, param.name.to_string(), fault));
        }
    }
    data
}
