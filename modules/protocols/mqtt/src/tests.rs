//! What must never be let in: no signature, a wrong one, another tenant.

use rumqttc::{Publish, PublishProperties, QoS};
use serde_json::json;
use v2_brokers::{Received, sign_parts};
use v2_sdk::Val;

use crate::declare::Declared;
use crate::intake::{self, ID, TIME};
use crate::link;
use crate::plan::{Method, Plan};
use crate::settings::MqttSettings;
use crate::topics;

const NOW: i64 = 1_800_000_000;

fn texts(items: &[&str]) -> Val {
    Val::list(items.iter().map(|&item| Val::from(item)))
}

fn settings() -> MqttSettings {
    let secret = Val::list([Val::from("secret"), Val::from("s".repeat(32).as_str())]);
    let tenant = Val::list([Val::from("tenant"), Val::from("acme")]);
    let entries = Val::list([Val::list([Val::from("meters"), Val::list([secret, tenant])])]);
    let pairs = vec![
        ("servers".to_owned(), texts(&["b:8883"])),
        ("tenants".to_owned(), texts(&["orders/acme/+=acme", "orders/beta/+=beta"])),
        ("entries".to_owned(), entries),
    ];
    MqttSettings::from_pairs(pairs).expect("good")
}

fn declared(filter: &str, sender: &str) -> Declared {
    Declared {
        number: 0,
        name: "Orders.paid".into(),
        filter: filter.into(),
        sender: sender.into(),
        message: "paid".into(),
        schema: json!({"type": "object", "properties": {"n": {"type": "integer"}}}),
        delivery: None,
        needs_caller: false,
    }
}

fn plan(filter: &str, sender: &str) -> Plan {
    Plan::build(vec![declared(filter, sender)], &settings()).expect("good")
}

fn message(topic: &str, user: Vec<(String, String)>) -> Received<Publish> {
    let properties = PublishProperties { user_properties: user, ..PublishProperties::default() };
    link::received(Publish::new(topic, QoS::AtLeastOnce, r#"{"n":1,"tenant":"other"}"#, Some(properties)))
}

fn signed(topic: &str, signed_for: &str, time: i64) -> Received<Publish> {
    let time = time.to_string();
    let parts = [signed_for.as_bytes(), b"1", time.as_bytes(), br#"{"n":1,"tenant":"other"}"#];
    let signature = sign_parts(&"s".repeat(32), &parts);
    let pairs = [(ID, "1".to_owned()), (TIME, time), ("v2-signature", signature), ("v2-tenant", "other".to_owned())];
    message(topic, pairs.map(|(name, value)| (name.to_owned(), value)).into())
}

fn tenant(method: &Method, message: &Received<Publish>) -> Result<String, &'static str> {
    intake::check(method, &settings().config.tenants, message, NOW).map(|checked| checked.tenant)
}

#[test]
fn a_signed_method_takes_only_its_own_signature_and_tenant() {
    let plan = plan("meters/+", "meters");
    let method = plan.method("meters/7").expect("matches");
    assert_eq!(tenant(method, &signed("meters/7", "meters/7", NOW)).as_deref(), Ok("acme"));
    assert!(tenant(method, &message("meters/7", Vec::new())).is_err());
    // Signed for another topic, so moved there by someone else.
    assert!(tenant(method, &signed("meters/8", "meters/7", NOW)).is_err());
    assert!(tenant(method, &signed("meters/7", "meters/7", NOW - 90_000)).is_err());
}

#[test]
fn a_public_method_takes_the_tenant_of_the_map_and_nothing_of_the_message() {
    let plan = plan("orders/+/paid", "");
    let method = plan.method("orders/acme/paid").expect("matches");
    let user = vec![("v2-tenant".to_owned(), "beta".to_owned())];
    assert_eq!(tenant(method, &message("orders/acme/paid", user)).as_deref(), Ok("acme"));
    // A level is compared whole.
    assert!(tenant(method, &message("orders/acme2/paid", Vec::new())).is_err());
}

fn metered(entry: &[(&str, Val)], needs_caller: bool) -> Result<Plan, String> {
    let entry = Val::list(entry.iter().map(|(key, value)| Val::list([Val::from(*key), value.clone()])));
    let pairs = vec![
        ("servers".to_owned(), texts(&["b:8883"])),
        ("entries".to_owned(), Val::list([Val::list([Val::from("meters"), entry])])),
    ];
    let settings = MqttSettings::from_pairs(pairs).expect("good");
    let method = Declared { needs_caller, ..declared("meters/+", "meters") };
    Plan::build(vec![method], &settings)
}

#[test]
fn only_the_secrets_of_the_sender_count_and_its_map_names_the_tenant() {
    let new = Val::from("n".repeat(32).as_str());
    let old = Val::from("s".repeat(32).as_str());
    let tenants = texts(&["meters/7=beta"]);
    let sent = |topic: &str| signed(topic, topic, NOW);

    let other = metered(&[("secret", new.clone()), ("tenant", Val::from("acme"))], false).expect("good");
    assert!(tenant(other.method("meters/7").expect("matches"), &sent("meters/7")).is_err());

    let both = [("secret", new), ("old_secret", old), ("tenants", tenants)];
    let plan = metered(&both, false).expect("good");
    let method = plan.method("meters/7").expect("matches");
    assert_eq!(tenant(method, &sent("meters/7")).as_deref(), Ok("beta"));
    assert!(tenant(method, &sent("meters/8")).is_err());
}

#[test]
fn a_method_that_needs_a_caller_does_not_start_without_a_tenant() {
    let entry = [("secret", Val::from("s".repeat(32).as_str())), ("tenant", Val::from(""))];
    assert!(metered(&entry, false).is_ok());
    assert!(metered(&entry, true).is_err());
}

#[test]
fn filters_that_can_get_one_topic_are_refused() {
    let both = vec![declared("orders/+/paid", ""), declared("orders/acme/#", "")];
    assert!(Plan::build(both, &settings()).is_err());
    assert!(topics::matches("a/#", "a") && !topics::matches("#", "$SYS/x"));
    assert!(topics::overlap("a/+/c", "a/b/+") && !topics::overlap("a/b", "a/c"));
    assert!(!topics::valid_filter("a/#/b") && !topics::valid_filter("a/b*+"));
}

/// A broker on this computer that answers CONNECT and then sends `bytes`.
async fn linked(bytes: Vec<u8>) -> (link::MqttLink, tokio::task::JoinHandle<()>, usize) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bound");
    let server = listener.local_addr().expect("address").to_string();
    let broker = tokio::spawn(async move {
        let (mut wire, _) = listener.accept().await.expect("accepted");
        let mut connect = [0; 512];
        assert!(wire.read(&mut connect).await.expect("read") > 0);
        wire.write_all(&[0x20, 0x03, 0x00, 0x00, 0x00]).await.expect("sent");
        // The client may leave before all of it is there.
        wire.write_all(&bytes).await.ok();
        wire.read_to_end(&mut Vec::new()).await.ok();
    });
    let pairs = vec![("servers".to_owned(), texts(&[&server])), ("tls".to_owned(), Val::Bool(false))];
    let config = MqttSettings::from_pairs(pairs).expect("good").config;
    let link = crate::connect::connect(&config).await.expect("connected");
    (link, broker, config.max_open)
}

/// One PUBLISH of MQTT 5 with a short topic; `id` makes it QoS 1.
fn publish(topic: &[u8], id: Option<u16>) -> Vec<u8> {
    let mut rest = vec![0, topic.len() as u8];
    rest.extend_from_slice(topic);
    rest.extend(id.map(u16::to_be_bytes).into_iter().flatten());
    rest.extend_from_slice(&[0, b'{', b'}']);
    let mut packet = vec![if id.is_some() { 0x32 } else { 0x30 }, rest.len() as u8];
    packet.extend(rest);
    packet
}

/// All that the link holds, and whether it ended.
async fn drained(link: &link::MqttLink) -> (Vec<Received<Publish>>, bool) {
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let mut all = Vec::new();
    loop {
        match v2_brokers::Link::receive(link, 7).await {
            Ok(found) if found.is_empty() => return (all, false),
            Ok(found) => all.extend(found),
            Err(_) => return (all, true),
        }
    }
}

/// A broker that says a packet of 256 MB follows: the connection ends at the head,
/// before anything is held for it.
#[tokio::test]
async fn a_packet_over_the_limit_ends_the_connection_at_its_head() {
    // PUBLISH with the largest length that MQTT can say, and nothing behind it.
    let (link, broker, _) = linked(vec![0x30, 0xff, 0xff, 0xff, 0x7f]).await;
    let ended = async { while v2_brokers::Link::receive(&link, 1).await.is_ok() {} };
    tokio::time::timeout(std::time::Duration::from_secs(5), ended).await.expect("the connection ends");
    broker.abort();
}

/// Nobody takes the messages: without acknowledgement only so many wait and the
/// rest is dropped; with one, a broker that sends more than it may is left.
#[tokio::test]
async fn a_flood_holds_no_more_than_the_queue() {
    let (link, broker, open) = linked(publish(b"a/b", None).repeat(20_000)).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    // All at once: between two takes the rest of the flood would fill the queue again.
    let held = v2_brokers::Link::receive(&link, usize::MAX).await.expect("still connected");
    assert!(!held.is_empty() && held.len() <= open * 2 + 16, "{}", held.len());
    assert!(v2_brokers::Link::receive(&link, 1).await.is_ok(), "the connection stays");
    broker.abort();

    let many = (1..=2_000).flat_map(|id| publish(b"a/b", Some(id))).collect();
    let (link, broker, open) = linked(many).await;
    let (held, ended) = drained(&link).await;
    assert!(ended && held.len() <= open * 2 + 16, "{ended} {}", held.len());
    broker.abort();
}

#[tokio::test]
async fn a_topic_that_is_no_text_or_that_nobody_takes_reaches_no_method() {
    let mut sent = publish(&[b'm', 0xff, b'/', b'7'], None);
    sent.extend(publish(b"elsewhere/7", None));
    let (link, broker, _) = linked(sent).await;
    let (held, _) = drained(&link).await;
    let plan = plan("meters/+", "meters");
    // A topic that is no text either ends the connection or names no method.
    assert!(held.iter().all(|message| plan.method(&message.source).is_none()), "{}", held.len());
    broker.abort();
}

#[test]
fn a_wrong_signature_is_refused_before_the_json_is_read() {
    let plan = plan("meters/+", "meters");
    let method = plan.method("meters/7").expect("matches");
    let mut bad = signed("meters/7", "meters/7", NOW);
    bad.body = b"{not json".to_vec();
    assert_eq!(tenant(method, &bad), Err("the signature is wrong"));
}

/// Messages without acknowledgement leave room for those with one, which the
/// broker may send up to its limit.
#[tokio::test]
async fn a_flood_without_acknowledgement_does_not_cut_the_link_for_one_with() {
    let mut sent = publish(b"a/b", None).repeat(2_000);
    sent.extend(publish(b"a/b", Some(1)));
    let (link, broker, open) = linked(sent).await;
    let (held, ended) = drained(&link).await;
    assert!(!ended && held.len() <= open * 2 + 16, "{ended} {}", held.len());
    assert_eq!(held.iter().filter(|one| one.token.qos == QoS::AtLeastOnce).count(), 1);
    broker.abort();
}
