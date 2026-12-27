//! What stops the start, and the settings of the senders.

use serde_json::json;
use v2_sdk::Val;

use crate::incoming::declare::read;
use crate::incoming::plan::Plan;
use crate::settings::HookSettings;

fn pair(key: &str, value: Val) -> Val {
    Val::list([Val::from(key), value])
}

/// One item of `engine.works/1`, with the options of `@webhook("/stripe", sender=Stripe)`.
fn work(changed: &[(&str, Val)], parameters: &[(&str, &str)]) -> Val {
    let mut options = vec![
        ("path", Val::from("/stripe")),
        ("sender", Val::from("stripe")),
        ("scheme", Val::from("stripe")),
        ("signature_header", Val::from("")),
        ("timestamp_header", Val::from("")),
        ("prefix", Val::from("")),
        ("encoding", Val::from("hex")),
        ("id_field", Val::from("id")),
        ("kind_field", Val::from("type")),
        ("kinds", Val::list([])),
        ("delivery", Val::from("delivery")),
        ("rate", Val::from("1200/minute")),
    ];
    for (key, value) in changed {
        options.iter_mut().find(|(name, _)| name == key).expect("an option").1 = value.clone();
    }
    let properties: serde_json::Map<_, _> =
        parameters.iter().map(|(name, kind)| ((*name).to_owned(), json!({"type": kind}))).collect();
    let schema = json!({"type": "object", "properties": properties}).to_string();
    let options = Val::list(options.into_iter().map(|(key, value)| pair(key, value)));
    Val::list([Val::Int(0), Val::from("Billing.paid"), options, Val::Text(schema), Val::from(""), Val::Bool(false)])
}

const GOOD: [(&str, &str); 2] = [("event", "object"), ("delivery", "object")];

fn settings(sender: Option<&[(&str, &str)]>) -> HookSettings {
    named("stripe", sender.map(|given| given.iter().map(|(key, value)| pair(key, Val::from(*value))).collect()))
}

fn named(name: &str, sender: Option<Vec<Val>>) -> HookSettings {
    let mut pairs = vec![("flavor".to_owned(), Val::from("prod"))];
    if let Some(sender) = sender {
        pairs.push((name.to_owned(), Val::from("kind = \"webhooks\"")));
        pairs.push(("entries".to_owned(), Val::list([pair(name, Val::list(sender))])));
    }
    HookSettings::from_pairs(pairs).unwrap()
}

fn refusal(works: Vec<Val>, sender: Option<&[(&str, &str)]>) -> String {
    let made = read(Val::list(works)).and_then(|declared| Plan::build(declared, &settings(sender)));
    made.err().expect("refused")
}

#[test]
fn every_mistake_stops_the_start_and_says_what_to_change() {
    let secret: &[(&str, &str)] = &[("secret", "0123456789abcdef")];
    let missing = refusal(vec![work(&[], &GOOD)], None);
    assert!(missing.contains("vector2 secrets set webhooks.stripe.secret --flavor prod"), "{missing}");
    let short = refusal(vec![work(&[], &GOOD)], Some(&[("secret", "short-secret")]));
    assert!(short.contains("shorter than 16 bytes") && !short.contains("short-secret"), "{short}");
    assert!(refusal(vec![work(&[], &GOOD), work(&[], &GOOD)], Some(secret)).contains("two methods"));
    let more = [("event", "object"), ("delivery", "object"), ("more", "string")];
    assert!(refusal(vec![work(&[], &more)], Some(secret)).contains("nothing else"));
    assert!(refusal(vec![work(&[], &[("delivery", "object")])], Some(secret)).contains("nothing else"));
    let text = [("event", "string"), ("delivery", "object")];
    assert!(refusal(vec![work(&[], &text)], Some(secret)).contains("dataclass"));
    let Val::List(mut asks) = work(&[], &GOOD) else { panic!("a list") };
    asks[5] = Val::Bool(true);
    assert!(refusal(vec![Val::List(asks)], Some(secret)).contains("tenant"));
    let path = work(&[("path", Val::from("/a/{id}"))], &GOOD);
    assert!(refusal(vec![path], Some(secret)).contains("path"));
    let header = work(&[("scheme", Val::from("hmac")), ("signature_header", Val::from("Authorization"))], &GOOD);
    assert!(refusal(vec![header], Some(secret)).contains("authorization"));
}

/// Else a call that somebody caught on one path would pass on the other.
#[test]
fn one_secret_opens_one_path_only() {
    let second = work(&[("path", Val::from("/other"))], &GOOD);
    let refused = refusal(vec![work(&[], &GOOD), second], Some(&[("secret", "0123456789abcdef")]));
    assert!(refused.contains("a sender of its own"), "{refused}");
    // A `Stored` sender has a secret for each row, not for each path.
    let stored = |path| {
        let named = [("path", Val::from(path)), ("sender", Val::from("stored")), ("scheme", Val::from("stored"))];
        work(&named, &GOOD)
    };
    let declared = read(Val::list([stored("/a"), stored("/b")])).unwrap();
    assert!(Plan::build(declared, &settings(None)).is_ok());
}

#[test]
fn a_stored_sender_has_limits_but_no_secret_of_the_app() {
    let stored = [("sender", Val::from("stored")), ("scheme", Val::from("stored"))];
    let plan = |given: Vec<Val>| {
        let declared = read(Val::list([work(&stored, &GOOD)])).unwrap();
        Plan::build(declared, &named("stored", Some(given)))
    };
    let made = plan(vec![pair("tolerance", Val::Int(60)), pair("max_bytes", Val::Int(2048))]).unwrap();
    let hook = made.get("/stripe").unwrap();
    assert_eq!((hook.tolerance, hook.max_body), (60, 2048));
    assert!(plan(vec![pair("secret", Val::from("0123456789abcdef"))]).is_err());
    assert!(plan(vec![pair("tenant", Val::from("acme"))]).is_err());
}

#[test]
fn a_good_webhook_is_planned() {
    let declared = read(Val::list([work(&[], &GOOD)])).unwrap();
    let plan = Plan::build(declared, &settings(Some(&[("secret", "0123456789abcdef")]))).unwrap();
    assert!(plan.get("/stripe").is_some());
}

#[test]
fn a_key_that_is_no_setting_and_no_sender_is_refused() {
    let pairs = vec![("gitlab".to_owned(), Val::from("x = 1"))];
    assert!(HookSettings::from_pairs(pairs).is_err());
}
