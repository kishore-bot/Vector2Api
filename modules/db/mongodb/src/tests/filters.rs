//! The filters of MongoDB against the three values of SQL: true, false and
//! unknown. A row is found only when the condition is true, also under `not`.

use mongodb::bson::{Bson, Document};
use v2_db::datum::Datum;
use v2_db::model::FieldId;
use v2_db::op::{Filter, Slot};
use v2_db::plan::Sign;

use super::catalog;
use crate::compile::Compiler;
use crate::fill;

const N: FieldId = FieldId(1);

/// The part of the query language that `fill` uses for numbers.
fn matches(filter: &Document, row: Option<i64>, missing: bool) -> bool {
    let stored = || match row {
        Some(number) => Bson::Int32(number as i32),
        None => Bson::Null,
    };
    filter.iter().all(|(name, wanted)| match (name.as_str(), wanted) {
        ("$and", Bson::Array(list)) => list.iter().all(|f| f.as_document().is_some_and(|f| matches(f, row, missing))),
        ("$or", Bson::Array(list)) => list.iter().any(|f| f.as_document().is_some_and(|f| matches(f, row, missing))),
        // No row here has the value of `never()`.
        ("_id", _) => false,
        ("n", Bson::Document(operators)) => operators.iter().all(|(operator, operand)| {
            let value = stored();
            // A missing field is equal to null, and no other value.
            let same = |other: &Bson| match other {
                Bson::Null => row.is_none() || missing,
                other => !missing && *other == value,
            };
            let number = |other: &Bson| other.as_i32().map(i64::from);
            let order = |test: fn(i64, i64) -> bool| {
                !missing && row.zip(number(operand)).is_some_and(|(a, b)| test(a, b))
            };
            match operator.as_str() {
                "$eq" => same(operand),
                "$ne" => !same(operand),
                "$in" => operand.as_array().is_some_and(|list| list.iter().any(same)),
                "$nin" => operand.as_array().is_some_and(|list| !list.iter().any(same)),
                "$lt" => order(|a, b| a < b),
                "$lte" => order(|a, b| a <= b),
                "$gt" => order(|a, b| a > b),
                "$gte" => order(|a, b| a >= b),
                other => panic!("the test does not know {other}"),
            }
        }),
        other => panic!("the test does not know {other:?}"),
    })
}

fn found(filter: &Filter, value: &Datum, row: Option<i64>, missing: bool) -> bool {
    let catalog = catalog();
    let mut compiler = Compiler::new(&catalog);
    let cond = compiler.filter(&catalog.models[0], filter).expect("a filter of an int");
    let document = fill::filter(&cond, std::slice::from_ref(value), &[]).expect("values that fit");
    matches(&document, row, missing)
}

fn sql(sign: Sign, column: Option<i64>, value: Option<i64>) -> Option<bool> {
    let (a, b) = column.zip(value)?;
    Some(match sign {
        Sign::Equal => a == b,
        Sign::NotEqual => a != b,
        Sign::Less => a < b,
        Sign::LessEqual => a <= b,
        Sign::Greater => a > b,
        Sign::GreaterEqual => a >= b,
    })
}

fn datum(value: Option<i64>) -> Datum {
    value.map_or(Datum::Null, Datum::Int)
}

const ROWS: [(Option<i64>, bool); 5] = [(None, true), (None, false), (Some(1), false), (Some(5), false), (Some(9), false)];
const SIGNS: [Sign; 6] = [
    Sign::Equal,
    Sign::NotEqual,
    Sign::Less,
    Sign::LessEqual,
    Sign::Greater,
    Sign::GreaterEqual,
];

#[test]
fn comparisons_answer_as_sql_also_under_not() {
    for sign in SIGNS {
        for value in [None, Some(5)] {
            for (row, missing) in ROWS {
                let plain = Filter::Compare { field: N, sign, slot: Slot(0) };
                let not = Filter::Not(Box::new(plain.clone()));
                let want = sql(sign, row, value);
                let what = format!("{sign:?} {value:?} on {row:?} missing={missing}");
                assert_eq!(found(&plain, &datum(value), row, missing), want == Some(true), "{what}");
                assert_eq!(found(&not, &datum(value), row, missing), want == Some(false), "not {what}");
            }
        }
    }
}

#[test]
fn an_empty_value_of_a_nullable_field_asks_for_empty_rows() {
    for sign in [Sign::Equal, Sign::NotEqual] {
        for (row, missing) in ROWS {
            let same = Filter::Same { field: N, sign, slot: Slot(0) };
            let not = Filter::Not(Box::new(same.clone()));
            let empty = row.is_none();
            let want = (sign == Sign::Equal) == empty;
            assert_eq!(found(&same, &Datum::Null, row, missing), want);
            assert_eq!(found(&not, &Datum::Null, row, missing), !want);
            let filled = sql(sign, row, Some(5));
            assert_eq!(found(&same, &Datum::Int(5), row, missing), filled == Some(true));
            assert_eq!(found(&not, &Datum::Int(5), row, missing), filled == Some(false));
        }
    }
}

#[test]
fn a_list_answers_as_in_and_not_in() {
    for list in [vec![], vec![Some(5)], vec![None], vec![Some(5), None]] {
        for (row, missing) in ROWS {
            let among = Filter::In { field: N, slot: Slot(0) };
            let not = Filter::Not(Box::new(among.clone()));
            let value = Datum::List(list.iter().map(|item| datum(*item)).collect());
            let hit = row.is_some_and(|row| list.contains(&Some(row)));
            let unknown = !hit && !list.is_empty() && (row.is_none() || list.contains(&None));
            assert_eq!(found(&among, &value, row, missing), hit, "{list:?} {row:?}");
            assert_eq!(found(&not, &value, row, missing), !hit && !unknown, "not {list:?} {row:?}");
        }
    }
}
