//! Whole plans on SQLite: every statement of a program is prepared and gets its
//! own values, and a JSON field goes in and comes back.

use std::sync::Arc;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId};
use v2_db::plan::{Answer, Cond, Order, Plan, Sign, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;
use v2_db::shape::{Node, Shape};

use crate::driver::SqliteDriver;
use crate::settings::{Config, Target};

fn field(name: &str, kind: Kind) -> Field {
    Field {
        name: name.into(),
        kind,
        nullable: false,
        made: None,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    }
}

/// `docs`: a UUID key, a list of texts, and two fields that may be empty.
fn catalog() -> Catalog {
    let tags = Field {
        shape: Some(Arc::new(Shape::new(Node::List(Box::new(Node::Text))))),
        ..field("tags", Kind::Json)
    };
    Catalog {
        models: vec![Model {
            name: "Doc".into(),
            table: "docs".into(),
            fields: vec![
                Field { made: Some(Made::Key), ..field("id", Kind::Uuid) },
                tags,
                Field { nullable: true, ..field("note", Kind::Text) },
                Field { nullable: true, ..field("due", Kind::Time) },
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

fn arg(arg: u16) -> Value {
    Value::Arg { arg, path: Vec::new() }
}

fn rows(step: u16) -> Answer {
    Answer::Rows { step: StepId(step), fields: vec![("tags".into(), FieldId(1))] }
}

/// Add one and read it back, add many, and a page.
fn plans() -> Vec<Plan> {
    let model = ModelId(0);
    let add = Step::Add { model, values: vec![(FieldId(1), arg(0))], each: None };
    let get = Step::Get { wheres: Vec::new(), model, key: Value::Row { step: StepId(0), field: FieldId(0) }, lock: false };
    let many = Step::Add { model, values: vec![(FieldId(1), Value::Item { path: Vec::new() })], each: Some(arg(0)) };
    let page = Step::Page {
        model,
        wheres: Vec::new(),
        order: vec![Order { field: FieldId(0), down: false }],
        size: Value::Const(Datum::Int(10)),
        cursor: arg(0),
    };
    let page_answer = Answer::Page { step: StepId(0), fields: vec![("tags".into(), FieldId(1))] };
    let named = Step::Page {
        model,
        wheres: Vec::new(),
        order: vec![Order { field: FieldId(0), down: false }],
        size: Value::Const(Datum::Int(10)),
        cursor: arg(0),
    };
    let named_answer = Answer::NamedPage {
        step: StepId(0),
        fields: vec![("tags".into(), FieldId(1))],
        names: ["docs".into(), "more".into()],
    };
    let empty = |id: u16| (FieldId(id), Value::Const(Datum::Null));
    let nones = Step::Add { model, values: vec![(FieldId(1), arg(0)), empty(2), empty(3)], each: None };
    vec![
        Plan { name: "one".into(), steps: vec![add, get], answer: rows(1) },
        Plan { name: "many".into(), steps: vec![many], answer: rows(0) },
        Plan { name: "page".into(), steps: vec![page], answer: page_answer },
        Plan { name: "nones".into(), steps: vec![nones], answer: rows(0) },
        Plan { name: "named".into(), steps: vec![named], answer: named_answer },
    ]
}

fn open() -> Db<SqliteDriver, NoPause> {
    let driver = SqliteDriver::new(&Config {
        entry: String::new(),
        target: Target::Memory,
        readers: 1,
        wait: Duration::from_secs(2),
        statement: Duration::from_secs(5),
    });
    Db::new(driver, NoPause, catalog(), &plans(), Limits::default()).expect("every plan is prepared")
}

fn tags(values: &[&str]) -> Datum {
    Datum::List(values.iter().map(|value| Datum::Text((*value).into())).collect::<Vec<_>>().into())
}

#[tokio::test]
async fn plans_of_many_statements_run_and_a_list_comes_back() {
    let db = open();
    let one = db.run(0, None, None, 1_000, &[tags(&["a", "b"])], true).await.expect("adds");
    assert_eq!(one, Out::Json(br#"{"tags":["a","b"]}"#.to_vec()));
    let lists = Datum::List(vec![tags(&["c"]), tags(&[])].into());
    let many = db.run(1, None, None, 1_000, &[lists], true).await.expect("adds many");
    assert_eq!(many, Out::Json(br#"[{"tags":["c"]},{"tags":[]}]"#.to_vec()));
    let page = db.run(2, None, None, 1_000, &[Datum::Null], true).await.expect("reads a page");
    let Out::Json(bytes) = page else { panic!("JSON") };
    // Keys rise within one call only, so two calls may sort either way.
    let answer = String::from_utf8(bytes).expect("text");
    for tags in [r#"{"tags":["a","b"]}"#, r#"{"tags":["c"]}"#, r#"{"tags":[]}"#] {
        assert!(answer.contains(tags), "{answer}");
    }
    let nones = db.run(3, None, None, 1_000, &[tags(&[])], true).await.expect("two empty fields of two kinds");
    assert_eq!(nones, Out::Json(br#"{"tags":[]}"#.to_vec()));
    let named = db.run(4, None, None, 1_000, &[Datum::Null], true).await.expect("a page with its own names");
    let Out::Json(bytes) = named else { panic!("JSON") };
    let answer = String::from_utf8(bytes).expect("text");
    assert!(answer.starts_with(r#"{"docs":[{"tags":"#) && answer.ends_with(r#"],"more":null}"#), "{answer}");
}

/// `find` with eight `optional(...)`: the first six are one `in_(find(...))`
/// holding a nested one, then more on `note`; the variants come at first use.
fn many_optional() -> Plan {
    let model = ModelId(0);
    let given = |number: u16, part: Cond| Cond::Given { value: arg(number), part: Box::new(part) };
    let note = |number: u16| Cond::Compare { field: FieldId(2), sign: Sign::Equal, value: arg(number) };
    let inner = Cond::InRows { field: FieldId(0), model, take: FieldId(0), wheres: vec![given(1, note(1))] };
    let mut wheres = vec![given(0, inner)];
    wheres.extend((2..9).map(|number| given(number, note(number))));
    let find = Step::Find { model, wheres, order: Vec::new(), limit: None, lock: false };
    Plan { name: "optional".into(), steps: vec![find], answer: rows(0) }
}

#[tokio::test]
async fn optional_variants_are_made_when_a_call_first_needs_them() {
    let driver = SqliteDriver::new(&Config {
        entry: String::new(),
        target: Target::Memory,
        readers: 1,
        wait: Duration::from_secs(2),
        statement: Duration::from_secs(5),
    });
    let mut all = plans();
    all.push(many_optional());
    let number = all.len() - 1;
    let db = Db::new(driver, NoPause, catalog(), &all, Limits::default()).expect("every plan is prepared");
    db.run(0, None, None, 1_000, &[tags(&["a"])], true).await.expect("adds");
    let none = vec![Datum::Null; 9];
    for _ in 0..2 {
        let out = db.run(number, None, None, 1_000, &none, true).await.expect("all left out");
        assert_eq!(out, Out::Json(br#"[{"tags":["a"]}]"#.to_vec()));
        // Only the last is given: every condition before it is left out.
        let mut last = none.clone();
        last[8] = Datum::Text("zz".into());
        let out = db.run(number, None, None, 1_000, &last, true).await.expect("one of them given");
        assert_eq!(out, Out::Json(b"[]".to_vec()));
    }
    // All 512 combinations: more than are kept, so some are compiled per call.
    for mask in 0..512_u32 {
        let args: Vec<Datum> = (0..9)
            .map(|bit| if mask & (1 << bit) == 0 { Datum::Null } else { Datum::Text("zz".into()) })
            .collect();
        // Each of the last seven finds nothing. The first only switches the inner
        // one on, which finds nothing when the second is given too.
        let filtered = mask >> 2 != 0 || mask & 0b11 == 0b11;
        let out = db.run(number, None, None, 1_000, &args, true).await.expect("any combination");
        let expected: &[u8] = if filtered { b"[]" } else { br#"[{"tags":["a"]}]"# };
        assert_eq!(out, Out::Json(expected.to_vec()), "{mask}");
    }
}
