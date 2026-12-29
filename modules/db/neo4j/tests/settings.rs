//! The checks of a `[db]` entry, and the rules that `db create` makes.

mod common;

use std::path::Path;

use v2_neo4j::{RuleKind, Settings, Tls, wanted};

fn parse(extra: &[(&str, &str)]) -> Result<Settings, String> {
    let mut pairs = vec![("name", "neo4j"), ("user", "neo4j")];
    pairs.extend_from_slice(extra);
    let pairs: Vec<(String, String)> =
        pairs.into_iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect();
    Settings::parse("", &pairs, Path::new("."))
}

#[test]
fn tls_is_on_unless_a_local_server_turns_it_off() {
    assert_eq!(parse(&[]).expect("defaults").tls, Tls::System);
    assert_eq!(parse(&[("tls", "off")]).expect("local").tls, Tls::Off);
    let far = parse(&[("tls", "off"), ("host", "db.example.com")]);
    assert!(far.expect_err("refused").contains("TLS is off"));
}

#[test]
fn an_unknown_or_unused_key_stops_the_start() {
    assert!(parse(&[("pol", "3")]).expect_err("unknown").contains("unknown key pol"));
    assert!(parse(&[("replicas", "a")]).expect_err("unused").contains("not in this module"));
    assert!(parse(&[("host", "a@b")]).expect_err("host").contains("not a name"));
}

#[test]
fn the_password_never_prints() {
    let settings = parse(&[("password", "hunter22")]).expect("parses");
    assert!(!format!("{settings:?}").contains("hunter22"));
}

#[test]
fn the_rules_have_the_names_of_the_first_version() {
    let rules = wanted(&common::catalog()).expect("plain names");
    let has = |kind, name: &str| rules.iter().any(|rule| rule.kind == kind && rule.name == name);
    assert!(has(RuleKind::Unique, "vector2_counters_name"));
    assert!(has(RuleKind::Unique, "vt2_projects_id_unique"));
    assert!(has(RuleKind::Unique, "vt2_projects_tenant_id_name_unique"));
    assert!(has(RuleKind::Index, "vt2_tasks_project_id_index"));
    assert!(has(RuleKind::Search, "vt2_projects_name_search"));
}
