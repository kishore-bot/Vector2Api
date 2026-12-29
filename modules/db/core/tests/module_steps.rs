//! The steps of modules (`take`, `put`, the changed count, the database clock),
//! their startup checks, and several owners on one database.
//! Written only; the tests run after all coding is done.

mod common;

use common::*;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, Unique};
use v2_db::op::{Filter, Op, Put};
use v2_db::plan::{Answer, Cond, Order, Plan, Sign, Step, StepId, Value};
use v2_db::retry::NoPause;

fn column(name: &str, kind: Kind) -> Field {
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

/// `v2_jobs`: 0 id, 1 tenant, 2 name (unique per tenant), 3 state, 4 tries,
/// 5 lease (may be empty).
fn jobs() -> Catalog {
    Catalog {
        models: vec![Model {
            name: "Job".into(),
            table: "v2_jobs".into(),
            fields: vec![
                Field { made: Some(Made::Key), ..column("id", Kind::Uuid) },
                column("tenant", Kind::Text),
                column("name", Kind::Text),
                column("state", Kind::Text),
                column("tries", Kind::Int),
                Field { nullable: true, ..column("lease", Kind::Time) },
            ],
            key: FieldId(0),
            tenant: Some(FieldId(1)),
            deleted: None,
            version: None,
            unique: vec![Unique { fields: vec![FieldId(2)], across_tenants: false }],
            index: Vec::new(),
        }],
    }
}

fn text(word: &str) -> Value {
    Value::Const(v2_db::datum::Datum::Text(word.into()))
}

fn lease() -> Value {
    Value::Clock(Some(Box::new(arg(0))))
}

fn take(set: Vec<(FieldId, Value)>) -> Step {
    Step::Take {
        model: ModelId(0),
        wheres: vec![Cond::Compare { field: FieldId(5), sign: Sign::Less, value: Value::Clock(None) }],
        order: vec![Order { field: FieldId(4), down: false }],
        limit: Value::Const(v2_db::datum::Datum::Int(10)),
        set,
    }
}

fn put(on: Vec<FieldId>, set: Vec<(FieldId, Value)>) -> Step {
    Step::Put {
        model: ModelId(0),
        values: vec![(FieldId(2), arg(0)), (FieldId(3), text("new")), (FieldId(4), Value::Const(v2_db::datum::Datum::Int(0)))],
        on,
        set,
    }
}

fn open_jobs(steps: Vec<Step>, answer: Answer) -> Result<Db<Fake, NoPause>, v2_db::error::Error> {
    let plan: Plan = plan("jobs", steps, answer);
    Db::new(Fake::default(), NoPause, jobs(), &[plan], Limits::default())
}

fn ops(step: Step) -> Vec<Op> {
    let cat = jobs();
    let plan = quiet("jobs", vec![step]);
    v2_db::check_plan::check(&cat, &plan).expect("the plan is right");
    let needed = v2_db::needed::fields(&plan);
    v2_db::compile::compile(&cat, &plan, &needed, 0).expect("it compiles").0.ops
}

#[test]
fn a_take_has_the_tenant_rule_and_the_database_clock() {
    let ops = ops(take(vec![(FieldId(5), lease())]));
    let [Op::Take { filter: Filter::All(parts), set, .. }] = ops.as_slice() else {
        panic!("one take: {ops:?}");
    };
    assert!(parts.iter().any(|part| matches!(part, Filter::Compare { field: FieldId(1), .. })));
    assert!(parts.iter().any(|part| matches!(part, Filter::Clock { plus: None, .. })));
    assert!(matches!(set.as_slice(), [(FieldId(5), Put::Clock(Some(_)))]));
}

#[test]
fn a_put_has_the_rule_with_the_tenant_in_front() {
    let ops = ops(put(vec![FieldId(2)], vec![(FieldId(4), Value::Column(FieldId(4)))]));
    let [Op::Upsert { conflict, .. }] = ops.as_slice() else {
        panic!("one put: {ops:?}");
    };
    assert_eq!(conflict, &[FieldId(1), FieldId(2)]);
}

#[test]
fn startup_refuses_a_wrong_take_or_put() {
    // Nothing is changed, so the same rows would come back.
    assert!(open_jobs(vec![take(Vec::new())], Answer::Nothing).is_err());
    // `state` is no unique rule.
    assert!(open_jobs(vec![put(vec![FieldId(3)], Vec::new())], Answer::Nothing).is_err());
    // The tenant is filled by the engine.
    assert!(open_jobs(vec![put(vec![FieldId(1), FieldId(2)], Vec::new())], Answer::Nothing).is_err());
    // A field of `on` cannot change.
    assert!(open_jobs(vec![put(vec![FieldId(2)], vec![(FieldId(2), text("x"))])], Answer::Nothing).is_err());
    // The clock is only for a time field.
    assert!(open_jobs(vec![take(vec![(FieldId(3), Value::Clock(None))])], Answer::Nothing).is_err());
}

#[test]
fn a_read_compares_with_the_database_clock() {
    let find = Step::Find {
        model: ModelId(0),
        wheres: vec![Cond::Compare { field: FieldId(5), sign: Sign::Less, value: Value::Clock(None) }],
        order: Vec::new(),
        limit: None,
        lock: false,
    };
    assert!(open_jobs(vec![find], Answer::Nothing).is_ok());
}

#[test]
fn the_count_of_a_change_and_the_newness_of_a_put_can_be_answered() {
    let change = Step::Change {
        model: ModelId(0),
        wheres: vec![Cond::Compare { field: FieldId(3), sign: Sign::Equal, value: text("new") }],
        set: vec![(FieldId(3), text("run"))],
    };
    assert!(open_jobs(vec![change], Answer::Value(Value::Counted(StepId(0)))).is_ok());
    let answer = Answer::Value(Value::Inserted(StepId(0)));
    assert!(open_jobs(vec![put(vec![FieldId(2)], Vec::new())], answer).is_ok());
}

#[test]
fn a_take_and_a_put_need_the_tenant() {
    let db = open_jobs(vec![put(vec![FieldId(2)], Vec::new())], Answer::Nothing).expect("opens");
    let out = block_on(db.run(0, None, None, 1, &[v2_db::datum::Datum::Text("a".into())], true));
    assert!(out.is_err());
}

#[test]
fn owners_share_the_transactions_of_a_database() {
    let app = Db::new(Fake::default(), NoPause, catalog(), &[], Limits::default()).expect("opens");
    let module = app.join(jobs(), &[]).expect("joins");
    let id = block_on(app.begin(true)).expect("begins");
    assert!(module.same_database(&app) && module.is_open(id));
    block_on(module.end(id, true)).expect("ends");
    assert!(!app.is_open(id));
}

#[test]
fn the_cells_of_put_and_take_are_read() {
    use v2_db::sdk::Val;
    let text = |word: &str| Val::Text(word.into());
    let empty = || Val::list([]);
    let clock = Val::list([text("clock"), Val::Null]);
    let set = Val::list([Val::list([Val::Int(5), clock])]);
    let limit = Val::list([text("const"), Val::Int(10)]);
    let take = Val::list([text("take"), Val::Int(0), empty(), empty(), limit, set.clone()]);
    assert!(matches!(v2_db::decode_step::step(&take, 0), Ok(Step::Take { .. })));
    let on = Val::list([Val::Int(2)]);
    let put = Val::list([text("put"), Val::Int(0), empty(), on, set]);
    assert!(matches!(v2_db::decode_step::step(&put, 0), Ok(Step::Put { .. })));
}

#[test]
fn a_module_table_says_on_purpose_that_it_has_no_tenant() {
    use v2_db::sdk::Val;
    let catalog = |tenant: Val| {
        let empty = || Val::list([]);
        let text = |word: &str| Val::Text(word.into());
        let model = Val::list([text("Job"), text("v2_jobs"), empty(), Val::Int(0), tenant, Val::Null, Val::Null, empty(), empty()]);
        Val::list([Val::list([model])])
    };
    let refused = v2_db::decode::tenant_said(&catalog(Val::Null)).expect_err("silent about the tenant");
    assert!(refused.to_string().contains("Job"));
    assert!(v2_db::decode::tenant_said(&catalog(Val::Text("none".into()))).is_ok());
    assert!(v2_db::decode::tenant_said(&catalog(Val::Int(1))).is_ok());
}

/// A find of the jobs with one condition; its filter and the values of one run.
fn found_with(cond: Cond, args: &[Datum]) -> (Filter, Vec<Datum>) {
    let find = Step::Find { model: ModelId(0), wheres: vec![cond], order: Vec::new(), limit: None, lock: false };
    let fake = Fake::default();
    let plan = quiet("find", vec![find]);
    let db = Db::new(fake.clone(), NoPause, jobs(), &[plan], Limits::default()).expect("opens");
    let tenant = Some(Datum::Text("acme".into()));
    block_on(db.run(0, None, tenant, 1, args, true)).expect("runs");
    let [Op::Select { filter: Filter::All(parts), .. }] = &fake.statements()[..] else { panic!("one read") };
    let filter = parts.last().expect("the condition").clone();
    (filter, fake.values().remove(0))
}

#[test]
fn a_none_in_the_list_of_in_never_reaches_a_driver() {
    let list = |words: &[Option<&str>]| {
        Datum::List(
            words.iter().map(|word| word.map_or(Datum::Null, |word| Datum::Text(word.into()))).collect::<Vec<_>>().into(),
        )
    };
    let given = list(&[Some("a"), None, Some("b")]);
    let wanted = list(&[Some("a"), Some("b")]);
    for values in [arg(0), Value::Const(given.clone())] {
        for negated in [false, true] {
            let cond = Cond::In { field: FieldId(3), values: values.clone() };
            let cond = if negated { Cond::Not(Box::new(cond)) } else { cond };
            let (_, sent) = found_with(cond, std::slice::from_ref(&given));
            assert!(sent.contains(&wanted), "{sent:?}");
        }
    }
}

#[test]
fn an_argument_that_may_be_none_against_a_required_field() {
    // `state` is never empty. `==` finds nothing by the plain form; `!=` and
    // `~(==)` must give every row, so they take `Same`.
    let compare = |sign| Cond::Compare { field: FieldId(3), sign, value: arg(0) };
    let not = |cond| Cond::Not(Box::new(cond));
    let same = |filter: &Filter| matches!(filter, Filter::Same { .. });
    let args = [Datum::Null];
    let (equal, _) = found_with(compare(Sign::Equal), &args);
    assert!(matches!(equal, Filter::Compare { .. }), "{equal:?}");
    let (differs, _) = found_with(compare(Sign::NotEqual), &args);
    assert!(same(&differs), "{differs:?}");
    let (no_equal, _) = found_with(not(compare(Sign::Equal)), &args);
    assert!(matches!(&no_equal, Filter::Not(inner) if same(inner)), "{no_equal:?}");
    let (no_differs, _) = found_with(not(compare(Sign::NotEqual)), &args);
    assert!(matches!(&no_differs, Filter::Not(inner) if !same(inner)), "{no_differs:?}");
    let (twice, _) = found_with(not(not(compare(Sign::Equal))), &args);
    assert!(matches!(&twice, Filter::Not(inner) if matches!(&**inner, Filter::Not(last) if !same(last))), "{twice:?}");
}

#[test]
fn an_add_takes_the_database_clock() {
    let add = |values| Step::Add { model: ModelId(0), values, each: None };
    let values = vec![(FieldId(2), arg(0)), (FieldId(3), text("new")), (FieldId(4), Value::Const(Datum::Int(0)))];
    let mut timed = values.clone();
    timed.push((FieldId(5), lease()));
    let ops = ops(add(timed));
    let [Op::Insert { values, .. }] = ops.as_slice() else { panic!("one add: {ops:?}") };
    assert!(values.iter().any(|item| matches!(item, (FieldId(5), Put::Clock(Some(_))))), "{values:?}");
}
