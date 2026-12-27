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
    let mut pairs = vec![("flavor".to_owned(), Val::from("prod"))];
    if let Some(sender) = sender {
        let given = Val::list(sender.iter().map(|(key, value)| pair(key, Val::from(*value))));
        pairs.push(("stripe".to_owned(), Val::from("kind = \"webhooks\"")));
        pairs.push(("entries".to_owned(), Val::list([pair("stripe", given)])));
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
