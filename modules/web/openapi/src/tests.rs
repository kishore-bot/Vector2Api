use serde_json::{Value, json};
use v2_sdk::{Reply, Val};

use crate::command::{Kind, wanted};
use crate::route::{self, Route};
use crate::security::Auth;
use crate::settings::Config;
use crate::{bruno, docstring, document, page, postman, schema, service};

fn config(pairs: &[(&str, Val)]) -> Result<Config, v2_sdk::Error> {
    Config::from_pairs(pairs.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect())
}

fn row(name: &str, method: &str, path: &str, allow: Option<&str>, about: &str, input: &Value) -> Val {
    Val::list([
        Val::Int(0),
        Val::from(name),
        Val::from(method),
        Val::from(path),
        Val::Bool(method == "GET"),
        Val::Bool(false),
        Val::Bool(allow.is_none()),
        allow.map_or(Val::Null, Val::from),
        Val::from(about),
        Val::from(input.to_string()),
        Val::from(json!({"type": "object", "properties": {}, "default": "hunter2"}).to_string()),
    ])
}

fn no_auth() -> Auth {
    Auth::read(&Value::Null)
}

/// The input has defaults that are secrets, which the engine does not send today.
fn routes() -> Vec<Route> {
    let input = json!({"$schema": "x", "type": "object", "required": ["id", "order"], "properties": {
        "id": {"type": "integer", "default": "hunter2"},
        "full": {"type": "boolean", "default": "hunter2"},
        "order": {"type": "object", "required": ["password"], "properties": {
            "password": {"type": "string", "default": "hunter2", "examples": ["hunter2"]},
            "default": {"type": "string"}}}}});
    let about = "Changes an order.\n\nMore words.\n\nExample request:\n    {\"password\": \"hunter2\"}\n";
    let rows = Val::list([row("Orders.change", "POST", "/orders/{id}", Some("orders:write"), about, &input)]);
    route::read(&rows).expect("rows")
}

#[test]
fn only_dev_serves_unless_the_setting_says_so() {
    let flavor = |name: &str| ("flavor", Val::from(name));
    assert!(config(&[flavor("dev")]).expect("dev").serve);
    for closed in ["uat", "release"] {
        assert!(!config(&[flavor(closed)]).expect(closed).serve, "{closed}");
        assert!(config(&[flavor(closed), ("serve", Val::Bool(true))]).expect("set").serve, "{closed}");
    }
    assert!(!config(&[flavor("dev"), ("serve", Val::Bool(false))]).expect("off").serve);
    assert!(config(&[("nope", Val::Int(1))]).is_err());
    assert!(config(&[("server", Val::from("ftp://x"))]).is_err());
}

#[test]
fn parameters_go_to_path_query_and_body() {
    let routes = routes();
    let route = &routes[0];
    assert_eq!(route.in_path[0].0, "id");
    assert_eq!((&*route.sent[0].place, &*route.sent[0].name), ("query", "full"));
    assert!(!route.sent[0].required);
    assert!(route.body.as_ref().is_some_and(|body| body["properties"]["default"].is_object()));
}

#[test]
fn the_document_names_permission_errors_and_examples() {
    let made = document::make(&config(&[]).expect("config"), &routes(), &no_auth());
    assert_eq!(made["openapi"], "3.2.1");
    let operation = &made["paths"]["/orders/{id}"]["post"];
    assert_eq!(operation["operationId"], "Orders.change");
    assert_eq!(operation["security"][0]["bearer"][0], "orders:write");
    assert_eq!(operation["summary"], "Changes an order.");
    assert!(operation["responses"]["403"].is_object());
    assert!(made["components"]["schemas"]["Orders.change.Body"].is_object());
}

#[test]
fn a_route_with_once_shows_the_key_and_its_refusal() {
    let empty = json!({"type": "object", "properties": {}, "required": []});
    let Val::List(mut fields) = row("A.b", "POST", "/b", Some("b:write"), "", &empty) else { panic!("a row") };
    fields.push(Val::Bool(true));
    let routes = route::read(&Val::list([Val::list(fields)])).expect("rows");
    let made = document::make(&config(&[]).expect("config"), &routes, &no_auth());
    let operation = &made["paths"]["/b"]["post"];
    assert_eq!(operation["parameters"][0]["name"], "Idempotency-Key");
    assert_eq!(operation["parameters"][0]["in"], "header");
    assert!(operation["responses"]["422"].is_object() && operation["responses"]["400"].is_object());
}

#[test]
fn a_secret_value_reaches_no_file() {
    let (config, routes) = (config(&[]).expect("config"), routes());
    let mut all = document::make(&config, &routes, &no_auth()).to_string();
    all.push_str(&postman::make(&config, &routes).to_string());
    all.extend(bruno::make(&config, &routes).into_iter().map(|(_, text)| text));
    all.push_str(page::html());
    assert!(!all.contains("hunter2"), "{all}");
    assert!(all.contains("<secret>"));
}

#[test]
fn an_example_that_is_no_json_is_left_out() {
    let doc = docstring::read("A.\n\nExample:\n    token=abc\nAfter.");
    assert!(doc.response.is_none());
    assert_eq!(doc.description, "After.");
    assert_eq!(schema::sample(&json!({"type": "object", "required": ["a"], "properties":
        {"a": {"type": "integer", "minimum": 3}}})), json!({"a": 3}));
}

#[test]
fn two_routes_with_one_name_keep_two_ids() {
    let empty = json!({"type": "object", "properties": {}, "required": []});
    let rows = Val::list([row("A.b", "GET", "/y", None, "", &empty), row("A.b", "GET", "/x", None, "", &empty)]);
    let routes = route::read(&rows).expect("rows");
    assert_eq!([&*routes[0].id, &*routes[1].id], ["A.b", "A.b_2"]);
    assert_eq!(routes[0].path, "/x");
}

#[test]
fn the_page_runs_only_its_own_script_and_loads_nothing_else() {
    let policy = page::policy();
    assert!(policy.starts_with("default-src 'none'; script-src 'sha256-"));
    assert!(!policy.contains("unsafe"));
    let html = page::html();
    assert!(!html.contains("innerHTML") && !html.contains("src=") && !html.contains(" style="));
    // One script and one style, the ones of the hashes, and nothing is kept.
    assert_eq!((html.matches("<script").count(), html.matches("<style").count()), (1, 1));
    for never in ["localStorage", "sessionStorage", "indexedDB", "document.cookie", "console."] {
        assert!(!html.contains(never), "{never}");
    }
    for part in ["const load = async", "const tryIt", "const signIn", "<dialog"] {
        assert!(html.contains(part), "{part}");
    }
    let Reply::Value(Val::List(off)) = service::page_reply(false) else { panic!("a list") };
    assert_eq!(off[0], Val::Int(404));
}

#[test]
fn the_words_of_the_command() {
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let found = wanted(&words("export --openapi a.json --bruno=b --asyncapi events.json")).expect("words");
    assert_eq!(found, [(Kind::OpenApi, "a.json".into()), (Kind::Bruno, "b".into()), (Kind::AsyncApi, "events.json".into())]);
    for wrong in ["export", "export --postman", "export --postman --bruno", "show", "export --x y"] {
        assert!(wanted(&words(wrong)).is_err(), "{wrong}");
    }
}

fn facts(login: &Value) -> Auth {
    Auth::read(&json!({"cookie": "__Host-access", "modules": [{"name": "login", "sections": [login]}]}))
}

#[test]
fn each_way_to_sign_in_is_a_scheme_of_its_own() {
    let names = |auth: &Auth| auth.schemes().keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(&no_auth()), ["bearer"]);
    assert_eq!(names(&facts(&json!({}))), ["bearer"]);
    let all = facts(&json!({"cookie": true, "api_keys": true, "dpop": "optional"}));
    assert_eq!(names(&all), ["apiKey", "bearer", "cookie", "dpop"]);
    assert_eq!(all.schemes()["cookie"]["name"], "__Host-access");
    assert_eq!(all.needs(Some("orders:write"))[3], json!({"cookie": ["orders:write"]}));
    assert_eq!(all.login["password"]["cookie"], true);
    // With DPoP required a plain bearer token of the login is refused.
    assert_eq!(names(&facts(&json!({"dpop": "required"}))), ["dpop"]);
}

#[test]
fn a_provider_is_a_way_in_by_its_audience_and_its_login() {
    let read = |section: Value| {
        let facts = json!({"cookie": "__Host-access", "modules": [{"name": "oidc", "sections": [section]}]});
        let auth = Auth::read(&facts);
        (auth.schemes(), auth.login)
    };
    let issuer = "https://id.example.com/";
    let (api, login) = read(json!({"entry": "", "issuer": issuer, "audience": "shop"}));
    assert_eq!(api["oidc"]["openIdConnectUrl"], "https://id.example.com/.well-known/openid-configuration");
    assert!(api.len() == 1 && login == json!({}));
    let (web, login) = read(json!({"entry": "google", "issuer": issuer, "client_id": "web"}));
    assert_eq!(web.keys().collect::<Vec<_>>(), ["cookie"]);
    assert_eq!(login["oidc"], json!(["google"]));
    let (both, _) = read(json!({"entry": "", "issuer": issuer, "audience": ["a", "b"], "client_id": "web"}));
    assert_eq!(both.keys().collect::<Vec<_>>(), ["cookie", "oidc"]);
    let (bound, _) = read(json!({"entry": "", "issuer": issuer, "audience": "shop", "dpop": "required"}));
    assert_eq!(bound.keys().collect::<Vec<_>>(), ["dpop"]);
}

#[test]
fn units_give_the_tags_and_outgoing_classes_the_webhooks() {
    let empty = json!({"type": "object", "properties": {}, "required": []});
    let routed = |number: i64, name: &str, page: Value| {
        let Val::List(mut fields) = row(name, "POST", "/a", Some("a:write"), "", &empty) else { panic!("a row") };
        fields[0] = Val::Int(number);
        fields[3] = Val::from(format!("/{name}"));
        fields.extend([Val::Bool(false), Val::Null, Val::from("{}"), Val::from(page.to_string())]);
        Val::list(fields)
    };
    let paid = json!({"name": "order.paid", "about": "An order is paid.",
        "schema": {"type": "object", "properties": {"order": {"type": "integer"}}}});
    let rows = Val::list([
        routed(1, "A.b", json!({"tag": "Later", "about": "Second."})),
        routed(0, "Z.b", json!({"tag": "First", "about": "", "fresh": 300, "webhooks": [paid]})),
    ]);
    let routes = route::read(&rows).expect("rows");
    let made = document::make(&config(&[]).expect("config"), &routes, &no_auth());
    assert_eq!(made["tags"], json!([{"name": "First"}, {"name": "Later", "description": "Second."}]));
    assert_eq!(made["paths"]["/Z.b"]["post"]["x-fresh"], 300);
    let call = &made["webhooks"]["order.paid"]["post"];
    assert_eq!(call["summary"], "An order is paid.");
    assert_eq!(call["requestBody"]["content"]["application/json"]["schema"]["properties"]["type"]["const"], "order.paid");
    assert!(made["components"]["schemas"]["Event.order.paid"]["properties"]["order"].is_object());
}
