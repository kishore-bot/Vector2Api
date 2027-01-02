//! `set_many`: the statements of a run, and what stops it before the write.

mod common;

use common::*;
use v2_db::datum::Datum;
use v2_db::failure::Failure;
use v2_db::model::{FieldId, ModelId};
use v2_db::op::{Filter, Op};
use v2_db::plan::{Cond, Plan, Step, Value};

/// `set_many` of the titles of tasks: a model with a tenant, a version and a deleted field.
fn retitle(set: u16) -> Plan {
    quiet(
        "Tasks.retitle",
        vec![Step::SetMany {
            model: ModelId(0),
            wheres: Vec::new(),
            each: arg(0),
            key: Value::Item { path: vec![0] },
            set: vec![(FieldId(set), Value::Item { path: vec![1] })],
        }],
    )
}

fn rows(keys: &[i64]) -> Datum {
    let row = |key: &i64| Datum::List(vec![Datum::Int(*key), Datum::Text("new".into())].into());
    Datum::List(keys.iter().map(row).collect::<Vec<_>>().into())
}

fn refusal(out: Result<v2_db::reply::Out, Failure>) -> String {
    match out {
        Err(Failure::Refused(refusal)) => format!("{} {}", refusal.code, refusal.message),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn the_rows_are_locked_and_counted_before_one_statement_writes_them() {
    let fake = Fake::default();
    fake.reads(2);
    let db = open(fake.clone(), &[retitle(2)]).expect("opens");
    run(&db, 0, Some(7), &[rows(&[2, 1])]).expect("runs");
    let statements = fake.statements();
    let [Op::Lock { .. }, Op::Select { lock: false, order, filter, .. }, Op::UpdateMany { set, bump, .. }] = &statements[..]
    else {
        panic!("a lock, a count and one write, got {statements:?}");
    };
    // The version counts up in the write itself, so the audit log gets one entry.
    assert_eq!((order[0].field, set.len(), *bump), (FieldId(0), 1, Some(FieldId(6))));
    let Filter::All(parts) = filter else { panic!("all of the rules and the keys") };
    assert!(parts.iter().any(|part| matches!(part, Filter::In { field: FieldId(0), .. })));
    assert!(has_equal(&parts[0], FieldId(1)) && has_not_deleted(&parts[0], FieldId(7)), "{filter:?}");
}

#[test]
fn one_statement_locks_only_where_the_row_alone_decides() {
    let cat = catalog();
    let locks = |wheres: Vec<Cond>| -> Vec<Op> {
        let mut plan = retitle(2);
        if let Step::SetMany { wheres: rules, .. } = &mut plan.steps[0] {
            *rules = wheres;
        }
        let needed = v2_db::needed::fields(&plan);
        let (program, _) = v2_db::compile::compile_linked(&cat, &plan, &needed, 0, &v2_db::compile::Extras::default(), None, v2_db::driver::Habits { one_lock: true, loose_links: false }).expect("compiles");
        program.ops
    };
    assert!(matches!(&locks(Vec::new())[..], [Op::Select { lock: true, .. }, Op::UpdateMany { .. }]));
    // A rule that looks into the projects: after a wait it must be read again.
    let rows = Cond::InRows { field: FieldId(5), model: ModelId(1), take: FieldId(0), wheres: Vec::new() };
    let ops = locks(vec![rows]);
    assert!(matches!(&ops[..], [Op::Lock { .. }, Op::Select { lock: false, .. }, Op::UpdateMany { .. }]), "{ops:?}");
}

#[test]
fn one_missing_row_stops_before_the_write() {
    let fake = Fake::default();
    fake.reads(1);
    let db = open(fake.clone(), &[retitle(2)]).expect("opens");
    let out = run(&db, 0, Some(7), &[rows(&[1, 2])]);
    assert!(refusal(out).starts_with("E_NOT_FOUND"));
    assert_eq!((fake.statements().len(), fake.commits(), fake.rollbacks()), (2, 0, 1));
}

#[test]
fn a_key_twice_and_too_many_rows_stop_before_any_statement() {
    let fake = Fake::default();
    let db = open(fake.clone(), &[retitle(2)]).expect("opens");
    let twice = refusal(run(&db, 0, Some(7), &[rows(&[1, 2, 1])]));
    assert!(twice.contains("same key twice"), "{twice}");
    let many: Vec<i64> = (0..1001).collect();
    let long = refusal(run(&db, 0, Some(7), &[rows(&many)]));
    assert!(long.contains("at most 1000 rows"), "{long}");
    assert!(fake.statements().is_empty());
}

#[test]
fn an_empty_list_passes() {
    let fake = Fake::default();
    let db = open(fake.clone(), &[retitle(2)]).expect("opens");
    run(&db, 0, Some(7), &[rows(&[])]).expect("nothing to do is not an error");
    assert_eq!(fake.commits(), 1);
}

#[test]
fn the_key_the_tenant_and_the_version_are_not_written() {
    // Task: 0 id, 1 tenant, 6 version, 7 deleted.
    for field in [0, 1, 6, 7] {
        let found = open(Fake::default(), &[retitle(field)]);
        assert!(found.is_err(), "field {field} was accepted");
    }
}
