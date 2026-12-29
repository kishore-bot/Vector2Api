use serde_json::json;

use super::{App, caller, catalogue};
use crate::limits::Counter;
use crate::ops::{self, Agents, Outcome};
use crate::params::{self, Listing};
use crate::wire::{BAD_MEDIA, BUSY, FORBIDDEN, NO_PUSH, NO_TASK, NOT_CANCELABLE};

fn message(extra: serde_json::Value) -> params::Sent {
    let mut message = json!({"messageId": "m1", "role": "ROLE_USER", "parts": [{"text": "Where is it?"}]});
    for (key, value) in extra.as_object().expect("object") {
        message[key] = value.clone();
    }
    params::send(&json!({"message": message}).to_string()).expect("message")
}

#[tokio::test]
async fn a_task_of_another_user_or_tenant_does_not_exist() {
    let (app, skills) = (App::with("Help.ask", "waiting"), catalogue());
    for other in [caller("acme", "bob", &["help"]), caller("globex", "ann", &["help"])] {
        assert_eq!(ops::owned(&app, &skills, &other, "r1").await, Err(NO_TASK));
        assert_eq!(ops::cancel(&app, &skills, &other, "r1").await, Err(NO_TASK));
    }
    let listed = ops::list(&app, &skills, &caller("globex", "ann", &["help"]), Listing::default()).await;
    assert_eq!(listed.expect("list")["totalSize"], 0);
}

#[tokio::test]
async fn somebody_who_may_approve_does_not_see_the_task_of_another() {
    let (app, skills) = (App::with("Help.ask", "waiting"), catalogue());
    let approver = caller("acme", "boss", &["help", "approve"]);
    assert_eq!(ops::owned(&app, &skills, &approver, "r1").await, Err(NO_TASK));
    // `agents` was asked without any permission.
    let asked = app.asked.borrow();
    let v2_sdk::Val::List(fields) = &asked[0].1 else { panic!("no asker") };
    assert_eq!(fields[3], v2_sdk::Val::list([]));
}

#[tokio::test]
async fn a_run_of_an_agent_that_is_not_named_or_allowed_does_not_exist() {
    let skills = catalogue();
    let hidden = App::with("Secret.ask", "running");
    assert_eq!(ops::owned(&hidden, &skills, &caller("acme", "ann", &["help"]), "r1").await, Err(NO_TASK));
    let app = App::with("Help.ask", "running");
    assert_eq!(ops::owned(&app, &skills, &caller("acme", "ann", &[]), "r1").await, Err(NO_TASK));
    assert_eq!(ops::owned(&app, &skills, &caller("acme", "ann", &["help"]), "../r1").await, Err(NO_TASK));
}

#[tokio::test]
async fn a_message_runs_the_route_with_the_caller_and_never_approves() {
    let (app, skills) = (App::with("Help.ask", "waiting"), catalogue());
    let ann = caller("acme", "ann", &["help"]);
    let sent = ops::send(&app, &skills, &ann, message(json!({}))).await.expect("sent");
    assert!(matches!(sent, Outcome::Task(_)));
    assert_eq!(app.calls.borrow()[0], (0, 7, r#"{"body":{"question":"Where is it?"}}"#.to_owned()));
    // "yes" to a waiting task changes nothing.
    let yes = message(json!({"taskId": "r1", "parts": [{"text": "yes, do it"}]}));
    let answer = ops::send(&app, &skills, &ann, yes).await.expect("answer").json();
    assert_eq!(answer["task"]["status"]["state"], "TASK_STATE_INPUT_REQUIRED");
    // Only looking and going on: nothing that decides.
    assert!(app.asked.borrow().iter().all(|(service, _)| matches!(service, Agents::Get | Agents::Resume)));
    assert_eq!(app.calls.borrow().len(), 1);
}

#[tokio::test]
async fn a_message_to_an_answered_task_goes_on_and_one_to_an_ended_task_does_not() {
    let skills = catalogue();
    let ann = caller("acme", "ann", &["help"]);
    let app = App::with("Help.ask", "approved");
    let done = ops::send(&app, &skills, &ann, message(json!({"taskId": "r1"}))).await.expect("done").json();
    assert_eq!(done["task"]["status"]["state"], "TASK_STATE_COMPLETED");
    let ended = App::with("Help.ask", "done");
    let refused = ops::send(&ended, &skills, &ann, message(json!({"taskId": "r1"}))).await;
    assert_eq!(refused.err().map(|fault| fault.code), Some(-32004));
}

#[tokio::test]
async fn a_run_whose_worker_is_gone_goes_on_and_a_living_one_takes_no_message() {
    let skills = catalogue();
    let ann = caller("acme", "ann", &["help"]);
    let alive = App::with("Help.ask", "running");
    let refused = ops::send(&alive, &skills, &ann, message(json!({"taskId": "r1"}))).await;
    assert_eq!(refused.err().map(|fault| fault.code), Some(-32004));
    let mut dead = App::with("Help.ask", "running");
    dead.resumed = "done";
    let done = ops::send(&dead, &skills, &ann, message(json!({"taskId": "r1"}))).await.expect("done").json();
    assert_eq!(done["task"]["status"]["state"], "TASK_STATE_COMPLETED");
}

#[tokio::test]
async fn a_route_answers_with_a_message_and_needs_its_permission() {
    let mut app = App::with("Help.ask", "done");
    app.body = "\"shipped\"";
    let skills = catalogue();
    let data = |skill: &str| message(json!({"parts": [{"data": {"operation": skill, "arguments": {}}}]}));
    let ann = caller("acme", "ann", &[]);
    let answer = ops::send(&app, &skills, &ann, data("Orders.get")).await.expect("answer").json();
    assert_eq!(answer["message"]["parts"][0]["data"], "shipped");
    assert_eq!(ops::send(&app, &skills, &ann, data("Orders.cancel")).await.err(), Some(FORBIDDEN));
    let unknown = ops::send(&app, &skills, &ann, data("Secret.ask")).await.err();
    assert_eq!(unknown.map(|fault| fault.code), Some(-32602));
    assert_eq!(app.calls.borrow().len(), 1);
}

#[tokio::test]
async fn a_refusal_of_the_app_is_a_class() {
    let mut app = App::with("Help.ask", "done");
    app.status = 403;
    app.body = "secret reason";
    let skills = catalogue();
    let refused = ops::send(&app, &skills, &caller("acme", "ann", &["help"]), message(json!({}))).await;
    assert_eq!(refused.err(), Some(FORBIDDEN));
}

#[tokio::test]
async fn cancel_stops_a_running_task_and_no_ended_one() {
    let skills = catalogue();
    let ann = caller("acme", "ann", &["help"]);
    let running = App::with("Help.ask", "running");
    let task = ops::cancel(&running, &skills, &ann, "r1").await.expect("canceled");
    assert_eq!(task["status"]["state"], "TASK_STATE_CANCELED");
    let done = App::with("Help.ask", "done");
    assert_eq!(ops::cancel(&done, &skills, &ann, "r1").await, Err(NOT_CANCELABLE));
}

#[tokio::test]
async fn the_list_has_only_named_agents_and_pages() {
    let (app, skills) = (App::with("Help.ask", "waiting"), catalogue());
    let ann = caller("acme", "ann", &["help"]);
    let first = Listing { page_size: Some(1), ..Listing::default() };
    let page = ops::list(&app, &skills, &ann, first).await.expect("page");
    assert_eq!((&page["totalSize"], &page["nextPageToken"]), (&json!(2), &json!("r2")));
    assert!(page["tasks"][0].get("artifacts").is_none());
    let next = Listing { page_token: "r2".to_owned(), ..Listing::default() };
    let page = ops::list(&app, &skills, &ann, next).await.expect("page");
    assert_eq!((&page["tasks"][0]["id"], &page["nextPageToken"]), (&json!("r1"), &json!("")));
}

#[test]
fn params_are_checked() {
    let send = |parts: serde_json::Value| {
        params::send(&json!({"message": {"messageId": "m", "role": "ROLE_USER", "parts": parts}}).to_string())
    };
    assert_eq!(send(json!([{"url": "https://x.example/f"}])), Err(BAD_MEDIA));
    assert!(send(json!([])).is_err());
    assert!(send(json!([{"text": "a", "data": {}}])).is_err());
    assert!(send(json!(vec![json!({"text": "a"}); 17])).is_err());
    assert!(send(json!([{"text": "x".repeat(16 * 1024 + 1)}])).is_err());
    let push = json!({"message": {"messageId": "m", "role": "ROLE_USER", "parts": [{"text": "a"}]},
        "configuration": {"taskPushNotificationConfig": {"url": "http://10.0.0.1/"}}});
    assert_eq!(params::send(&push.to_string()), Err(NO_PUSH));
}

#[test]
fn a_user_has_a_limit_and_gets_the_place_back() {
    let counter = Counter::default();
    let first = counter.enter("acme", "ann", 1).expect("first");
    assert_eq!(counter.enter("acme", "ann", 1).err(), Some(BUSY));
    assert!(counter.enter("globex", "ann", 1).is_ok());
    drop(first);
    assert!(counter.enter("acme", "ann", 1).is_ok());
}

#[test]
fn a_message_for_a_task_is_refused_unless_the_app_allows_it() {
    let mut config = super::config(&["Help.ask"], &[], &[]).unwrap();
    let message = |more: &str| {
        let raw = format!(r#"{{"message":{{"messageId":"1","role":"ROLE_USER","parts":[{{"text":"go on"}}]{more}}}}}"#);
        crate::params::send(&raw).unwrap()
    };
    let (new, old) = (message(""), message(r#","taskId":"r1""#));
    assert!(config.takes(&new).is_ok() && config.takes(&old).is_err());
    config.resume = true;
    assert!(config.takes(&old).is_ok());
}
