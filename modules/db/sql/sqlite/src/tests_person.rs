//! The data of a person by the marks of the models, on a real `:memory:`
//! database: two tenants with one user id, a chain of two links, `blank`, soft
//! deleted rows, marks that are refused and fields that look like a person.
//! Written and compiled, not run yet.

use std::collections::BTreeMap;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::glue::TokioPause;
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, OnDelete, Reference};
use v2_db::person::{Ask, Person, read_erase, read_export};
use v2_db::plan::{Answer, Cond, Plan, Sign, Step, Value};
use v2_db::seal::Keys;
use v2_sdk::{Reply, Val};

use crate::driver::SqliteDriver;
use crate::settings::{Config, Target};

const ORDERS: u16 = 0;
const LINES: u16 = 1;
const PARTS: u16 = 2;
const PROFILES: u16 = 3;
const CONTACTS: u16 = 4;
const PAPERS: u16 = 5;
/// The plan that marks an order as deleted; those before it add a row.
const SOFT_DELETE: usize = 6;

fn field(name: &str, kind: Kind, nullable: bool) -> Field {
    Field {
        name: name.into(),
        kind,
        nullable,
        made: None,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    }
}

fn link(name: &str, model: u16) -> Field {
    let refers = Reference { model: ModelId(model), on_delete: OnDelete::Restrict };
    Field { refers: Some(refers), ..field(name, Kind::Int, false) }
}

/// `id`, `tenant`, then `more`.
fn model(table: &str, more: Vec<Field>) -> Model {
    let id = Field { made: Some(Made::Key), ..field("id", Kind::Int, false) };
    let mut fields = vec![id, field("tenant", Kind::Text, false)];
    fields.extend(more);
    Model {
        name: table.into(),
        table: table.into(),
        fields,
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    }
}

fn catalog() -> Catalog {
    let mut orders = model("orders", vec![field("owner", Kind::Text, false), field("deleted_at", Kind::Time, true)]);
    orders.deleted = Some(FieldId(3));
    Catalog {
        models: vec![
            orders,
            model("lines", vec![link("order_id", ORDERS)]),
            model("parts", vec![link("line_id", LINES)]),
            model("profiles", vec![field("owner", Kind::Text, true), field("email", Kind::Text, true)]),
            model("contacts", vec![field("email", Kind::Text, false)]),
            papers(),
        ],
    }
}

/// A text key and an encrypted field that `blank` empties.
fn papers() -> Model {
    let passport = Field { encrypted: true, ..field("passport", Kind::Text, true) };
    let mut papers = model("papers", vec![field("owner", Kind::Text, true), passport]);
    papers.fields[0] = field("id", Kind::Text, false);
    papers
}

fn mark(model: u16, field: i64, word: &str, erase: &str, reason: &str) -> Val {
    Val::list([
        Val::Int(model.into()),
        Val::Int(field),
        Val::from(word),
        Val::from(erase),
        Val::from(reason),
    ])
}

fn marks() -> Val {
    Val::list([
        mark(ORDERS, 2, "person", "delete", ""),
        mark(LINES, 2, "person", "delete", ""),
        mark(PARTS, 2, "person", "delete", ""),
        mark(PROFILES, 2, "person", "blank", ""),
        mark(PROFILES, 3, "personal", "", ""),
        mark(PAPERS, 2, "person", "blank", ""),
        mark(PAPERS, 3, "personal", "", ""),
    ])
}

/// Plan `model` adds one row; its arguments are the fields after the tenant, for
/// `papers` also the key, first.
fn plans() -> Vec<Plan> {
    let mut plans: Vec<Plan> = (0_u16..)
        .zip(catalog().models)
        .map(|(at, model)| {
            let key = (at == PAPERS).then_some(0);
            // The mark of a deleted row belongs to the engine.
            let mark = model.deleted.map(|field| usize::from(field.0));
            let places = key.into_iter().chain((2..model.fields.len()).filter(move |place| Some(*place) != mark));
            let values = places
                .enumerate()
                .filter_map(|(arg, place)| Some((u16::try_from(arg).ok()?, u16::try_from(place).ok()?)))
                .map(|(arg, place)| (FieldId(place), Value::Arg { arg, path: Vec::new() }))
                .collect();
            let step = Step::Add { model: ModelId(at), values, each: None };
            Plan { name: "add".into(), steps: vec![step], answer: Answer::Nothing }
        })
        .collect();
    let key = Value::Arg { arg: 0, path: Vec::new() };
    let one = Cond::Compare { field: FieldId(0), sign: Sign::Equal, value: key };
    let step = Step::Remove { model: ModelId(ORDERS), wheres: vec![one] };
    plans.push(Plan { name: "delete".into(), steps: vec![step], answer: Answer::Nothing });
    plans
}

fn config() -> Config {
    Config {
        entry: String::new(),
        target: Target::Memory,
        readers: 1,
        wait: Duration::from_secs(2),
        statement: Duration::from_secs(5),
    }
}

fn database() -> Db<SqliteDriver, TokioPause> {
    let driver = SqliteDriver::new(&config());
    let mut db = Db::new(driver, TokioPause, catalog(), &plans(), Limits::default()).expect("database");
    // 32 bytes of zero: for tests only.
    db.set_keys(Keys::parse("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", None).expect("a key"));
    db
}

async fn add(db: &Db<SqliteDriver, TokioPause>, table: u16, tenant: &str, values: &[Datum]) {
    let tenant = Some(Datum::Text(tenant.into()));
    db.run(usize::from(table), None, tenant, 0, values, true).await.expect("a row");
}

fn text(value: &str) -> Datum {
    Datum::Text(value.into())
}

/// One order with a line and a part. The ids are the same `number` in all three.
async fn order(db: &Db<SqliteDriver, TokioPause>, number: i64, tenant: &str, owner: &str) {
    add(db, ORDERS, tenant, &[text(owner), Datum::Null]).await;
    add(db, LINES, tenant, &[Datum::Int(number)]).await;
    add(db, PARTS, tenant, &[Datum::Int(number)]).await;
}

/// Walks one service to its end. The rows or counts of each table.
async fn walk(person: &Person<SqliteDriver>, erase: bool, tenant: &str, user: &str) -> BTreeMap<String, i64> {
    let mut ask = Ask { tenant: tenant.into(), user: user.into(), after: None };
    let mut found = BTreeMap::new();
    for _ in 0..10_000 {
        let reply = if erase { person.erase(&ask).await } else { person.export(&ask).await };
        let Reply::Value(value) = reply.expect("a block") else { panic!("no value") };
        let next = if erase {
            let (removed, next) = read_erase(value).expect("form");
            for one in removed {
                *found.entry(one.table).or_insert(0) += one.count;
            }
            next
        } else {
            let (parts, next) = read_export(value).expect("form");
            for part in parts {
                *found.entry(part.table).or_insert(0) += i64::try_from(part.rows.len()).expect("few");
            }
            next
        };
        match next {
            Some(next) => ask.after = Some(next),
            None => return found,
        }
    }
    panic!("the walk does not end");
}

fn counts(found: &BTreeMap<String, i64>) -> [i64; 4] {
    ["db.orders", "db.lines", "db.parts", "db.profiles"].map(|table| found.get(table).copied().unwrap_or(0))
}

#[tokio::test]
async fn one_user_id_in_two_tenants_never_meets_and_a_chain_goes_with_its_owner() {
    let db = database();
    let person = Person::build(&db, "", &marks()).expect("marks");
    let mut number = 0;
    // More than one page of 200, one of them only marked as deleted.
    for at in 0..203 {
        number += 1;
        order(&db, number, "acme", "ann").await;
        if at == 0 {
            let tenant = Some(text("acme"));
            db.run(SOFT_DELETE, None, tenant, 1, &[Datum::Int(number)], true).await.expect("marked");
        }
    }
    for (tenant, user) in [("other", "ann"), ("acme", "bob"), ("acme", "ANN"), ("ACME", "ann")] {
        number += 1;
        order(&db, number, tenant, user).await;
    }
    for tenant in ["acme", "other"] {
        add(&db, PROFILES, tenant, &[text("ann"), text("ann@example.invalid")]).await;
        add(&db, PAPERS, tenant, &[text(tenant), text("ann"), text("X123")]).await;
    }
    assert_eq!(counts(&walk(&person, false, "acme", "ann").await), [203, 203, 203, 1]);
    assert_eq!(counts(&walk(&person, true, "acme", "ann").await), [203, 203, 203, 1]);
    assert_eq!(counts(&walk(&person, false, "acme", "ann").await), [0, 0, 0, 0]);
    // Again, as after a crash: nothing more goes.
    assert_eq!(counts(&walk(&person, true, "acme", "ann").await), [0, 0, 0, 0]);
    for (tenant, user) in [("other", "ann"), ("acme", "bob"), ("acme", "ANN"), ("ACME", "ann")] {
        let orders = counts(&walk(&person, false, tenant, user).await);
        assert_eq!(orders[..3], [1, 1, 1], "{tenant} {user}");
    }
    // The blanked profile of the other tenant is untouched.
    assert_eq!(counts(&walk(&person, false, "other", "ann").await)[3], 1);
    assert_eq!(walk(&person, false, "acme", "ann").await.get("db.papers"), Some(&0));
    assert_eq!(walk(&person, false, "other", "ann").await.get("db.papers"), Some(&1));
}

#[tokio::test]
async fn a_field_that_looks_personal_without_a_mark_is_named() {
    let db = database();
    let person = Person::build(&db, "", &marks()).expect("marks");
    let (warnings, _) = person.notes();
    assert!(warnings.iter().any(|one| one.contains("contacts.email")), "{warnings:?}");
    let quiet = Val::list([mark(CONTACTS, 2, "not_personal", "", "")]);
    let person = Person::build(&db, "", &quiet).expect("marks");
    assert!(!person.notes().0.iter().any(|one| one.contains("contacts.email")));
}

#[test]
fn marks_that_cannot_work_are_refused() {
    let db = database();
    let refused = |marks: Vec<Val>| Person::build(&db, "", &Val::list(marks)).err().expect("refused").message().to_owned();
    assert!(refused(vec![mark(ORDERS, 2, "person", "keep", "")]).contains("reason"));
    // The user field of `orders` cannot be empty.
    assert!(refused(vec![mark(ORDERS, 2, "person", "blank", "")]).contains("| None"));
    // A child of rows that are deleted cannot stay.
    let kept = vec![mark(ORDERS, 2, "person", "delete", ""), mark(LINES, 2, "person", "keep", "tax law")];
    assert!(refused(kept).contains("cannot stay"));
    // Nor can a reference to them be left without a word.
    assert!(refused(vec![mark(ORDERS, 2, "person", "delete", "")]).contains("lines.order_id"));
    // Without a tenant the rows of every tenant would be met.
    let mut open = catalog();
    open.models[usize::from(ORDERS)].tenant = None;
    let driver = SqliteDriver::new(&config());
    let bare = Db::new(driver, TokioPause, open, &[], Limits::default()).expect("database");
    let one = Val::list([mark(ORDERS, 2, "person", "delete", "")]);
    assert!(Person::build(&bare, "", &one).err().expect("refused").message().contains("no tenant"));
    // Two models that refer to each other.
    let mut round = catalog();
    round.models[usize::from(ORDERS)].fields[2] = link("owner", LINES);
    let driver = SqliteDriver::new(&config());
    let round = Db::new(driver, TokioPause, round, &[], Limits::default()).expect("database");
    let both = Val::list([ORDERS, LINES, PARTS].map(|model| mark(model, 2, "person", "delete", "")));
    assert!(Person::build(&round, "", &both).err().expect("refused").message().contains("circle"));
    // A link to a model that names no person.
    assert!(refused(vec![mark(LINES, 2, "person", "delete", "")]).contains("names no person"));
}
