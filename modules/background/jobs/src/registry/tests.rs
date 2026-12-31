//! The options of `@job`, as `engine.works/1` gives them.

use v2_sdk::Val;

use super::{Registry, job};

fn options(changed: &[(&str, Val)]) -> Val {
    let mut all = vec![
        ("retries", Val::Int(3)),
        ("deadline", Val::Text("30s".into())),
        ("concurrency", Val::Int(1)),
        ("priority", Val::Int(0)),
        ("every", Val::Null),
        ("cron", Val::Null),
        ("timezone", Val::Text("UTC".into())),
        ("allow", Val::Null),
        ("aliases", Val::List(Vec::new())),
        ("misfire", Val::Text("run_once".into())),
        ("overlap", Val::Text("skip".into())),
        ("grace", Val::Text("60s".into())),
        ("max_catch_up", Val::Int(10)),
    ];
    for (key, value) in changed {
        for one in &mut all {
            if one.0 == *key {
                one.1 = value.clone();
            }
        }
    }
    Val::list(all.into_iter().map(|(key, value)| Val::list([Val::from(key), value])))
}

fn item(name: &str, changed: &[(&str, Val)], schema: &str) -> Val {
    Val::list([Val::Int(0), Val::from(name), options(changed), Val::from(schema), Val::from(""), Val::Bool(false)])
}

#[test]
fn good_options_are_read() {
    let made = job(item("Orders.send", &[("every", Val::Text("5m".into()))], "{}")).expect("good");
    assert_eq!((made.retries, made.deadline), (3, 30));
    assert_eq!(made.schedule.expect("a schedule").spec, "every:300");
}

#[test]
fn wrong_options_stop_the_start() {
    let refused = |changed: &[(&str, Val)], schema: &str| job(item("Orders.send", changed, schema)).is_err();
    assert!(refused(&[("retries", Val::Int(21))], "{}"));
    assert!(refused(&[("timezone", Val::Text("Europe/Berlin".into()))], "{}"));
    let every = ("every", Val::Int(60));
    assert!(refused(&[every.clone(), ("allow", Val::Text("admin".into()))], "{}"));
    assert!(refused(&[every], r#"{"required":["order"]}"#));
    assert!(job(item("no_class", &[], "{}")).is_err());
}

#[test]
fn an_alias_cannot_be_the_name_of_another_job() {
    let first = job(item("A.a", &[], "{}")).expect("good");
    let alias = ("aliases", Val::list([Val::from("A.a")]));
    let second = job(item("B.b", &[alias], "{}")).expect("good");
    assert!(Registry::of(vec![first, second]).is_err());
}

#[test]
fn skip_without_any_grace_would_never_run_and_stops_the_start() {
    let with = |misfire: &str, grace: Val| {
        let changed = [("every", Val::Int(60)), ("misfire", Val::Text(misfire.into())), ("grace", grace)];
        job(item("Orders.send", &changed, "{}")).is_ok()
    };
    assert!(!with("skip", Val::Int(0)));
    assert!(with("skip", Val::Int(1)) && with("run_once", Val::Int(0)));
}
