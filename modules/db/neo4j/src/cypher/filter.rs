//! Conditions of an `Op` as Cypher. Each filter means what the SQL of PostgreSQL
//! means, three-valued logic included: a null does not match, and `NOT` of an
//! unknown stays unknown. Nothing is added to a filter here.

use v2_db::model::{Field, FieldId, Kind, Model};
use v2_db::op::{Filter, Slot};
use v2_db::plan::Sign;

use crate::value::encode::Enc;
use crate::cypher::in_rows::in_rows;
use crate::cypher::matching::search_call;
use crate::cypher::names::quote;
use crate::cypher::stmt::{Ctx, compare_enc, compare_prop, field_at};

/// The condition of `filter` on the node `var` of `model`.
///
/// # Errors
/// The filter cannot be answered the way PostgreSQL answers it. The text says what to use instead.
pub fn condition(cx: &mut Ctx<'_>, model: &Model, var: &str, filter: &Filter) -> Result<String, String> {
    part(cx, model, var, filter, false)
}

/// One part of a condition; `negated` when an odd number of `NOT` stand over it.
fn part(cx: &mut Ctx<'_>, model: &Model, var: &str, filter: &Filter, negated: bool) -> Result<String, String> {
    Ok(match filter {
        Filter::Compare { field, sign, slot } => {
            let fd = comparable(model, *field)?;
            let value = cx.slot(*slot, compare_enc(fd));
            format!("{var}.{} {} {value}", compare_prop(fd), operator(*sign))
        }
        Filter::Same { field, sign, slot } => {
            let fd = comparable(model, *field)?;
            let column = format!("{var}.{}", compare_prop(fd));
            let value = cx.slot(*slot, compare_enc(fd));
            let (test, empty) = match sign {
                Sign::Equal => ("=", "IS NULL"),
                Sign::NotEqual => ("<>", "IS NOT NULL"),
                _ => return Err("a same-filter is only Equal or NotEqual".into()),
            };
            // Under `NOT` an empty value must still say yes or no for a filled column:
            // the plain form is unknown there, and the row would be dropped.
            if negated {
                format!("CASE WHEN {value} IS NULL THEN {column} {empty} ELSE {column} {test} {value} END")
            } else {
                format!("({column} {test} {value} OR ({value} IS NULL AND {column} {empty}))")
            }
        }
        Filter::Null { field, empty } => {
            let fd = field_at(model, *field)?;
            format!("{var}.{} IS {}NULL", quote(&fd.name), if *empty { "" } else { "NOT " })
        }
        Filter::In { field, slot } => {
            let fd = comparable(model, *field)?;
            let list = match compare_enc(fd) {
                Enc::Sort => Enc::SortList,
                _ => Enc::List(fd.kind),
            };
            let value = cx.slot(*slot, list);
            format!("{var}.{} IN {value}", compare_prop(fd))
        }
        Filter::Clock { field, sign, plus } => {
            let fd = field_at(model, *field)?;
            let now = crate::cypher::clock::now(cx, *plus);
            // An empty property is unknown, as in SQL.
            format!("{var}.{} {} {now}", quote(&fd.name), operator(*sign))
        }
        Filter::InRows { field, model: other, take, filter } => {
            in_rows(cx, model, var, (*field, *other, *take), filter, negated)?
        }
        Filter::Contains { field, slot, fold } => text_test(cx, model, var, (*field, *slot), "CONTAINS", *fold)?,
        Filter::StartsWith { field, slot, fold } => {
            text_test(cx, model, var, (*field, *slot), "STARTS WITH", *fold)?
        }
        // A search that is not where the statement starts: see `matching`.
        Filter::Search { field, slot } => {
            let fd = field_at(model, *field)?;
            let call = search_call(cx, model, *field, *slot)?;
            let found = format!("elementId({var}) IN COLLECT {{ {call} YIELD node RETURN elementId(node) }}");
            // As in SQL, `NOT` leaves out a row whose text is empty.
            if negated && fd.nullable {
                format!("CASE WHEN {var}.{} IS NULL THEN null ELSE {found} END", quote(&fd.name))
            } else {
                found
            }
        }
        Filter::All(list) => join(cx, model, var, list, ("AND", "true"), negated)?,
        Filter::Any(list) => join(cx, model, var, list, ("OR", "false"), negated)?,
        Filter::Not(inner) => format!("NOT ({})", part(cx, model, var, inner, !negated)?),
    })
}

fn join(
    cx: &mut Ctx<'_>,
    model: &Model,
    var: &str,
    list: &[Filter],
    (word, empty): (&str, &str),
    negated: bool,
) -> Result<String, String> {
    if list.is_empty() {
        return Ok(empty.to_owned());
    }
    let mut parts = Vec::with_capacity(list.len());
    for item in list {
        parts.push(format!("({})", part(cx, model, var, item, negated)?));
    }
    Ok(parts.join(&format!(" {word} ")))
}

fn text_test(
    cx: &mut Ctx<'_>,
    model: &Model,
    var: &str,
    (field, slot): (FieldId, Slot),
    word: &str,
    fold: bool,
) -> Result<String, String> {
    let fd = field_at(model, field)?;
    if fd.kind != Kind::Text {
        return Err(format!("{} is not a text field, so it has no {word} test", fd.name));
    }
    let value = cx.slot(slot, Enc::Value(Kind::Text));
    let column = format!("{var}.{}", quote(&fd.name));
    Ok(match fold {
        true => format!("toLower({column}) {word} toLower({value})"),
        false => format!("{column} {word} {value}"),
    })
}

/// A field that can be compared: JSON is stored as text, so it cannot be.
///
/// # Errors
/// The field is JSON.
pub fn comparable(model: &Model, id: FieldId) -> Result<&Field, String> {
    let field = field_at(model, id)?;
    if field.kind == Kind::Json {
        return Err(format!(
            "{} is stored as JSON, so it cannot be compared, grouped or ordered on Neo4j. \
             Use a PostgreSQL database for it",
            field.name
        ));
    }
    Ok(field)
}

fn operator(sign: Sign) -> &'static str {
    match sign {
        Sign::Equal => "=",
        Sign::NotEqual => "<>",
        Sign::Less => "<",
        Sign::LessEqual => "<=",
        Sign::Greater => ">",
        Sign::GreaterEqual => ">=",
    }
}
