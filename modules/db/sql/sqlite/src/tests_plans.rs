//! Whole plans on SQLite: every statement of a program is prepared and gets its
//! own values, and a JSON field goes in and comes back.

use std::sync::Arc;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId};
use v2_db::plan::{Answer, Order, Plan, Step, StepId, Value};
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
    let empty = |id: u16| (FieldId(id), Value::Const(Datum::Null));
    let nones = Step::Add { model, values: vec![(FieldId(1), arg(0)), empty(2), empty(3)], each: None };
    vec![
        Plan { name: "one".into(), steps: vec![add, get], answer: rows(1) },
        Plan { name: "many".into(), steps: vec![many], answer: rows(0) },
        Plan { name: "page".into(), steps: vec![page], answer: page_answer },
        Plan { name: "nones".into(), steps: vec![nones], answer: rows(0) },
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
}
