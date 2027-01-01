//! UUID keys made by the core, the limits of a search, the values each statement
//! gets, and JSON fields. Written only; the tests run after all coding is done.

mod common;

use std::sync::Arc;

use common::*;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::driver::Fault;
use v2_db::failure::Failure;
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId};
use v2_db::new_key::uuid7;
use v2_db::plan::{Answer, Cond, Order, Plan, Sign, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;
use v2_db::search;
use v2_db::shape::{Node, Shape};

fn text(value: &str) -> Datum {
    Datum::Text(value.into())
}

fn list(items: Vec<Datum>) -> Datum {
    Datum::List(items.into())
}

/// `lines: list[Line]` with `Line(name: str, at: datetime | None, price: Decimal)`.
fn lines_node() -> Node {
    Node::List(Box::new(Node::Record(vec![
        ("name".into(), Node::Text),
        ("at".into(), Node::Optional(Box::new(Node::Time))),
        ("price".into(), Node::Decimal),
    ])))
}

/// Model 0 `Doc`: a UUID key, a title that can be searched, `lines` and `tags`.
fn docs() -> Catalog {
    let shaped = |name: &str, node: Node| Field {
        shape: Some(Arc::new(Shape::new(node))),
        ..field(name, Kind::Json)
    };
    Catalog {
        models: vec![Model {
            name: "Doc".into(),
            table: "docs".into(),
            fields: vec![
                Field { made: Some(Made::Key), ..field("id", Kind::Uuid) },
                Field { searchable: true, ..field("title", Kind::Text) },
                shaped("lines", lines_node()),
                shaped("tags", Node::List(Box::new(Node::Text))),
            ],
            key: FieldId(0),
            tenant: None,
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: Vec::new(),
        }],
    }
}

fn open_docs(fake: Fake, plans: &[Plan]) -> Result<Db<Fake, NoPause>, v2_db::error::Error> {
    Db::new(fake, NoPause, docs(), plans, Limits::default())
}

fn add_doc(values: Vec<(FieldId, Value)>, each: Option<Value>) -> Step {
    Step::Add { model: ModelId(0), values, each }
}

fn item(path: u16) -> Value {
    Value::Item { path: vec![path] }
}

/// The values of an `add` of one doc, from the arguments title, lines and tags.
fn from_args(extra: Vec<(FieldId, Value)>) -> Step {
    let mut values = vec![(FieldId(1), arg(0)), (FieldId(2), arg(1)), (FieldId(3), arg(2))];
    values.extend(extra);
    add_doc(values, None)
}

fn no_lines() -> [Datum; 3] {
    [text("a"), list(Vec::new()), list(Vec::new())]
}

fn is_uuid7(value: &Datum) -> bool {
    matches!(value, Datum::Text(key) if key.len() == 36
        && key.as_bytes()[14] == b'7'
        && matches!(key.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
        && !key.bytes().any(|byte| byte.is_ascii_uppercase()))
}

#[test]
fn keys_of_one_call_rise_and_have_version_seven() {
    let keys = uuid7(5_000).expect("random bytes");
    assert_eq!(keys.len(), 5_000);
    assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(keys.iter().all(|key| is_uuid7(&Datum::Text(Arc::clone(key)))));
    assert!(uuid7(0).expect("no bytes").is_empty());
}

#[test]
fn two_adds_get_two_keys() {
    let fake = Fake::default();
    fake.reads(1);
    let db = open_docs(fake.clone(), &[quiet("two", vec![from_args(Vec::new()), from_args(Vec::new())])]).expect("loads");
    run(&db, 0, None, &no_lines()).expect("runs");
    let values = fake.values();
    let keys: Vec<&Datum> = values.iter().filter_map(|statement| statement.iter().find(|value| is_uuid7(value))).collect();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);
}

#[test]
fn a_given_key_stays_and_an_empty_one_is_made() {
    let fake = Fake::default();
    fake.reads(1);
    let db = open_docs(fake.clone(), &[quiet("given", vec![from_args(vec![(FieldId(0), arg(3))])])]).expect("loads");
    let given = "0190a000-0000-7000-8000-000000000001";
    let [a, b, c] = no_lines();
    run(&db, 0, None, &[a.clone(), b.clone(), c.clone(), text(given)]).expect("runs");
    run(&db, 0, None, &[a, b, c, Datum::Null]).expect("runs");
    let values = fake.values();
    assert!(values[0].contains(&text(given)));
    assert!(values[1].iter().any(is_uuid7));
}

#[test]
fn many_rows_get_one_key_each_and_empty_places_are_filled() {
    let fake = Fake::default();
    let step = add_doc(vec![(FieldId(0), item(0)), (FieldId(1), item(1)), (FieldId(2), item(2)), (FieldId(3), item(2))], Some(arg(0)));
    let db = open_docs(fake.clone(), &[quiet("many", vec![step])]).expect("loads");
    let given = "0190a000-0000-7000-8000-000000000001";
    let row = |key: Datum| list(vec![key, text("a"), list(Vec::new())]);
    run(&db, 0, None, &[list(vec![row(Datum::Null), row(text(given)), row(Datum::Null)])]).expect("runs");
    let keys = fake.values()[0]
        .iter()
        .find_map(|value| match value {
            Datum::List(items) if items.iter().all(is_uuid7) => Some(Arc::clone(items)),
            _ => None,
        })
        .expect("a list of keys");
    assert_eq!(keys.len(), 3);
    assert_eq!(keys[1], text(given));
    assert_ne!(keys[0], keys[2]);
    run(&db, 0, None, &[list(Vec::new())]).expect("no rows, no keys");
}

#[test]
fn a_counted_key_is_still_the_database_s_own() {
    // The other fields are there, so only the key is wrong.
    let values = vec![(FieldId(0), arg(0)), (FieldId(1), arg(1)), (FieldId(2), arg(1))];
    let given = Step::Add { model: ModelId(2), values, each: None };
    let refused = open(Fake::default(), &[quiet("own", vec![given])]).err().expect("refused");
    assert!(refused.message.contains("is a made key"), "{}", refused.message);
}

#[test]
fn a_statement_gets_only_its_own_values_in_order() {
    let fake = Fake::default();
    fake.reads(1);
    let get = |from: u16| Step::Get { wheres: Vec::new(), model: ModelId(2), key: arg(from), lock: false };
    let db = open(fake.clone(), &[quiet("twice", vec![get(0), get(1)])]).expect("loads");
    run(&db, 0, None, &[Datum::Int(7), Datum::Int(9)]).expect("runs");
    let values = fake.values();
    assert!(values[0].contains(&Datum::Int(7)) && !values[0].contains(&Datum::Int(9)));
    assert!(values[1].contains(&Datum::Int(9)) && !values[1].contains(&Datum::Int(7)));
    for op in fake.statements() {
        let v2_db::op::Op::Select { limit, .. } = op else {
            panic!("two selects");
        };
        assert!(limit.0 < 2, "the numbers start from 0 in each statement");
    }
}

#[test]
fn search_limits_are_200_characters_and_16_words() {
    assert!(search::refusal(&"é".repeat(200)).is_none());
    assert!(search::refusal(&"é".repeat(201)).is_some());
    assert!(search::refusal(&"a ".repeat(16)).is_none());
    assert!(search::refusal(&"a ".repeat(17)).is_some());
    let find = |value: Value| Step::Find {
        model: ModelId(0),
        wheres: vec![Cond::Search { field: FieldId(1), value }],
        order: Vec::new(),
        limit: None,
        lock: false,
    };
    let db = open_docs(Fake::default(), &[quiet("search", vec![find(arg(0))])]).expect("loads");
    let out = run(&db, 0, None, &[text(&"a ".repeat(17))]);
    assert!(matches!(out, Err(Failure::Refused(refusal)) if &*refusal.code == "E_VALIDATION"));
    let constant = find(Value::Const(text(&"a".repeat(201))));
    assert!(open_docs(Fake::default(), &[quiet("constant", vec![constant])]).is_err());
}

#[test]
fn a_document_is_written_with_the_names_in_their_order() {
    let shape = Shape::new(lines_node());
    let line = list(vec![text("tea \"a\""), Datum::Time(0), text("12.50")]);
    let empty = list(vec![text("x"), Datum::Null, Datum::Int(3)]);
    let document = shape.document(&list(vec![line.clone(), empty]), "lines").expect("fits");
    let wanted = concat!(
        r#"[{"name":"tea \"a\"","at":"1970-01-01T00:00:00+00:00","price":"12.50"},"#,
        r#"{"name":"x","at":null,"price":"3"}]"#
    );
    assert_eq!(document, text(wanted));
    let Datum::Text(written) = document else { panic!("a text") };
    let cells = shape.cells(&written, "lines").expect("reads");
    assert_eq!(cells, list(vec![line, list(vec![text("x"), Datum::Null, text("3")])]));
}

#[test]
fn a_stored_document_is_written_again_as_the_engine_writes_it() {
    let shape = Shape::new(lines_node());
    // As jsonb keeps it: other spaces, other order of the names.
    let stored = r#"[ {"price": "1", "name": "a", "at": null} ]"#;
    let mut out = Vec::new();
    shape.rewrite(stored, "lines", &mut out).expect("reads");
    assert_eq!(out, br#"[{"name":"a","at":null,"price":"1"}]"#.to_vec());
    assert!(matches!(shape.cells(r#"[{"name":1}]"#, "lines"), Err(Fault::Broken(why)) if why.contains("lines")));
}

#[test]
fn a_value_of_another_shape_names_the_field_and_the_place() {
    let shape = Shape::new(lines_node());
    let bad = |value: Datum| match shape.document(&value, "lines") {
        Err(Fault::Form(why)) => why,
        other => panic!("{other:?}"),
    };
    assert!(bad(text("no list")).contains("lines"));
    assert!(bad(list(vec![list(vec![Datum::Int(1), Datum::Null, text("1")])])).contains("lines[0].name"));
    assert!(bad(list(vec![list(vec![text("a\0"), Datum::Null, text("1")])])).contains("zero byte"));
    assert!(bad(list(vec![list(vec![text("a"), Datum::Null, text("1E+3")])])).contains("price"));
}

#[test]
fn a_driver_gets_documents_for_one_row_and_for_many() {
    let fake = Fake::default();
    fake.reads(1);
    let many = add_doc(vec![(FieldId(1), item(0)), (FieldId(2), item(1)), (FieldId(3), arg(1))], Some(arg(0)));
    let db = open_docs(fake.clone(), &[quiet("one", vec![from_args(Vec::new())]), quiet("many", vec![many])]).expect("loads");
    run(&db, 0, None, &[text("a"), list(Vec::new()), list(vec![text("x")])]).expect("runs");
    assert!(fake.values()[0].contains(&text(r#"["x"]"#)));
    run(&db, 1, None, &[list(vec![list(vec![text("a"), list(Vec::new())])]), list(vec![text("y")])]).expect("runs");
    let values = &fake.values()[1];
    assert!(values.contains(&list(vec![text("[]")])));
    assert!(values.contains(&list(vec![text(r#"["y"]"#)])));
}

#[test]
fn a_wrong_constant_for_a_json_field_stops_the_start() {
    let wrong = add_doc(vec![(FieldId(1), arg(0)), (FieldId(2), arg(1)), (FieldId(3), Value::Const(Datum::Int(1)))], None);
    assert!(open_docs(Fake::default(), &[quiet("wrong", vec![wrong])]).is_err());
}

#[test]
fn an_answer_gives_python_the_values_and_a_client_the_document() {
    let fake = Fake::default();
    fake.reads(1);
    fake.cells(text(r#"[ "x" ]"#));
    let get = Step::Get { wheres: Vec::new(), model: ModelId(0), key: arg(0), lock: false };
    let rows = plan("rows", vec![get.clone()], Answer::Rows { step: StepId(0), fields: vec![("tags".into(), FieldId(3))] });
    let one = plan("one", vec![get], Answer::Value(Value::Row { step: StepId(0), field: FieldId(3) }));
    let db = open_docs(fake, &[rows, one]).expect("loads");
    let key = [text("0190a000-0000-7000-8000-000000000001")];
    assert_eq!(run(&db, 0, None, &key).expect("runs"), Out::Json(br#"{"tags":["x"]}"#.to_vec()));
    assert_eq!(run(&db, 1, None, &key).expect("runs"), Out::Json(br#"["x"]"#.to_vec()));
    let cells = block_on(db.run(0, None, None, 1_000, &key, false)).expect("runs");
    assert_eq!(cells, Out::Cells(list(vec![list(vec![text("x")])])));
}

#[test]
fn a_json_field_is_not_compared_or_sorted_but_may_be_empty() {
    let find = |wheres: Vec<Cond>, order: Vec<Order>| {
        quiet("find", vec![Step::Find { model: ModelId(0), wheres, order, limit: None, lock: false }])
    };
    let compare = |value: Value| Cond::Compare { field: FieldId(3), sign: Sign::Equal, value };
    let refused = |plan: Plan| open_docs(Fake::default(), &[plan]).is_err();
    assert!(refused(find(vec![compare(arg(0))], Vec::new())));
    assert!(refused(find(vec![Cond::In { field: FieldId(3), values: arg(0) }], Vec::new())));
    assert!(refused(find(Vec::new(), vec![Order { field: FieldId(3), down: false }])));
    assert!(!refused(find(vec![compare(Value::Const(Datum::Null))], Vec::new())));
}
