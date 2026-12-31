//! One delivery job.

use v2_db_use::Time;

use crate::deliver::{PAUSES, Running, Sending, belongs};
use crate::net::{Https, Lost, Net, Post};
use crate::repo::{Delivery, Endpoint};
use crate::seal::Sealer;
use crate::sign;
use crate::tests::fake::{Fake, FakeNet, KEY, NOW, sealer};

const NEW_KEY: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

const SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
const OLD: &str = "whsec_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn fake() -> Fake {
    let seal = |secret| sealer().seal(secret, &belongs("acme", "e1")).unwrap();
    let fake = Fake::default();
    *fake.delivery.borrow_mut() = Some(Delivery {
        id: "d1".into(),
        endpoint: "e1".into(),
        event: "msg1".into(),
        tries: 0,
        waiting: true,
        made: NOW,
    });
    *fake.endpoint.borrow_mut() = Some(Endpoint {
        id: "e1".into(),
        url: "https://hooks.example.com/".into(),
        events: String::new(),
        secret: seal(SECRET),
        old_secret: Some(seal(OLD)),
        old_until: Some(Time(NOW.0 + 1_000_000)),
        active: true,
        failures: 0,
        paused_until: None,
        last_error: String::new(),
    });
    fake
}

async fn run(fake: &Fake, net: &FakeNet, tenant: &str, tries: i64) -> Result<(), v2_sdk::Error> {
    let (sealer, running) = (sealer(), Running::default());
    let sending = Sending { repo: fake, net, sealer: &sealer, running: &running, per_endpoint: 1 };
    sending.one(tenant, "d1", tries, NOW).await
}

#[tokio::test]
async fn while_a_secret_is_changed_both_sign() {
    let (fake, net) = (fake(), FakeNet::default());
    run(&fake, &net, "acme", 0).await.unwrap();
    let sent = net.sent.borrow();
    let (id, stamp, signature, body) = &sent[0];
    for secret in [SECRET, OLD] {
        let key = [sign::key_of(secret).unwrap()];
        // One of the `v1` values is the one of this secret.
        let alone = sign::header(&key, id, *stamp, body.as_bytes());
        assert!(signature.split(' ').any(|value| value == alone));
    }
}

/// `previous_data` is the key that `sealer()` has, and `data` a new one.
fn changed() -> Sealer {
    Sealer::new(NEW_KEY, KEY).unwrap()
}

#[tokio::test]
async fn a_secret_that_is_used_moves_to_the_new_key() {
    let (fake, net) = (fake(), FakeNet::default());
    let (sealer, running) = (changed(), Running::default());
    let sending = Sending { repo: &fake, net: &net, sealer: &sealer, running: &running, per_endpoint: 1 };
    sending.one("acme", "d1", 0, NOW).await.unwrap();
    let endpoint = fake.endpoint.borrow().clone().unwrap();
    let alone = Sealer::new(NEW_KEY, "").unwrap();
    assert!(alone.open(&endpoint.secret, &belongs("acme", "e1")).is_ok());
    assert!(alone.open(endpoint.old_secret.as_deref().unwrap(), &belongs("acme", "e1")).is_ok());
}

#[tokio::test]
async fn a_crash_between_send_and_record_sends_again_with_the_same_id() {
    let (fake, net) = (fake(), FakeNet::default());
    fake.crash.set(true);
    assert!(run(&fake, &net, "acme", 0).await.is_err());
    run(&fake, &net, "acme", 0).await.unwrap();
    // Recorded now: the job that runs once more sends nothing.
    run(&fake, &net, "acme", 0).await.unwrap();
    let sent = net.sent.borrow();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, sent[1].0);
}

#[tokio::test]
async fn a_redirect_and_a_refused_address_are_failures() {
    let (fake, net) = (fake(), FakeNet::default());
    net.answers.borrow_mut().extend([Ok(302), Err(Lost::Why("the address is private"))]);
    run(&fake, &net, "acme", 0).await.unwrap();
    run(&fake, &net, "acme", 1).await.unwrap();
    let failures = fake.failures.borrow();
    assert_eq!((failures[0].0, failures[1].0), (302, 0));
    assert!(failures[0].1.contains("redirect"));
    assert!(failures[1].2.is_some_and(|next| next >= PAUSES[1]));
    assert_eq!(net.sent.borrow().len(), 2);
}

#[tokio::test]
async fn the_last_try_is_dead_and_410_switches_off() {
    let (last, gone, net) = (fake(), fake(), FakeNet::default());
    last.delivery.borrow_mut().as_mut().unwrap().tries = PAUSES.len() as i64;
    net.answers.borrow_mut().extend([Ok(500), Ok(410)]);
    run(&last, &net, "acme", PAUSES.len() as i64).await.unwrap();
    run(&gone, &net, "acme", 0).await.unwrap();
    assert_eq!(last.failures.borrow()[0].2, None);
    assert_eq!((gone.failures.borrow()[0].2, gone.failures.borrow()[0].3), (None, true));
}

#[tokio::test]
async fn another_tenant_a_pause_and_an_old_job_send_nothing() {
    let (fake, net) = (fake(), FakeNet::default());
    run(&fake, &net, "other", 0).await.unwrap();
    run(&fake, &net, "acme", 3).await.unwrap();
    fake.endpoint.borrow_mut().as_mut().unwrap().paused_until = Some(Time(NOW.0 + 60_000_000));
    run(&fake, &net, "acme", 0).await.unwrap();
    assert!(net.sent.borrow().is_empty());
    assert_eq!(*fake.jobs.borrow(), [(61, 0)]);
    *fake.endpoint.borrow_mut() = None;
    run(&fake, &net, "acme", 0).await.unwrap();
    assert_eq!(fake.dropped.borrow().len(), 1);
}

#[tokio::test]
async fn a_busy_client_postpones_and_counts_nothing() {
    let (fake, net) = (fake(), FakeNet::default());
    net.answers.borrow_mut().push_back(Err(Lost::Busy));
    run(&fake, &net, "acme", 0).await.unwrap();
    assert_eq!(*fake.jobs.borrow(), [(10, 0)]);
    assert!(fake.failures.borrow().is_empty());
}

/// The real client: a name that resolves to a loopback address is refused after
/// the lookup, before a connection.
#[tokio::test]
async fn the_client_refuses_a_private_address_after_the_lookup() {
    let net = Https::new(2, 1).unwrap();
    let post = Post { url: "https://localhost/", id: "i", timestamp: 0, signature: "v1,x", body: "{}" };
    let refused = Lost::Why("the address is private, loopback or link-local, and is refused");
    assert_eq!(net.post(post).await, Err(refused));
}
