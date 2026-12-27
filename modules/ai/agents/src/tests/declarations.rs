//! What is refused at the start, and the tables.

use crate::declare::{Allowed, Declared, Has, Route, agents};

fn route(name: &str, read: bool) -> Route {
    Route {
        number: 3,
        name: name.to_owned(),
        read,
        stream: false,
        allow: None,
        about: "Reads.".to_owned(),
        input: r#"{"type":"object"}"#.to_owned(),
    }
}

fn declared(tools: &[&str]) -> Declared {
    Declared {
        name: "Help.ask".to_owned(),
        instruct: "Help.".to_owned(),
        tools: tools.iter().map(|one| (*one).to_owned()).collect(),
        max_rounds: 6,
        seconds: 60,
        max_tokens: 50_000,
        max_output: 1024,
        ..Declared::default()
    }
}

#[test]
fn wrong_names_and_missing_parts_are_startup_errors() {
    let routes = [route("Orders.get", true), route("Orders.cancel", false), route("Help.ask", false)];
    let has = Has { routes: &routes, rag: false, database: true, deadline_ms: 120_000, remote: &[] };
    let made = agents(vec![declared(&["Orders.get", "Orders.cancel"])], &has).expect("good");
    assert_eq!(made[0].tools.iter().map(|tool| tool.ask).collect::<Vec<_>>(), [false, true]);
    for wrong in ["Orders.gett", "rag:manuals", "Help.ask"] {
        assert!(agents(vec![declared(&[wrong])], &has).is_err(), "{wrong}");
    }
    let short = Has { deadline_ms: 30_000, ..has };
    let why = agents(vec![declared(&["Orders.get"])], &short).expect_err("over the deadline");
    assert!(why.contains("request_deadline"), "{why}");
    let none = Has { database: false, ..has };
    let why = agents(vec![declared(&["Orders.cancel"])], &none).expect_err("needs a database");
    assert!(why.contains("database"), "{why}");
    let mut auto = declared(&["Orders.cancel"]);
    auto.auto = vec!["Orders.cancel".to_owned()];
    assert!(agents(vec![auto], &none).is_ok());
}

#[test]
fn the_tables_and_functions_pass_the_checks_of_the_database_module() {
    let made = v2_db_use::Schema::new("agents", &crate::book::tables::tables(), &crate::book::tables::functions());
    assert!(made.is_ok(), "{:?}", made.err());
}

#[test]
fn a_tool_of_another_server_needs_the_settings_and_waits_when_it_writes() {
    let remote = [Allowed { name: "mcp:tracker.create".into(), writes: true, permission: "tracker:use".into() }];
    let has = Has { routes: &[], rag: false, database: true, deadline_ms: 120_000, remote: &remote };
    let made = agents(vec![declared(&["mcp:tracker.create"])], &has).expect("allowed");
    let tool = &made[0].tools[0];
    assert!(tool.ask && tool.writes);
    assert_eq!(tool.model_name, "mcp__tracker__create");
    assert_eq!(tool.allow.as_deref(), Some("tracker:use"));
    assert!(agents(vec![declared(&["mcp:tracker.drop"])], &has).is_err());
}

#[test]
fn memory_needs_a_database_and_its_tool_needs_memory() {
    let has = Has { routes: &[], rag: false, database: true, deadline_ms: 120_000, remote: &[] };
    let why = agents(vec![declared(&["memory:remember"])], &has).expect_err("no memory declared");
    assert!(why.contains("memory=Memory()"), "{why}");
    let with = |memory| Declared { memory, ..declared(&["memory:remember"]) };
    let made = agents(vec![with(20)], &has).expect("good");
    assert!(made[0].memory == 20 && made[0].tools[0].ask && made[0].tools[0].writes);
    assert!(agents(vec![with(51)], &has).is_err());
    let none = Has { database: false, ..has };
    let why = agents(vec![Declared { memory: 5, ..declared(&[]) }], &none).expect_err("no database");
    assert!(why.contains("database"), "{why}");
}
