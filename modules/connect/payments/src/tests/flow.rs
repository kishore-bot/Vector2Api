//! Nothing is paid or run twice, in every state that a crash can leave.

use crate::call::{Rules, pay};
use crate::flow::Reply;
use crate::ap2;
use crate::payment;
use crate::repo::{State, Stored};
use crate::request::Request;
use crate::tests::fake::*;
use crate::work::{Caller, Method};
use crate::wire;

/// What a careful client sends with each try.
const KEY: &str = "0123456789abcdef";

struct World {
    ledger: Fake,
    net: FakeNet,
    method: Method1,
}

impl World {
    fn new() -> Self {
        Self { ledger: Fake::default(), net: FakeNet::default(), method: Method1::default() }
    }

    async fn call(&self, signature: Option<String>, body: &str) -> Reply {
        let settings = settings();
        let rules = Rules { settings: &settings, mandates: None };
        let key = Some(KEY.to_owned());
        let request = Request { call: "A.make".into(), signature, key, body: body.into(), ..Request::default() };
        pay(&rules, &self.ledger, &self.net, &self.method, &method(), &request, &|_| {}).await
    }

    fn state(&self) -> State {
        self.ledger.rows.borrow().values().next().expect("a row").state
    }
}

fn good() -> Option<String> {
    Some(payment("10000", PAY_TO, 1))
}

fn run<F: Future>(work: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("a runtime");
    runtime.block_on(work)
}

#[test]
fn without_a_payment_the_price_is_told_and_nothing_runs() {
    run(async {
        let world = World::new();
        let reply = world.call(None, "{}").await;
        assert_eq!(reply.status, 402);
        assert_eq!(reply.headers[0].0, wire::REQUIRED);
        let told = wire::decode(&reply.headers[0].1).expect("base64");
        assert_eq!(told["accepts"][0]["amount"], "10000");
        assert_eq!((world.method.runs.get(), world.net.settles.get()), (0, 0));
    });
}

#[test]
fn one_payment_pays_once_and_a_repeat_gets_the_same_answer() {
    run(async {
        let world = World::new();
        let first = world.call(good(), "{}").await;
        assert_eq!((first.status, world.state()), (200, State::Settled));
        let again = world.call(good(), "{}").await;
        assert_eq!(first, again);
        // Another body never asks for a new payment.
        let other = world.call(good(), r#"{"x":1}"#).await;
        assert_eq!((other.status, other.headers.len()), (409, 0));
        assert_eq!((world.method.runs.get(), world.net.settles.get()), (1, 1));
    });
}

#[test]
fn a_user_of_an_app_without_tenants_gets_the_answer_again_without_a_key() {
    run(async {
        let world = World::new();
        let settings = settings();
        let rules = Rules { settings: &settings, mandates: None };
        for (user, again_status) in [("ann", 200), ("", 409)] {
            world.ledger.rows.borrow_mut().clear();
            let caller = (!user.is_empty()).then(|| Caller { user: user.into(), ..Caller::default() });
            let request = Request { call: "A.make".into(), signature: good(), body: "{}".into(), caller, ..Request::default() };
            let method = method();
            for status in [200, again_status] {
                let reply = pay(&rules, &world.ledger, &world.net, &world.method, &method, &request, &|_| {}).await;
                assert_eq!(reply.status, status, "user {user:?}");
            }
        }
    });
}

#[test]
fn wrong_amount_or_receiver_never_reaches_the_method() {
    run(async {
        let world = World::new();
        for wrong in [payment("9999", PAY_TO, 1), payment("10000", FROM, 1)] {
            assert_eq!(world.call(Some(wrong), "{}").await.status, 402);
        }
        assert_eq!(world.method.runs.get(), 0);
    });
}

#[test]
fn a_method_that_fails_is_not_settled_and_the_payment_is_used_up() {
    run(async {
        let world = World::new();
        world.method.status.set(409);
        assert_eq!(world.call(good(), "{}").await.status, 409);
        assert_eq!(world.call(good(), "{}").await.status, 402);
        assert_eq!((world.method.runs.get(), world.net.settles.get()), (1, 0));
    });
}

#[test]
fn a_settlement_that_says_no_or_nothing_withholds_the_answer() {
    run(async {
        for (says, status, state) in [(Says::No, 402, State::Refused), (Says::Nothing, 503, State::Unknown)] {
            let world = World::new();
            world.net.says.set(says);
            let reply = world.call(good(), "{}").await;
            assert_eq!((reply.status, world.state()), (status, state));
            assert!(!String::from_utf8_lossy(&reply.body).contains("made"));
            assert_eq!(world.call(good(), "{}").await.status, status);
            assert_eq!(world.net.settles.get(), 1);
        }
    });
}

#[test]
fn a_crash_after_settle_leaves_the_payment_locked() {
    run(async {
        let world = World::new();
        world.ledger.crash.set(Some(State::Settled));
        assert_eq!(world.call(good(), "{}").await.status, 200);
        assert_eq!(world.state(), State::Settling);
        assert_eq!(world.call(good(), "{}").await.status, 503);
        assert_eq!((world.method.runs.get(), world.net.settles.get()), (1, 1));
    });
}

#[test]
fn nothing_is_settled_when_the_answer_cannot_be_stored() {
    run(async {
        let world = World::new();
        world.ledger.crash.set(Some(State::Settling));
        assert_eq!(world.call(good(), "{}").await.status, 503);
        assert_eq!(world.net.settles.get(), 0);
    });
}

#[test]
fn a_repeat_is_answered_while_the_facilitator_is_down() {
    run(async {
        let world = World::new();
        world.call(good(), "{}").await;
        world.net.down.set(true);
        assert_eq!(world.call(good(), "{}").await.status, 200);
        assert_eq!(world.call(Some(payment("10000", PAY_TO, 2)), "{}").await.status, 503);
        assert_eq!(world.method.runs.get(), 1);
    });
}

#[test]
fn a_late_repeat_is_never_asked_to_pay_again() {
    run(async {
        let world = World::new();
        // Settled long ago; its authorization has ended since.
        let header = payment_until("10000", PAY_TO, 1, "1000");
        let payload = wire::decode(&header).expect("base64");
        let paid = payment::identify(&payload).expect("a payment");
        let binding = wire::hex_digest(&[b"A.make", b"", b"", b"", paid.signature.as_bytes(), b"{}", KEY.as_bytes()]);
        let stored = Stored {
            binding,
            state: State::Settled,
            status: 200,
            answer: Some("1".into()),
            receipt: Some("r".into()),
        };
        world.ledger.rows.borrow_mut().insert(paid.id, stored);
        // The price is another now, too.
        let settings = settings();
        let rules = Rules { settings: &settings, mandates: None };
        let request =
            Request { call: "A.make".into(), signature: Some(header.clone()), key: Some(KEY.into()), body: "{}".into(), ..Request::default() };
        let dearer = Method { units: 20_000, ..method() };
        let reply = pay(&rules, &world.ledger, &world.net, &world.method, &dearer, &request, &|_| {}).await;
        assert_eq!((reply.status, reply.headers[0].0), (200, wire::RESPONSE));
        assert_eq!((world.method.runs.get(), world.net.settles.get()), (0, 0));
    });
}

#[test]
fn a_copy_of_the_payment_from_the_chain_gets_no_answer() {
    run(async {
        for own in [None, Some(KEY.to_owned())] {
            let world = World::new();
            let settings = settings();
            let rules = Rules { settings: &settings, mandates: None };
            let send = async |key: Option<String>| {
                let request =
                    Request { call: "A.make".into(), signature: good(), key, body: "{}".into(), ..Request::default() };
                pay(&rules, &world.ledger, &world.net, &world.method, &method(), &request, &|_| {}).await
            };
            assert_eq!(send(own).await.status, 200);
            // A stranger knows the payment, the call and the body, but no key.
            for key in [None, Some("another-key-of-a-stranger".to_owned())] {
                let copy = send(key).await;
                assert_eq!((copy.status, copy.headers.len()), (409, 0), "and it is not asked to pay");
                assert!(!String::from_utf8_lossy(&copy.body).contains("made"));
            }
            assert_eq!((world.method.runs.get(), world.net.settles.get()), (1, 1));
        }
    });
}

#[test]
fn a_copy_that_stores_first_does_not_make_the_other_pay_again() {
    run(async {
        let world = World::new();
        let first = world.call(good(), "{}").await;
        // The nonce is used up when the second copy is verified.
        world.ledger.late.set(true);
        world.net.used.set(true);
        assert_eq!(world.call(good(), "{}").await, first);
        // And the two meet on the mandate.
        world.net.used.set(false);
        world.ledger.late.set(true);
        world.ledger.mandate_taken.set(true);
        assert_eq!(world.call(good(), "{}").await, first);
        assert_eq!((world.method.runs.get(), world.net.settles.get()), (1, 1));
    });
}

#[test]
fn a_payment_must_outlive_the_call() {
    run(async {
        let world = World::new();
        let soon = (v2_db_use::Time::now().0 / 1_000_000 + 30).to_string();
        let reply = world.call(Some(payment_until("10000", PAY_TO, 1, &soon)), "{}").await;
        assert_eq!((reply.status, world.method.runs.get()), (402, 0));
    });
}

#[test]
fn with_a_mandate_key_a_call_without_a_mandate_is_refused() {
    run(async {
        let world = World::new();
        let settings = settings();
        let key = signer().1;
        let rules = Rules { settings: &settings, mandates: Some(&key) };
        let request = Request { call: "A.make".into(), signature: good(), body: "{}".into(), ..Request::default() };
        let reply = pay(&rules, &world.ledger, &world.net, &world.method, &method(), &request, &|_| {}).await;
        assert_eq!((reply.status, world.method.runs.get()), (402, 0));
        assert!(world.ledger.rows.borrow().is_empty());
    });
}

#[test]
fn a_good_mandate_pays_one_call() {
    run(async {
        let world = World::new();
        let settings = settings();
        let (pair, key) = signer();
        let rules = Rules { settings: &settings, mandates: Some(&key) };
        let claims = serde_json::json!({
            "vct": "mandate.payment.1", "exp": 99_999_999_999_i64,
            "transaction_id": ap2::checkout_id(&settings, "A.make", 10_000),
            "payment_amount": {"amount": 10_000, "currency": "USD"},
        });
        let token = Some(sign(&pair, &claims));
        for (nonce, status) in [(1, 200), (2, 402)] {
            let signature = Some(payment("10000", PAY_TO, nonce));
            let request = Request {
                call: "A.make".into(),
                signature,
                mandate: token.clone(),
                body: "{}".into(),
                ..Request::default()
            };
            let reply = pay(&rules, &world.ledger, &world.net, &world.method, &method(), &request, &|_| {}).await;
            assert_eq!(reply.status, status);
        }
        assert_eq!(world.method.runs.get(), 1);
    });
}

/// A payment that somebody else saw, sent again by a caller of another tenant with
/// the same user name, body and key, gets nothing and moves nothing.
#[test]
fn the_same_payment_from_another_tenant_gets_nothing() {
    run(async {
        let world = World::new();
        let settings = settings();
        let rules = Rules { settings: &settings, mandates: None };
        let method = method();
        let mut replies = Vec::new();
        for tenant in ["one", "two"] {
            let caller = Some(Caller { tenant: tenant.into(), user: "ann".into(), ..Caller::default() });
            let key = Some(KEY.to_owned());
            let request = Request { call: "A.make".into(), signature: good(), key, body: "{}".into(), caller, ..Request::default() };
            replies.push(pay(&rules, &world.ledger, &world.net, &world.method, &method, &request, &|_| {}).await);
        }
        assert_eq!((replies[0].status, replies[1].status), (200, 409));
        assert!(!String::from_utf8_lossy(&replies[1].body).contains("made"));
        assert!(replies[1].headers.is_empty(), "no receipt");
        assert_eq!((world.method.runs.get(), world.net.settles.get()), (1, 1));
    });
}
