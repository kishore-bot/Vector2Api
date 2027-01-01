//! The condition of a rule of `only` is in the statement text of PostgreSQL,
//! SQLite and MySQL.

mod common;

use common::{catalog, lite, my, pg, task};
use v2_db::compile::compile_linked;
use v2_db::model::{FieldId, Kind};
use v2_db::needed::fields;
use v2_db::plan::{Answer, CallerPart, Cond, Plan, Sign, Step, Value};
use v2_db::restrict::restrict;
use v2_db::rules::{Rule, Rules};

#[test]
fn the_rule_is_in_the_text_of_each_database() {
    // `owner` is field 5 of `tasks`.
    assert_eq!(catalog().models[0].fields[5].kind, Kind::Uuid);
    let cond = Cond::Compare { field: FieldId(5), sign: Sign::Equal, value: Value::Caller(CallerPart::User) };
    let rules = Rules { list: vec![Rule { name: "Mine".into(), model: task(), cond, after: None }], sets: vec![1], ..Rules::default() };
    let step = Step::Find { model: task(), wheres: vec![], order: vec![], limit: None, lock: false };
    let plan = Plan { name: "p".into(), steps: vec![step], answer: Answer::Nothing };
    let ruled = restrict(&catalog(), &plan, &rules, 1, false).unwrap();
    let (program, _) = compile_linked(&catalog(), &ruled.plan, &fields(&ruled.plan), 0, &ruled.extras, None, v2_db::driver::Habits::default()).unwrap();
    let op = &program.ops[0];
    // Without the rule the statement does not name the column at all.
    let (plain, _) = compile_linked(&catalog(), &plan, &fields(&plan), 0, &v2_db::compile::Extras::default(), None, v2_db::driver::Habits::default()).unwrap();
    assert!(!pg(&plain.ops[0]).sql.contains("owner"));
    assert!(pg(op).sql.contains("\"owner\" = $"), "{}", pg(op).sql);
    assert!(format!("{:?}", lite(op).steps).contains("owner"));
    assert!(format!("{:?}", my(op).steps).contains("owner"));
}
