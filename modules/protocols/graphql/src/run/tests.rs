//! The request, the errors and the cut of the answer.

use std::sync::Arc;

use v2_sdk::Val;

use super::cache::Cache;
use super::exec::{Outcome, once};
use super::problem::{Problem, of_route};
use super::{Incoming, allowed_over_get, project, request};
use crate::known::{Known, hash};
use crate::lang;
use crate::settings::Config;
use crate::state::Ready;
use crate::tests::{planned, shop};

fn incoming<'a>(method: &'a str, content_type: Option<&'a str>, query: &'a str, body: &'a str) -> Incoming<'a> {
    Incoming { method, query, content_type, handle: Val::Null, body: body.as_bytes() }
}

fn status(known: &Known, config: &Config, one: Incoming<'_>) -> u16 {
    request::read(&one, known, config, &Cache::default()).map_or_else(|refused| refused.status, |_| 200)
}

#[test]
fn a_form_of_another_website_cannot_post() {
    let (known, config) = (Known::new(), Config::default());
    let body = r#"{"query":"{ordersRecent{id}}"}"#;
    for kind in [None, Some("text/plain"), Some("application/x-www-form-urlencoded"), Some("")] {
        assert_eq!(status(&known, &config, incoming("POST", kind, "", body)), 415, "{kind:?}");
    }
    let json = Some("application/json; charset=utf-8");
    assert_eq!(status(&known, &config, incoming("POST", json, "", body)), 200);
}

#[test]
fn a_head_is_a_get_and_never_reads_a_body() {
    let (known, config) = (Known::new(), Config::default());
    let body = r#"{"query":"mutation{ordersPay(id:1)}"}"#;
    let json = Some("application/json");
    assert_eq!(status(&known, &config, incoming("HEAD", json, "", body)), 400);
    assert_eq!(status(&known, &config, incoming("HEAD", None, "query=%7BordersRecent%7Bid%7D%7D", "")), 200);
}

#[test]
fn the_cache_of_documents_has_a_limit() {
    let cache = Cache::default();
    for at in 0..1000 {
        cache.parsed(&format!("{{a{at}}}"), 100).expect("a document");
    }
    assert!(cache.len() <= 256, "{}", cache.len());
}

#[test]
fn only_reads_go_over_get() {
    let ready = Ready { schema: shop(), known: Known::new() };
    let config = Config::default();
    let plan = |text: &str| planned(&config, text, "{}").expect("a plan");
    assert!(allowed_over_get(&ready, &plan("{ordersRecent{id}}")).is_ok());
    assert!(allowed_over_get(&ready, &plan("mutation{ordersPay(id:1)}")).is_err());
}

#[test]
fn equal_reads_of_one_document_run_once_and_hidden_fields_not_at_all() {
    let ready = Ready { schema: shop(), known: Known::new() };
    let text = "{a:ordersOne(id:1){id} b:ordersOne(id:1){total} c:ordersOne(id:2){id} \
                d:ordersOne(id:3) @skip(if:true){id}}";
    let plan = planned(&Config::default(), text, "{}").expect("a plan");
    let (calls, places) = once(&ready, &plan.roots);
    assert_eq!(places, [Some(0), Some(0), Some(1), None]);
    // The numbers of the engine, not the places in the schema.
    assert_eq!(calls.iter().map(|one| (one.route, one.input)).collect::<Vec<_>>(), [
        (3, r#"{"id":1}"#),
        (3, r#"{"id":2}"#),
    ]);
}

#[test]
fn known_documents_are_found_by_their_hash_and_others_refused() {
    let text = "{ordersRecent{id}}";
    let mut known = Known::new();
    known.insert(hash(text), Arc::new(lang::parse(text, 100).expect("a document")));
    let config = Config { only_known: true, documents: Some("d".into()), ..Config::default() };
    let json = Some("application/json");
    let by_id = format!(r#"{{"documentId":"sha256:{}"}}"#, hash(text));
    assert_eq!(status(&known, &config, incoming("POST", json, "", &by_id)), 200);
    let other = r#"{"query":"{ordersRecent{total}}"}"#;
    assert_eq!(status(&known, &config, incoming("POST", json, "", other)), 403);
    let lie = format!(r#"{{"query":"{{a}}","documentId":"sha256:{}"}}"#, hash(text));
    assert_eq!(status(&known, &config, incoming("POST", json, "", &lie)), 400);
    let get = format!("documentId=sha256%3A{}", hash(text));
    assert_eq!(status(&known, &config, incoming("GET", None, &get, "")), 200);
}

fn answered(text: &str, outcomes: Vec<Option<Outcome>>) -> String {
    let config = Config::default();
    let plan = planned(&config, text, "{}").expect("a plan");
    let body = project::answer(&shop(), &config, &plan, &outcomes).unwrap_or_else(|_| panic!("an answer"));
    String::from_utf8(body).expect("text")
}

fn data(json: &str) -> Option<Outcome> {
    Some(Ok(json.as_bytes().into()))
}

#[test]
fn only_the_asked_fields_in_their_order_with_every_digit() {
    let route = r#"{"id":9007199254740993,"total":"0.10","note":null,"lines":[{"sku":"a","state":"new"}],"secret":1}"#;
    let body = answered("{o:ordersOne(id:1){total n:id __typename lines{sku}}}", vec![data(route)]);
    assert_eq!(
        body,
        r#"{"data":{"o":{"total":"0.10","n":9007199254740993,"__typename":"OrdersOne","lines":[{"sku":"a"}]}}}"#
    );
}

#[test]
fn a_failed_field_leaves_the_others_and_says_only_what_the_route_said() {
    let said = br#"{"error":{"code":"E_FORBIDDEN","message":"request the permission required for this operation"}}"#;
    let failed = Some(Err(of_route(403, said)));
    let body = answered("{a:ordersOne(id:1){id} b:ordersOne(id:2){id}}", vec![failed, data(r#"{"id":2}"#)]);
    assert_eq!(
        body,
        r#"{"errors":[{"message":"request the permission required for this operation","path":["a"],"extensions":{"code":"E_FORBIDDEN"}}],"data":{"a":null,"b":{"id":2}}}"#
    );
}

#[test]
fn a_missing_value_takes_the_nearest_nullable_place() {
    let body = answered("{ordersOne(id:1){lines{sku}}}", vec![data(r#"{"lines":[{"sku":"a"},{}]}"#)]);
    assert!(body.contains(r#""path":["ordersOne","lines",1,"sku"]"#), "{body}");
    assert!(body.ends_with(r#""data":{"ordersOne":{"lines":null}}}"#) || body.ends_with(r#""data":{"ordersOne":null}}"#), "{body}");
}

#[test]
fn the_errors_of_a_route_have_two_forms_and_any_other_body_stays_inside() {
    let problem = of_route(404, br#"{"type":"about:blank","status":404,"detail":"there is no such order","code":"E_NOT_FOUND"}"#);
    assert_eq!((problem.code.as_str(), problem.message.as_str()), ("E_NOT_FOUND", "there is no such order"));
    let problem = of_route(500, b"Traceback: secret at line 3");
    assert_eq!(problem, Problem::new("E_INTERNAL", "internal error"));
    let problem = of_route(402, br#"{"pay":"here"}"#);
    assert_eq!(problem.code, "E_PAYMENT_REQUIRED");
}

#[test]
fn introspection_follows_the_document_and_has_a_size_limit() {
    let config = Config { flavor: "dev".into(), ..Config::default() };
    let text = r#"{__type(name:"OrdersOne"){kind name fields{name type{kind name ofType{name}}}}}"#;
    let plan = planned(&config, text, "{}").expect("a plan");
    let body = project::answer(&shop(), &config, &plan, &[None]).unwrap_or_else(|_| panic!("an answer"));
    let body = String::from_utf8(body).expect("text");
    assert!(body.starts_with(r#"{"data":{"__type":{"kind":"OBJECT","name":"OrdersOne","fields":["#), "{body}");
    let small = Config { max_answer: 100, ..config };
    let all = planned(&small, "{__schema{types{name fields{name type{name}}}}}", "{}").expect("a plan");
    assert!(project::answer(&shop(), &small, &all, &[None]).is_err());
}
