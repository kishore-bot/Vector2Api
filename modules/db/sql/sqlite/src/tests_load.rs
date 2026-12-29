//! The plan that `load(View, key)` makes, on SQLite: the tenant and the deleted
//! mark hold in the row, its children, the link rows and what they point at.

use std::sync::Arc;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId};
use v2_db::plan::{Answer, Cond, Order, Plan, Sign, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;

use crate::driver::SqliteDriver;
use crate::settings::{Config, Target};

const ROOT: ModelId = ModelId(0);
const ITEM: ModelId = ModelId(1);
const LINK: ModelId = ModelId(2);
const TAG: ModelId = ModelId(3);
const ID: FieldId = FieldId(0);
const PARENT: FieldId = FieldId(2);
const TITLE: FieldId = FieldId(4);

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

/// Every table has the same columns; `parent` of a link is the root, `title` of
/// a link is the id of the tag, written as a number.
fn model(name: &str) -> Model {
    Model {
        name: name.into(),
        table: format!("{name}_rows").into(),
        fields: vec![
            Field { made: Some(Made::Key), ..field("id", Kind::Int) },
            field("tenant", Kind::Text),
            field("parent", Kind::Int),
            Field { nullable: true, ..field("deleted_at", Kind::Time) },
            field("title", Kind::Int),
        ],
        key: ID,
        tenant: Some(FieldId(1)),
        deleted: Some(FieldId(3)),
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    }
}

fn catalog() -> Catalog {
    Catalog { models: ["root", "item", "link", "tag"].into_iter().map(model).collect() }
}

fn arg(arg: u16) -> Value {
    Value::Arg { arg, path: Vec::new() }
}

fn is(field: FieldId, value: Value) -> Cond {
    Cond::Compare { field, sign: Sign::Equal, value }
}

fn add(model: ModelId) -> Plan {
    let step = Step::Add { model, values: vec![(PARENT, arg(0)), (TITLE, arg(1))], each: None };
    let answer = Answer::Rows { step: StepId(0), fields: vec![("id".into(), ID)] };
    Plan { name: "add".into(), steps: vec![step], answer }
}

fn remove(model: ModelId) -> Plan {
    let step = Step::Remove { model, wheres: vec![is(ID, arg(0))] };
    Plan { name: "remove".into(), steps: vec![step], answer: Answer::Nothing }
}

/// The row, its items (newest title first), how many, the tags through the link,
/// and the titles of the items only.
fn load() -> Plan {
    let mine = || vec![is(PARENT, arg(0))];
    let by = vec![Order { field: TITLE, down: true }, Order { field: ID, down: false }];
    let find = |model, wheres, order, limit| Step::Find { model, wheres, order, limit, lock: false };
    let linked = Cond::InRows { field: ID, model: LINK, take: TITLE, wheres: mine() };
    let steps = vec![
        Step::Get { model: ROOT, key: arg(0), wheres: Vec::new(), lock: false },
        find(ITEM, mine(), by.clone(), Some(Value::Const(Datum::Int(2)))),
        Step::Count { model: ITEM, wheres: mine() },
        find(TAG, vec![linked], vec![Order { field: ID, down: false }], None),
        find(ITEM, mine(), by, None),
    ];
    let rows = |step| Answer::Rows { step: StepId(step), fields: vec![("title".into(), TITLE)] };
    let answer = Answer::Object(vec![
        ("title".into(), Answer::Column { step: StepId(0), field: TITLE }),
        ("top".into(), rows(1)),
        ("count".into(), Answer::Value(Value::Counted(StepId(2)))),
        ("tags".into(), rows(3)),
        ("all".into(), Answer::Column { step: StepId(4), field: TITLE }),
    ]);
    Plan { name: "load".into(), steps, answer }
}

fn open() -> Db<SqliteDriver, NoPause> {
    let driver = SqliteDriver::new(&Config {
        entry: String::new(),
        target: Target::Memory,
        readers: 1,
        wait: Duration::from_secs(2),
        statement: Duration::from_secs(5),
    });
    let plans = [add(ROOT), add(ITEM), add(LINK), add(TAG), remove(ITEM), remove(TAG), load()];
    Db::new(driver, NoPause, catalog(), &plans, Limits::default()).expect("every plan is prepared")
}

async fn run(db: &Db<SqliteDriver, NoPause>, plan: usize, tenant: &str, args: &[i64]) -> Result<String, String> {
    let args: Vec<Datum> = args.iter().map(|value| Datum::Int(*value)).collect();
    let tenant = Some(Datum::Text(Arc::from(tenant)));
    match db.run(plan, None, tenant, 1_000, &args, true).await {
        Ok(Out::Json(bytes)) => Ok(String::from_utf8(bytes).expect("text")),
        Ok(other) => Err(format!("{other:?}")),
        Err(error) => Err(format!("{error:?}")),
    }
}

#[tokio::test]
async fn a_row_with_its_children_stays_inside_its_tenant_and_skips_deleted_rows() {
    let db = open();
    let id = |text: Result<String, String>| {
        let text = text.expect("adds");
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        digits.parse::<i64>().expect("a key")
    };
    let root = id(run(&db, 0, "a", &[0, 7]).await);
    let empty = run(&db, 6, "a", &[root]).await.expect("a row without children");
    assert_eq!(empty, r#"{"title":7,"top":[],"count":0,"tags":[],"all":[]}"#);
    for title in [1, 3, 2] {
        run(&db, 1, "a", &[root, title]).await.expect("adds");
    }
    let gone = id(run(&db, 1, "a", &[root, 9]).await);
    run(&db, 4, "a", &[gone]).await.expect("removes");
    // Rows of another tenant that point at the same numbers.
    run(&db, 1, "b", &[root, 100]).await.expect("adds");
    let foreign = id(run(&db, 3, "b", &[0, 200]).await);
    let tag = id(run(&db, 3, "a", &[0, 5]).await);
    let dead = id(run(&db, 3, "a", &[0, 6]).await);
    run(&db, 5, "a", &[dead]).await.expect("removes");
    for target in [tag, dead, foreign] {
        run(&db, 2, "a", &[root, target]).await.expect("links");
    }
    // A link of the other tenant to a tag of this one.
    let other = id(run(&db, 3, "a", &[0, 8]).await);
    run(&db, 2, "b", &[root, other]).await.expect("links");
    let full = run(&db, 6, "a", &[root]).await.expect("loads");
    let wanted = r#"{"title":7,"top":[{"title":3},{"title":2}],"count":3,"tags":[{"title":5}],"all":[3,2,1]}"#;
    assert_eq!(full, wanted);
    let refused = run(&db, 6, "b", &[root]).await.expect_err("not the row of tenant b");
    assert!(refused.contains("E_NOT_FOUND"), "{refused}");
    // The cells for Python say the same.
    let tenant = Some(Datum::Text(Arc::from("a")));
    let cells = db.run(6, None, tenant, 1_000, &[Datum::Int(root)], false).await.expect("cells");
    let Out::Cells(cells) = cells else { panic!("cells") };
    let mut text = Vec::new();
    v2_db::json::datum(&cells, &mut text).expect("JSON");
    assert_eq!(String::from_utf8(text).expect("text"), "[7,[[3],[2]],3,[[5]],[3,2,1]]");
}
