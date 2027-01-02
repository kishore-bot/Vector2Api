//! `@cached`: what is kept, for whom, and what clears it. Written only; run later.

mod common;

use std::pin::pin;
use std::sync::atomic::Ordering;

use common::{arg, block_on, catalog, encrypted_catalog, poll_once, quiet, Fake};
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::driver::Fault;
use v2_db::failure::Failure;
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, OnDelete, Reference};
use v2_db::plan::{Answer, CallerPart, Cond, Plan, Sign, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;
use v2_db::rules::{Caller, Rights, Rule, Rules};

const TASK: ModelId = ModelId(0);
const NOTE: ModelId = ModelId(2);

/// The plans, by number.
const NOTES: usize = 0;
const TASKS: usize = 1;
const ADD_NOTE: usize = 2;

fn find(model: ModelId) -> Step {
    Step::Find { model, wheres: Vec::new(), order: Vec::new(), limit: None, lock: false }
}

fn plans() -> Vec<Plan> {
    vec![
        quiet("notes", vec![find(NOTE)]),
        quiet("tasks", vec![find(TASK)]),
        // `amount` of a note is required, so every add gives it.
        quiet("add_note", vec![Step::Add { model: NOTE, values: vec![(FieldId(1), arg(0)), (FieldId(2), arg(1))], each: None }]),
    ]
}

fn open(fake: &Fake) -> Db<Fake, NoPause> {
    fake.reads(1);
    let mut db = Db::new(fake.clone(), NoPause, catalog(), &plans(), Limits::default()).unwrap();
    db.keep_answers(NOTES, 60).unwrap();
    db.keep_answers(TASKS, 60).unwrap();
    db
}

/// The arguments of `add_note`: its text and its amount.
fn note() -> [Datum; 2] {
    [Datum::Text("x".into()), Datum::Text("1".into())]
}

async fn read(db: &Db<Fake, NoPause>, plan: usize, tenant: i64, args: &[Datum]) -> Result<Out, Failure> {
    db.run(plan, None, Some(Datum::Int(tenant)), 1_000, args, true).await
}

fn call(db: &Db<Fake, NoPause>, plan: usize, tenant: i64) -> Result<Out, Failure> {
    block_on(read(db, plan, tenant, &[]))
}

fn write_note(db: &Db<Fake, NoPause>) -> Result<Out, Failure> {
    block_on(db.run(ADD_NOTE, None, None, 1_000, &note(), true))
}

/// The statements that reached the database so far.
fn asked(fake: &Fake) -> usize {
    fake.statements().len()
}

#[test]
fn a_second_call_does_not_ask_the_database() {
    let fake = Fake::default();
    let db = open(&fake);
    call(&db, NOTES, 1).unwrap();
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), 1);
}

#[test]
fn another_tenant_never_gets_the_answer() {
    let fake = Fake::default();
    let db = open(&fake);
    call(&db, TASKS, 1).unwrap();
    call(&db, TASKS, 2).unwrap();
    assert_eq!(asked(&fake), 2);
}

#[test]
fn another_user_under_only_never_gets_the_answer() {
    let fake = Fake::default();
    fake.reads(1);
    let mine = Cond::Compare { field: FieldId(1), sign: Sign::Equal, value: Value::Caller(CallerPart::User) };
    let rules = Rules { list: vec![Rule { name: "Mine".into(), model: NOTE, cond: mine, after: None }], sets: vec![1], ..Rules::default() };
    let mut db = Db::new_ruled(fake.clone(), NoPause, catalog(), &plans()[..2], &rules, Limits::default()).unwrap();
    db.keep_answers(NOTES, 60).unwrap();
    db.keep_answers(TASKS, 60).unwrap();
    let ask = |plan: usize, user: &str| {
        let caller = Caller { sets: vec![0], user: Datum::Text(user.into()), permissions: Datum::List(Vec::new().into()) };
        block_on(db.run_ruled(plan, None, Some(Datum::Int(1)), 1_000, &[], true, &Rights::Caller(caller))).unwrap();
    };
    ask(NOTES, "a");
    ask(NOTES, "b");
    ask(NOTES, "a");
    assert_eq!(asked(&fake), 2);
    // No rule touches the tasks: the user is not in the key.
    ask(TASKS, "a");
    ask(TASKS, "b");
    assert_eq!(asked(&fake), 3);
}

#[test]
fn a_write_clears_the_answers_of_its_table_alone() {
    let fake = Fake::default();
    let db = open(&fake);
    call(&db, NOTES, 1).unwrap();
    call(&db, TASKS, 1).unwrap();
    write_note(&db).unwrap();
    let before = asked(&fake);
    call(&db, TASKS, 1).unwrap();
    assert_eq!(asked(&fake), before);
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), before + 1);
}

#[test]
fn a_read_that_began_before_a_commit_is_not_kept() {
    let fake = Fake::default();
    let db = open(&fake);
    fake.0.hold_once.store(true, Ordering::SeqCst);
    let mut early = pin!(read(&db, NOTES, 1, &[]));
    assert!(poll_once(early.as_mut()).is_pending());
    write_note(&db).unwrap();
    block_on(early).unwrap();
    let before = asked(&fake);
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), before + 1);
}

#[test]
fn a_reader_after_a_write_does_not_join_an_older_run() {
    let fake = Fake::default();
    let db = open(&fake);
    fake.0.hold_once.store(true, Ordering::SeqCst);
    let mut early = pin!(read(&db, NOTES, 1, &[]));
    assert!(poll_once(early.as_mut()).is_pending());
    write_note(&db).unwrap();
    let before = asked(&fake);
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), before + 1);
    block_on(early).unwrap();
}

#[test]
fn a_removed_row_clears_what_the_database_cascades_to() {
    // Its own catalog without tenants: a note goes with its task.
    let id = Field { made: Some(Made::Key), ..common::field("id", Kind::Int) };
    let link = Field {
        refers: Some(Reference { model: ModelId(0), on_delete: OnDelete::Cascade }),
        ..common::field("task_id", Kind::Int)
    };
    let model = |name: &str, table: &str, fields: Vec<Field>| Model {
        name: name.into(),
        table: table.into(),
        fields,
        key: FieldId(0),
        tenant: None,
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    };
    let cat = Catalog {
        models: vec![
            model("Task", "tasks", vec![id.clone(), common::field("title", Kind::Text)]),
            model("Note", "notes", vec![id, link]),
        ],
    };
    let plans = [
        quiet("notes", vec![find(ModelId(1))]),
        quiet("drop_task", vec![Step::Remove { model: ModelId(0), wheres: Vec::new() }]),
    ];
    let fake = Fake::default();
    fake.reads(1);
    let mut db = Db::new(fake.clone(), NoPause, cat, &plans, Limits::default()).unwrap();
    db.keep_answers(0, 60).unwrap();
    let ask = |plan| block_on(db.run(plan, None, None, 1_000, &[], true)).unwrap();
    ask(0);
    ask(1);
    let before = asked(&fake);
    ask(0);
    assert_eq!(asked(&fake), before + 1);
}

#[test]
fn an_open_transaction_neither_reads_nor_fills_and_its_rollback_clears() {
    let fake = Fake::default();
    let db = open(&fake);
    call(&db, NOTES, 1).unwrap();
    let tx = block_on(db.begin(true)).unwrap();
    let inside = |plan, args: &[Datum]| block_on(db.run(plan, Some(tx), None, 1_000, args, true)).unwrap();
    inside(NOTES, &[]);
    assert_eq!(asked(&fake), 2);
    inside(ADD_NOTE, &note());
    // Not committed yet: the others still get the kept answer.
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), 3);
    block_on(db.end(tx, false)).unwrap();
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), 4);
}

#[test]
fn a_cancelled_run_leaves_the_waiter_to_run_for_itself() {
    let fake = Fake::default();
    let db = open(&fake);
    fake.0.hold_once.store(true, Ordering::SeqCst);
    let mut first = Box::pin(read(&db, NOTES, 1, &[]));
    assert!(poll_once(first.as_mut()).is_pending());
    let mut second = pin!(read(&db, NOTES, 1, &[]));
    assert!(poll_once(second.as_mut()).is_pending());
    drop(first);
    block_on(second).unwrap();
    assert_eq!(asked(&fake), 1);
}

#[test]
fn a_failed_run_leaves_the_waiter_to_run_for_itself() {
    let fake = Fake::default();
    let db = open(&fake);
    fake.0.hold_once.store(true, Ordering::SeqCst);
    let mut first = pin!(read(&db, NOTES, 1, &[]));
    assert!(poll_once(first.as_mut()).is_pending());
    let mut second = pin!(read(&db, NOTES, 1, &[]));
    assert!(poll_once(second.as_mut()).is_pending());
    fake.fail_next(Fault::Unavailable("away".into()));
    assert!(block_on(first).is_err());
    assert!(block_on(second).is_ok());
    assert_eq!(asked(&fake), 2);
}

#[test]
fn a_ruled_plan_without_the_eighth_item_is_refused_also_with_a_kept_answer() {
    let fake = Fake::default();
    fake.reads(1);
    let mine = Cond::Compare { field: FieldId(1), sign: Sign::Equal, value: Value::Caller(CallerPart::User) };
    let rules = Rules { list: vec![Rule { name: "Mine".into(), model: NOTE, cond: mine, after: None }], sets: vec![1], ..Rules::default() };
    let mut db = Db::new_ruled(fake.clone(), NoPause, catalog(), &plans()[..1], &rules, Limits::default()).unwrap();
    db.keep_answers(NOTES, 60).unwrap();
    let ask = |rights: Rights| block_on(db.run_ruled(NOTES, None, Some(Datum::Int(1)), 1_000, &[], true, &rights));
    let caller = Caller { sets: vec![0], user: Datum::Text("a".into()), permissions: Datum::List(Vec::new().into()) };
    ask(Rights::Caller(caller)).unwrap();
    ask(Rights::Unruled).unwrap();
    assert!(ask(Rights::Absent).is_err());
    assert_eq!(asked(&fake), 2);
}

#[test]
fn equal_misses_run_once() {
    let fake = Fake::default();
    let db = open(&fake);
    fake.0.hold_once.store(true, Ordering::SeqCst);
    let mut first = pin!(read(&db, NOTES, 1, &[]));
    assert!(poll_once(first.as_mut()).is_pending());
    let mut second = pin!(read(&db, NOTES, 1, &[]));
    assert!(poll_once(second.as_mut()).is_pending());
    let a = block_on(first).unwrap();
    let b = block_on(second).unwrap();
    assert_eq!(a, b);
    assert_eq!(asked(&fake), 1);
}

#[test]
fn an_error_is_not_kept() {
    let fake = Fake::default();
    let db = open(&fake);
    fake.fail_next(Fault::Unavailable("away".into()));
    assert!(call(&db, NOTES, 1).is_err());
    assert!(call(&db, NOTES, 1).is_ok());
    assert_eq!(asked(&fake), 2);
}

#[test]
fn a_commit_with_an_unknown_end_keeps_nothing_of_its_table() {
    let fake = Fake::default();
    let db = open(&fake);
    if let Ok(mut fail) = fake.0.fail_commit.lock() {
        *fail = Some(Fault::Unavailable("lost".into()));
    }
    assert!(write_note(&db).is_err());
    let before = asked(&fake);
    call(&db, NOTES, 1).unwrap();
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), before + 2);
}

#[test]
fn a_cancelled_commit_keeps_nothing_of_its_table() {
    let fake = Fake::default();
    let db = open(&fake);
    fake.0.hold_commit.store(true, Ordering::SeqCst);
    let args = note();
    {
        let mut write = pin!(db.run(ADD_NOTE, None, None, 1_000, &args, true));
        assert!(poll_once(write.as_mut()).is_pending());
    }
    let before = asked(&fake);
    call(&db, NOTES, 1).unwrap();
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), before + 2);
}

#[test]
fn zero_bytes_switch_the_cache_off() {
    let fake = Fake::default();
    let mut db = open(&fake);
    db.set_cache_bytes(0);
    call(&db, NOTES, 1).unwrap();
    call(&db, NOTES, 1).unwrap();
    assert_eq!(asked(&fake), 2);
}

#[test]
fn what_cannot_be_kept_is_refused_with_the_name() {
    let fake = Fake::default();
    let locked = Step::Find { model: NOTE, wheres: Vec::new(), order: Vec::new(), limit: None, lock: true };
    let secret = Plan {
        name: "secrets".into(),
        steps: vec![find(TASK)],
        answer: Answer::Rows { step: StepId(0), fields: vec![("secret".into(), FieldId(4))] },
    };
    let all = [plans()[ADD_NOTE].clone(), quiet("locked", vec![locked]), secret, plans()[NOTES].clone()];
    let mut db = Db::new(fake, NoPause, encrypted_catalog(), &all, Limits::default()).unwrap();
    for (plan, name) in [(0, "add_note"), (1, "locked"), (2, "secrets")] {
        let error = db.keep_answers(plan, 60).unwrap_err();
        assert!(error.to_string().contains(name), "{error}");
    }
    for seconds in [0, -1, 86_401] {
        assert!(db.keep_answers(3, seconds).is_err());
    }
}
