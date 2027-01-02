//! The schema and the checks of a document, with routes as `engine.routes/1`
//! gives them.

use std::collections::HashMap;

use serde_json::value::RawValue;

use crate::lang::{self, OperationKind, Refusal};
use crate::plan::{self, Plan};
use crate::schema::{self, Route, Schema};
use crate::sdl;
use crate::settings::Config;

const ORDER: &str = r#"{"type":"object","properties":{"id":{"type":"integer"},"total":{"type":"string","pattern":"^-?[0-9]+(\\.[0-9]+)?$"},"note":{"anyOf":[{"type":"string"},{"type":"null"}]},"lines":{"type":"array","items":{"type":"object","properties":{"sku":{"type":"string"},"state":{"enum":["new","paid"]}},"required":["sku","state"]}}},"required":["id","total","note","lines"]}"#;
const NONE: &str = r#"{"type":"object","properties":{},"required":[]}"#;

pub(crate) fn route(number: i64, name: &str, method: &str, input: &str, output: Option<&str>) -> Route {
    Route {
        number,
        name: name.into(),
        method: method.into(),
        read: method == "GET" || method == "QUERY",
        stream: false,
        public: false,
        about: String::new(),
        input: input.into(),
        output: output.map(String::from),
    }
}

pub(crate) fn shop() -> Schema {
    let list = format!(r#"{{"type":"array","items":{ORDER}}}"#);
    let limit = r#"{"type":"object","properties":{"limit":{"type":"integer","minimum":1,"maximum":100}},"required":[]}"#;
    let id = r#"{"type":"object","properties":{"id":{"type":"integer"},"price":{"type":"string","pattern":"^-?[0-9]+(\\.[0-9]+)?$"}},"required":["id"]}"#;
    let routes = [
        route(0, "Orders.recent", "GET", limit, Some(&list)),
        route(3, "Orders.one", "GET", id, Some(ORDER)),
        route(4, "Orders.pay", "POST", id, None),
    ];
    schema::build(&routes).expect("a schema").0
}

pub(crate) fn planned(config: &Config, text: &str, variables: &str) -> Result<Plan, Refusal> {
    let document = lang::parse(text, config.max_tokens)?;
    let given: HashMap<String, Box<RawValue>> = serde_json::from_str(variables).expect("variables");
    plan::plan(&shop(), config, &document, None, &given)
}

fn refused(config: &Config, text: &str) -> Refusal {
    planned(config, text, "{}").expect_err(text)
}

#[test]
fn names_types_and_wide_numbers() {
    let text = sdl::write(&shop());
    for wanted in [
        "ordersRecent(limit: Int): [OrdersRecent!]",
        "ordersOne(id: Long!, price: Decimal): OrdersOne",
        "ordersPay(id: Long!, price: Decimal): JSON",
        "scalar Long",
        "note: String\n",
        "enum OrdersOne_Lines_State {",
    ] {
        assert!(text.contains(wanted), "{wanted} is not in\n{text}");
    }
    assert!(!text.contains("__"), "{text}");
}

#[test]
fn a_type_that_cannot_be_said_leaves_its_route_out() {
    let union = r#"{"anyOf":[{"type":"integer"},{"type":"string"}]}"#;
    let routes = [route(0, "A.ok", "GET", NONE, None), route(1, "A.no", "GET", NONE, Some(union))];
    let (schema, left_out) = schema::build(&routes).expect("a schema");
    assert_eq!(left_out, ["A.no"]);
    assert_eq!(schema.operations.len(), 1);
    assert!(!sdl::write(&schema).contains("aNo"));
}

#[test]
fn two_equal_names_stop_the_start() {
    let routes = [route(0, "Orders.all_of", "GET", NONE, None), route(1, "Orders.allOf", "GET", NONE, None)];
    let why = schema::build(&routes).expect_err("a clash");
    assert!(why.contains("ordersAllOf"), "{why}");
}

#[test]
fn every_limit_stands_before_any_route() {
    let config = Config { max_calls: 3, max_depth: 2, max_cost: 200, max_fields: 40, ..Config::default() };
    let large = |text: &str| assert!(matches!(refused(&config, text), Refusal::TooLarge(_)), "{text}");
    // Aliases are calls of their own.
    large("{a:ordersOne(id:1){id} b:ordersOne(id:2){id} c:ordersOne(id:3){id} d:ordersOne(id:4){id}}");
    large("{ordersOne(id:1){lines{sku}}}");
    large("{ordersRecent(limit:100){id total note}}");
    // Fragments that double at every step.
    large(
        "{ordersOne(id:1){...a ...a}} fragment a on OrdersOne{...b ...b ...b ...b} \
         fragment b on OrdersOne{...c ...c ...c ...c} fragment c on OrdersOne{id total note id total}",
    );
    let small = Config { max_tokens: 5, ..Config::default() };
    assert!(matches!(refused(&small, "{ordersOne(id:1){id}}"), Refusal::TooLarge(_)));
    let nested = format!("{}{}", "{a".repeat(100), "}".repeat(100));
    assert!(matches!(refused(&Config::default(), &nested), Refusal::TooLarge(_)));
}

/// Fragments that hold deep inline fragments and spread each other add up. Without
/// the limit they could fill the stack, also with the largest settings.
#[test]
fn fragments_cannot_nest_without_end() {
    let config = Config { max_tokens: 100_000, max_fields: 5000, max_fragments: 200, ..Config::default() };
    let deep = |inner: &str| format!("{}{inner}{}", "...{".repeat(60), "}".repeat(60));
    let mut text = format!("{{{}}}", deep("...f0"));
    for at in 0..199 {
        text.push_str(&format!(" fragment f{at} on Query{{{}}}", deep(&format!("...f{}", at + 1))));
    }
    text.push_str(" fragment f199 on Query{__typename}");
    assert!(matches!(refused(&config, &text), Refusal::TooLarge(_)));
    // Nesting that a person writes is fine.
    assert!(planned(&config, "{...{...{...f}}} fragment f on Query{__typename}", "{}").is_ok());
}

#[test]
fn a_document_that_does_not_fit_runs_nothing() {
    let config = Config::default();
    for text in [
        "{ordersOne(id:1){...a}} fragment a on OrdersOne{...a}",
        "{ordersOne(id:1){id}} fragment a on OrdersOne{id}",
        "{ordersOne(id:1){missing}}",
        "{ordersOne{id}}",
        "{ordersOne(id:1, other:2){id}}",
        "{ordersOne(id:1){id{x}}}",
        "{a:ordersOne(id:1){id} a:ordersOne(id:2){id}}",
        "query($x: Long!){ordersOne(id:$x){id}}",
        "query($x: Int){ordersRecent{id}}",
        "{ordersOne(id:\"one\"){id} }",
        "subscription{ordersRecent{id}}",
        "{ordersOne(id:1){id @deprecated}}",
    ] {
        assert!(matches!(refused(&config, text), Refusal::Invalid(_)), "{text}");
    }
}

#[test]
fn arguments_become_the_input_of_the_route_without_loss() {
    let config = Config::default();
    let text = "query($id: Long!, $price: Decimal){ordersOne(id:$id, price:$price){id}}";
    let plan = planned(&config, text, r#"{"id": "9007199254740993", "price": "0.10"}"#).expect("a plan");
    assert_eq!(plan.roots[0].args, r#"{"id":9007199254740993,"price":"0.10"}"#);
    // Left out is not null.
    let plan = planned(&config, text, r#"{"id": 1}"#).expect("a plan");
    assert_eq!(plan.roots[0].args, r#"{"id":1}"#);
    // A float would lose digits, so a decimal is a text.
    assert!(planned(&config, text, r#"{"id": 1, "price": 0.1}"#).is_err());
    assert!(planned(&config, text, r#"{"id": 1.5}"#).is_err());
}

#[test]
fn a_parsed_document_keeps_no_value_of_a_caller() {
    let config = Config::default();
    let schema = shop();
    let document = lang::parse("query($id: Long!){ordersOne(id:$id){id}}", 100).expect("a document");
    let args = |variables: &str| {
        let given = serde_json::from_str(variables).expect("variables");
        plan::plan(&schema, &config, &document, None, &given).expect("a plan").roots[0].args.clone()
    };
    assert_eq!(args(r#"{"id":1}"#), r#"{"id":1}"#);
    assert_eq!(args(r#"{"id":2}"#), r#"{"id":2}"#);
}

#[test]
fn skip_and_include_hide_and_equal_fields_merge() {
    let config = Config::default();
    let text = "query($no: Boolean!){ordersOne(id:1){id @skip(if:$no) total ...t} x:ordersOne(id:2) @include(if:false){id}} \
                fragment t on OrdersOne{total note}";
    let plan = planned(&config, text, r#"{"no": true}"#).expect("a plan");
    assert_eq!(plan.kind, OperationKind::Query);
    let live: Vec<&str> = plan.roots[0].children.iter().filter(|one| one.live).map(|one| one.key.as_str()).collect();
    assert_eq!(live, ["total", "note"]);
    assert!(!plan.roots[1].live);
}

#[test]
fn introspection_answers_only_in_dev_or_by_the_setting() {
    let text = "{__schema{queryType{name}}}";
    assert!(refused(&Config::default(), text) == Refusal::Invalid("introspection is off".into()));
    let dev = Config { flavor: "dev".into(), ..Config::default() };
    assert!(planned(&dev, text, "{}").is_ok());
    let off = Config { introspection: Some(false), ..dev };
    assert!(planned(&off, text, "{}").is_err());
}

#[test]
fn a_property_never_takes_the_type_name_of_another_route() {
    let lines = r#"{"type":"object","properties":{"lines":{"type":"object","properties":{"a":{"type":"string"}}}}}"#;
    let routes = [route(0, "Orders.one", "GET", NONE, Some(lines)), route(1, "Orders.one_lines", "GET", NONE, Some(lines))];
    assert!(schema::build(&routes).is_ok());
}

#[test]
fn a_variable_used_many_times_cannot_fill_the_memory() {
    let config = Config { max_document: 1024, ..Config::default() };
    let fields: String = (0..10).map(|at| format!("a{at}:ordersOne(id:1, price:$p){{id}} ")).collect();
    let text = format!("query($p: Decimal){{{fields}}}");
    let variables = format!(r#"{{"p":"{}"}}"#, "9".repeat(1000));
    assert!(matches!(planned(&config, &text, &variables), Err(Refusal::TooLarge(_))));
}

#[test]
fn no_refusal_suggests_a_name() {
    let Refusal::Invalid(why) = refused(&Config::default(), "{ordersOn(id:1){id}}") else { panic!("invalid") };
    assert!(!why.contains("ordersOne") && !why.to_lowercase().contains("did you mean"), "{why}");
}

fn live() -> Schema {
    let id = r#"{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}"#;
    let mut ticks = route(1, "Orders.changes", "GET", id, Some(ORDER));
    ticks.stream = true;
    let mut raw = route(2, "Orders.raw", "GET", NONE, None);
    raw.stream = true;
    schema::build(&[route(0, "Orders.one", "GET", id, Some(ORDER)), ticks, raw]).expect("a schema").0
}

fn subscribed(text: &str) -> Result<Plan, Refusal> {
    let config = Config::default();
    let document = lang::parse(text, config.max_tokens)?;
    plan::plan(&live(), &config, &document, None, &HashMap::new())
}

#[test]
fn a_stream_route_is_a_field_of_subscription() {
    let text = sdl::write(&live());
    // The item of the engine's schema, or any JSON without one.
    assert!(text.contains("type Subscription {"), "{text}");
    assert!(text.contains("ordersChanges(id: Long!): OrdersChanges"), "{text}");
    assert!(text.contains("ordersRaw: JSON"), "{text}");
    assert!(!sdl::write(&shop()).contains("Subscription"));
    let plan = subscribed("subscription{ordersChanges(id:1){id total}}").expect("a plan");
    assert_eq!(plan.kind, OperationKind::Subscription);
    assert_eq!(plan.roots[0].args, r#"{"id":1}"#);
}

#[test]
fn a_subscription_has_one_field_of_a_route() {
    for text in [
        "subscription{a:ordersChanges(id:1){id} b:ordersChanges(id:2){id}}",
        "subscription{ordersChanges(id:1){id} ordersRaw}",
        "subscription{__typename}",
        "subscription{ordersRaw @skip(if:true)}",
        "subscription{ordersOne(id:1){id}}",
        "{ordersRaw}",
    ] {
        assert!(matches!(subscribed(text), Err(Refusal::Invalid(_))), "{text}");
    }
}
