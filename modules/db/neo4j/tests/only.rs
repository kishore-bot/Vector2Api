//! A rule of `only` is in the Cypher text.

mod common;

use common::{catalog, driver, NAME, PROJECTS};
use v2_db::compile::compile_linked;
use v2_db::driver::Driver;
use v2_db::needed::fields;
use v2_db::plan::{Answer, CallerPart, Cond, Plan, Sign, Step, Value};
use v2_db::restrict::restrict;
use v2_db::rules::{Rule, Rules};

#[test]
fn the_rule_is_in_the_text() {
    let cond = Cond::Compare { field: NAME, sign: Sign::Equal, value: Value::Caller(CallerPart::User) };
    let rules = Rules { list: vec![Rule { name: "Mine".into(), model: PROJECTS, cond, after: None }], sets: vec![1], ..Rules::default() };
    let step = Step::Remove { model: PROJECTS, wheres: vec![] };
    let plan = Plan { name: "p".into(), steps: vec![step], answer: Answer::Nothing };
    let mut tables = catalog();
    // Only the projects: no task cascades from them in this test.
    tables.models.truncate(1);
    let text = |plan: &Plan| {
        let (program, _) = compile_linked(&tables, plan, &fields(plan), 0, &v2_db::compile::Extras::default(), None, v2_db::driver::Habits::default()).expect("compiled");
        let op = program.ops.last().expect("a statement");
        format!("{:?}", driver().prepare(&tables, op).expect("prepared"))
    };
    let ruled = restrict(&tables, &plan, &rules, 1, false).expect("restricted");
    assert!(!text(&plan).contains("n.`name` ="));
    assert!(text(&ruled.plan).contains("n.`name` ="), "{}", text(&ruled.plan));
}
