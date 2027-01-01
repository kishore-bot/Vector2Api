//! `only`: the condition of a rule is in every plan, a call without its rules is
//! an error, and what cannot carry a rule is refused at the start.

mod common;

use std::sync::Arc;

use common::{arg, block_on, Fake};
use v2_db::compile::compile_linked;
use v2_db::driver::Habits;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId, OnDelete, Reference};
use v2_db::op::Op;
use v2_db::plan::{Answer, CallerPart, Cond, Plan, Sign, Step, Sum, Value};
use v2_db::program::Need;
use v2_db::restrict::restrict;
use v2_db::retry::NoPause;
use v2_db::rules::{Caller, Rights, Rule, Rules};

const TASK: ModelId = ModelId(0);
const MEMBER: ModelId = ModelId(1);
const NOTE: ModelId = ModelId(2);

fn field(name: &str, kind: Kind) -> Field {
    Field { name: name.into(), kind, nullable: false, made: None, default: None, refers: None, encrypted: false, searchable: false, max_bytes: 0, shape: None }
}

fn model(name: &str, fields: Vec<Field>) -> Model {
    Model { name: name.into(), table: name.to_lowercase().into(), fields, key: FieldId(0), tenant: None, deleted: None, version: None, unique: Vec::new(), index: Vec::new() }
}

/// `task(id, owner)`, `member(id, user)`, `note(id, task -> task, cascade)`.
fn catalog() -> Catalog {
    let mut link = field("task", Kind::Int);
    link.refers = Some(Reference { model: TASK, on_delete: OnDelete::Cascade });
    Catalog {
        models: vec![
            model("Task", vec![field("id", Kind::Int), field("owner", Kind::Text)]),
            model("Member", vec![field("id", Kind::Int), field("user", Kind::Text)]),
            model("Note", vec![field("id", Kind::Int), link]),
        ],
    }
}

fn mine(part: CallerPart) -> Cond {
    Cond::Compare { field: FieldId(1), sign: Sign::Equal, value: Value::Caller(part) }
}

fn rules_on(model: ModelId) -> Rules {
    Rules { list: vec![Rule { name: "Mine".into(), model, cond: mine(CallerPart::User), after: None }], sets: vec![1], ..Rules::default() }
}

fn plan(steps: Vec<Step>) -> Plan {
    Plan { name: "p".into(), steps, answer: Answer::Nothing }
}

/// How many conditions that compare the owner with the user stand under `cond`.
fn found(cond: &Cond) -> usize {
    match cond {
        Cond::Compare { value: Value::Caller(_), .. } => 1,
        Cond::Compare { .. } | Cond::In { .. } | Cond::Contains { .. } | Cond::StartsWith { .. } | Cond::Search { .. } => 0,
        Cond::InRows { wheres, .. } | Cond::All(wheres) | Cond::Any(wheres) => wheres.iter().map(found).sum(),
        Cond::Not(inner) => found(inner),
        Cond::Given { part, .. } => found(part),
    }
}

fn wheres(step: &Step) -> &[Cond] {
    match step {
        Step::Get { wheres, .. }
        | Step::Find { wheres, .. }
        | Step::Count { wheres, .. }
        | Step::Change { wheres, .. }
        | Step::Remove { wheres, .. }
        | Step::Save { wheres, .. }
        | Step::Group { wheres, .. }
        | Step::Take { wheres, .. }
        | Step::SetMany { wheres, .. }
        | Step::Page { wheres, .. } => wheres,
        Step::Add { .. } | Step::Check { .. } | Step::Put { .. } => &[],
    }
}

fn every_step() -> Vec<Step> {
    vec![
        Step::Get { model: TASK, key: arg(0), wheres: vec![], lock: false },
        Step::Find { model: TASK, wheres: vec![], order: vec![], limit: None, lock: false },
        Step::Count { model: TASK, wheres: vec![] },
        Step::Change { model: TASK, wheres: vec![], set: vec![] },
        Step::Remove { model: TASK, wheres: vec![] },
        Step::Save { model: TASK, key: arg(0), wheres: vec![], set: vec![], version: None },
        Step::Group { model: TASK, wheres: vec![], by: vec![], sums: vec![(Sum::Count, None)], order: vec![], limit: None },
        Step::Take { model: TASK, wheres: vec![], order: vec![], limit: arg(0), set: vec![] },
        Step::Page { model: TASK, wheres: vec![], order: vec![], size: arg(0), cursor: arg(1) },
        Step::SetMany { model: TASK, wheres: vec![], each: arg(0), key: arg(0), set: vec![] },
    ]
}

#[test]
fn every_kind_of_step_gets_the_rule() {
    // `Note` cascades from `Task` and has no rule, so the remove is allowed.
    let out = restrict(&catalog(), &plan(every_step()), &rules_on(TASK), 1, false).unwrap();
    for step in &out.plan.steps {
        assert_eq!(wheres(step).iter().map(found).sum::<usize>(), 1, "{step:?}");
    }
    assert_eq!(out.applied, 1);
}

#[test]
fn inner_rows_get_their_rule_also_under_not() {
    let inner = Cond::InRows { field: FieldId(0), model: MEMBER, take: FieldId(0), wheres: vec![] };
    let cond = Cond::Not(Box::new(Cond::Any(vec![Cond::All(vec![inner])])));
    let step = Step::Find { model: TASK, wheres: vec![cond], order: vec![], limit: None, lock: false };
    let out = restrict(&catalog(), &plan(vec![step]), &rules_on(MEMBER), 1, false).unwrap();
    assert_eq!(wheres(&out.plan.steps[0]).iter().map(found).sum::<usize>(), 1);
}

#[test]
fn a_link_to_a_ruled_row_is_checked_and_a_delete_that_cascades_into_one_is_refused() {
    let add = Step::Add { model: NOTE, values: vec![(FieldId(1), arg(0))], each: None };
    let out = restrict(&catalog(), &plan(vec![add]), &rules_on(TASK), 1, false).unwrap();
    assert_eq!(out.extras.links.len(), 1);
    let remove = Step::Remove { model: TASK, wheres: vec![] };
    let why = restrict(&catalog(), &plan(vec![remove]), &rules_on(NOTE), 1, false).unwrap_err();
    assert!(why.contains("Note"), "{why}");
}

#[test]
fn a_written_row_is_asked_about_also_without_a_caller() {
    let add = Step::Add { model: TASK, values: vec![(FieldId(1), arg(0))], each: None };
    let named = |field| Step::Change {
        model: TASK,
        wheres: vec![Cond::Compare { field, sign: Sign::Equal, value: arg(1) }],
        set: vec![(FieldId(1), arg(0))],
    };
    for nobody in [false, true] {
        for step in [add.clone(), named(FieldId(0))] {
            let out = restrict(&catalog(), &plan(vec![step]), &rules_on(TASK), 1, nobody).unwrap();
            assert_eq!(out.applied, 1);
            let (program, _) = compile_linked(&catalog(), &out.plan, &[vec![]], 0, &out.extras, None, Habits::default()).unwrap();
            let Some(Op::Counts { marks, .. }) = program.ops.last() else { panic!("{:?}", program.ops) };
            assert_eq!(marks.len(), 2);
            assert!(matches!(program.trips.last().unwrap().expects.last().unwrap().need, Need::Alike { .. }));
        }
    }
    let why = restrict(&catalog(), &plan(vec![named(FieldId(1))]), &rules_on(TASK), 1, false).unwrap_err();
    assert!(why.contains("def after"), "{why}");
    // A column that the rule does not read, and a rule that lets every row be written.
    let mut rules = rules_on(TASK);
    rules.list[0].after = Some(Cond::All(vec![]));
    for step in [add, named(FieldId(1))] {
        let out = restrict(&catalog(), &plan(vec![step]), &rules, 1, false).unwrap();
        let (program, _) = compile_linked(&catalog(), &out.plan, &[vec![]], 0, &out.extras, None, Habits::default()).unwrap();
        assert!(!program.ops.iter().any(|op| matches!(op, Op::Counts { .. })));
    }
}

#[test]
fn put_on_a_ruled_model_is_refused() {
    let put = Step::Put { model: TASK, values: vec![], on: vec![], set: vec![] };
    assert!(restrict(&catalog(), &plan(vec![put]), &rules_on(TASK), 1, false).is_err());
}

#[test]
fn without_a_caller_no_comparison_holds_also_under_not() {
    let mut rules = rules_on(TASK);
    rules.list[0].cond = Cond::Not(Box::new(mine(CallerPart::User)));
    let step = Step::Find { model: TASK, wheres: vec![], order: vec![], limit: None, lock: false };
    let out = restrict(&catalog(), &plan(vec![step]), &rules, 1, true).unwrap();
    assert_eq!(wheres(&out.plan.steps[0]), [Cond::Not(Box::new(Cond::All(vec![])))]);
}

#[test]
fn a_rule_that_a_rule_cannot_be_is_refused() {
    let mut rules = rules_on(TASK);
    for cond in [
        Cond::Compare { field: FieldId(1), sign: Sign::Equal, value: arg(0) },
        Cond::Search { field: FieldId(1), value: Value::Caller(CallerPart::User) },
        Cond::Compare { field: FieldId(0), sign: Sign::Equal, value: Value::Caller(CallerPart::User) },
    ] {
        rules.list[0].cond = cond;
        assert!(rules.check(&catalog()).is_err());
    }
}

fn run(db: &Db<Fake, NoPause>, rights: &Rights) -> bool {
    block_on(db.run_ruled(0, None, None, 0, &[Datum::Int(1)], false, rights)).is_ok()
}

fn caller(set: u16, user: Datum) -> Rights {
    Rights::Caller(Caller { sets: vec![set], user, permissions: Datum::List(Vec::<Datum>::new().into()) })
}

#[test]
fn a_call_without_its_rules_or_with_an_unknown_set_is_an_error() {
    let get = plan(vec![Step::Get { model: TASK, key: arg(0), wheres: vec![], lock: false }]);
    let fake = Fake::default();
    fake.reads(1);
    let db = Db::new_ruled(fake.clone(), NoPause, catalog(), &[get], &rules_on(TASK), Limits::default()).unwrap();
    assert!(!run(&db, &Rights::Absent));
    assert!(!run(&db, &caller(7, Datum::Null)));
    assert!(run(&db, &Rights::Unruled));
    assert!(run(&db, &caller(0, Datum::Text(Arc::from("ann")))));
    // A missing user still runs: the program in which no comparison holds.
    run(&db, &caller(0, Datum::Null));
    let last = fake.values().pop().unwrap();
    assert!(!last.contains(&Datum::Null), "no NULL is bound for the user: {last:?}");
}

/// The values that the last statement got.
fn bound(cond: Cond, user: Datum) -> Vec<Datum> {
    let mut rules = rules_on(TASK);
    rules.list[0].cond = cond;
    let find = plan(vec![Step::Find { model: TASK, wheres: vec![], order: vec![], limit: None, lock: false }]);
    let fake = Fake::default();
    let db = Db::new_ruled(fake.clone(), NoPause, catalog(), &[find], &rules, Limits::default()).unwrap();
    assert!(run(&db, &caller(0, user)));
    fake.values().pop().unwrap()
}

#[test]
fn without_a_user_an_empty_list_of_permissions_gives_no_row_under_not() {
    let among = Cond::In { field: FieldId(1), values: Value::Caller(CallerPart::Permissions) };
    let none = Datum::List(Vec::<Datum>::new().into());
    let rule = Cond::Not(Box::new(among));
    // With a user the list is bound; without one the statement does not read it.
    assert!(bound(rule.clone(), Datum::Text(Arc::from("ann"))).contains(&none));
    assert!(!bound(rule, Datum::Null).contains(&none));
}

#[test]
fn two_sets_in_one_call_give_both_conditions() {
    let mut rules = rules_on(TASK);
    let other = Cond::Compare { field: FieldId(0), sign: Sign::Greater, value: Value::Const(Datum::Int(5)) };
    rules.list.push(Rule { name: "Late".into(), model: TASK, cond: other, after: None });
    rules.sets.push(2);
    let find = plan(vec![Step::Find { model: TASK, wheres: vec![], order: vec![], limit: None, lock: false }]);
    let fake = Fake::default();
    let db = Db::new_ruled(fake.clone(), NoPause, catalog(), &[find], &rules, Limits::default()).unwrap();
    let both = Rights::Caller(Caller { sets: vec![0, 1], user: Datum::Text(Arc::from("ann")), permissions: Datum::List(Vec::<Datum>::new().into()) });
    assert!(run(&db, &both));
    let last = fake.values().pop().unwrap();
    assert!(last.contains(&Datum::Text(Arc::from("ann"))) && last.contains(&Datum::Int(5)), "{last:?}");
}

#[test]
fn too_many_sets_and_too_many_programs_are_refused() {
    let find = |name: &str| {
        let mut made = plan(vec![Step::Find { model: TASK, wheres: vec![], order: vec![], limit: None, lock: false }]);
        made.name = name.into();
        made
    };
    let open = |rules: &Rules, plans: &[Plan]| Db::new_ruled(Fake::default(), NoPause, catalog(), plans, rules, Limits::default());
    // Seven rules in seven sets: their unions are more than the limit.
    let mut many = rules_on(TASK);
    for place in 1..7 {
        let rule = many.list[0].clone();
        many.list.push(rule);
        many.sets.push(1 << place);
    }
    let why = open(&many, &[find("p")]).err().unwrap();
    assert!(why.message.contains("sets of rules"), "{why}");
    let plans: Vec<Plan> = (0..2_000).map(|number| find(&format!("p{number}"))).collect();
    let why = open(&rules_on(TASK), &plans).err().unwrap();
    assert!(why.message.contains("programs"), "{why}");
}

#[test]
fn fixed_sql_that_would_show_deleted_rows_is_found() {
    // `Task` marks them in `deleted_at`.
    let catalog = common::catalog();
    let table = &*catalog.models[0].table;
    let shown = |sql: &str| v2_db::rules::shows_deleted(sql, &catalog).map(|(model, column)| (&*model.name, column));
    assert_eq!(shown(&format!("SELECT 1 FROM {table}")), Some(("Task", "deleted_at")));
    assert_eq!(shown(&format!("SELECT 1 FROM \"{table}\" AS t WHERE t.\"deleted_at\" IS NULL")), None);
    assert_eq!(shown("SELECT 1 FROM something_else"), None);
}

#[test]
fn fixed_sql_that_names_a_ruled_table_is_found() {
    let tables: Vec<Arc<str>> = vec![Arc::from("task")];
    for sql in ["SELECT * FROM task", "SELECT * FROM \"Task\" WHERE 1", "DELETE FROM public.task"] {
        assert_eq!(v2_db::rules::named_table(sql, &tables), Some("task"), "{sql}");
    }
    assert_eq!(v2_db::rules::named_table("SELECT * FROM task_log", &tables), None);
}
