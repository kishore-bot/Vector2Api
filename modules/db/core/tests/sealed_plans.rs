//! Encrypted fields in compiled plans: what reaches a driver, what is refused at
//! the start, and turning the key.

mod common;

use common::*;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Op};
use v2_db::plan::{Cond, Sign, Step, Value};
use v2_db::retry::NoPause;
use v2_db::seal::{Column, Keys};

const ONE: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const TWO: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
const PERSON: ModelId = ModelId(0);
const NUMBER: FieldId = FieldId(1);

fn people() -> Catalog {
    Catalog {
        models: vec![Model {
            name: "Person".into(),
            table: "people".into(),
            fields: vec![
                field("id", Kind::Text),
                Field { encrypted: true, ..field("number", Kind::Text) },
                Field { nullable: true, ..field("number_blind", Kind::Text) },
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

fn keys() -> Keys {
    Keys::parse(TWO, Some(ONE)).expect("keys")
}

fn sealed_db(fake: Fake, steps: Vec<Step>) -> Result<Db<Fake, NoPause>, String> {
    let plans = [quiet("sealed", steps)];
    let mut db = Db::new(fake, NoPause, people(), &plans, Limits::default()).map_err(|error| error.message)?;
    db.set_keys(keys());
    Ok(db)
}

fn all_values(fake: &Fake) -> Vec<Datum> {
    fake.values().into_iter().flatten().collect()
}

#[test]
fn an_add_sends_the_sealed_value_and_the_hash_never_the_text() {
    let fake = Fake::default();
    let add = Step::Add { model: PERSON, values: vec![(FieldId(0), arg(0)), (NUMBER, arg(1))], each: None };
    let db = sealed_db(fake.clone(), vec![add]).expect("compiles");
    let args = [Datum::Text("p1".into()), Datum::Text("plain words".into())];
    block_on(db.run(0, None, None, 0, &args, true)).expect("runs");
    let sent = all_values(&fake);
    assert!(!sent.contains(&args[1]), "{sent:?}");
    assert!(sent.iter().any(|value| matches!(value, Datum::Text(text) if text.starts_with("v2e1."))));
    assert_eq!(sent.len(), 3, "the key, the sealed value and its hash");
}

#[test]
fn equality_asks_the_hash_column_with_every_key() {
    let fake = Fake::default();
    let find = Step::Find {
        model: PERSON,
        wheres: vec![Cond::Compare { field: NUMBER, sign: Sign::Equal, value: arg(0) }],
        order: Vec::new(),
        limit: None,
        lock: false,
    };
    let db = sealed_db(fake.clone(), vec![find]).expect("compiles");
    block_on(db.run(0, None, None, 0, &[Datum::Text("x".into())], true)).expect("runs");
    let found = all_values(&fake);
    assert!(found.iter().any(|value| matches!(value, Datum::List(hashes) if hashes.len() == 2)), "{found:?}");
    let Some(Op::Select { filter: Filter::All(parts), .. }) = fake.statements().pop() else { panic!("not a select") };
    assert!(parts.iter().any(|part| matches!(part, Filter::In { field: FieldId(2), .. })), "{parts:?}");
    let none = block_on(db.run(0, None, None, 0, &[Datum::Null], true));
    assert!(none.is_err(), "None given as an argument is refused");
}

#[test]
fn a_change_without_the_key_and_a_put_are_refused_at_the_start() {
    let change = Step::Change { model: PERSON, wheres: Vec::new(), set: vec![(NUMBER, arg(0))] };
    let why = sealed_db(Fake::default(), vec![change]).err().unwrap_or_default();
    assert!(why.contains("bound to one row"), "{why}");
    let put = Step::Put {
        model: PERSON,
        values: vec![(FieldId(0), arg(0)), (NUMBER, arg(1))],
        on: vec![FieldId(0)],
        set: Vec::new(),
    };
    let why = sealed_db(Fake::default(), vec![put]).err().unwrap_or_default();
    assert!(why.contains("put cannot write an encrypted field"), "{why}");
    let keyed = Step::Change {
        model: PERSON,
        wheres: vec![Cond::Compare { field: FieldId(0), sign: Sign::Equal, value: Value::Const(Datum::Text("p".into())) }],
        set: vec![(NUMBER, arg(0))],
    };
    assert!(sealed_db(Fake::default(), vec![keyed]).is_ok());
}

#[test]
fn turning_the_key_writes_old_values_only() {
    let column = Column::of(&people().models[0], NUMBER);
    let row = Datum::Text("p1".into());
    for (sealer, written) in [(Keys::parse(ONE, None).expect("old"), 1), (keys(), 0)] {
        let fake = Fake::default();
        let text = Datum::Text("x".into());
        let stored = sealer.seal(&column, &Datum::Null, &row, &text).expect("seals");
        let hash = sealer.blind(&column, &Datum::Null, &text).expect("hashes");
        fake.reads(1);
        if let Ok(mut slot) = fake.0.row.lock() {
            *slot = Some(vec![row.clone(), stored, hash]);
        }
        let db = sealed_db(fake.clone(), Vec::new()).expect("opens");
        // The fake answers the update with its one row, so one value counts.
        assert_eq!(block_on(db.turn_key()).expect("turns"), written);
        assert_eq!(fake.commits(), 1);
    }
}
