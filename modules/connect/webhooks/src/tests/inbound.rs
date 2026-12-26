//! Incoming calls.

use v2_db_use::Time;

use crate::inbound::{Answer, Call, belongs, receive};
use crate::repo::Sender;
use crate::sign;
use crate::tests::fake::{Fake, NOW, sealer};

const ID: &str = "00000000-0000-4000-8000-000000000001";
const SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";

fn fake() -> Fake {
    let fake = Fake::default();
    *fake.sender.borrow_mut() = Some(Sender {
        id: ID.into(),
        tenant: "acme".into(),
        name: "shop".into(),
        job: "Shop.on".into(),
        secret: sealer().seal(SECRET, &belongs("acme", ID)).unwrap(),
        old_secret: None,
        old_until: None,
    });
    fake
}

async fn call(fake: &Fake, sender: &str, body: &[u8], signed: &[u8], at: Time) -> Answer {
    let stamp = at.0 / 1_000_000;
    let signature = sign::header(&[sign::key_of(SECRET).unwrap()], "msg1", stamp, signed);
    let stamp = stamp.to_string();
    let call = Call { sender, id: Some("msg1"), timestamp: Some(&stamp), signature: Some(&signature), body };
    receive(fake, &sealer(), call, NOW).await.unwrap()
}

#[tokio::test]
async fn a_message_is_taken_once() {
    let fake = fake();
    assert_eq!(call(&fake, ID, b"{}", b"{}", NOW).await, Answer::Taken);
    assert_eq!(call(&fake, ID, b"{}", b"{}", NOW).await, Answer::Taken);
    assert_eq!(fake.taken.borrow().len(), 1);
}

#[tokio::test]
async fn every_wrong_call_gets_the_same_answer_and_stores_nothing() {
    let fake = fake();
    let old = Time(NOW.0 - 301_000_000);
    assert_eq!(call(&fake, ID, b"{ }", b"{}", NOW).await, Answer::Refused);
    assert_eq!(call(&fake, ID, b"{}", b"{}", old).await, Answer::Refused);
    assert_eq!(call(&fake, "nobody", b"{}", b"{}", NOW).await, Answer::Refused);
    // Not UTF-8 and badly signed: refused before the body is read.
    assert_eq!(call(&fake, ID, b"\xff", b"{}", NOW).await, Answer::Refused);
    assert_eq!(call(&fake, ID, b"\xff", b"\xff", NOW).await, Answer::NotText);
    assert!(fake.taken.borrow().is_empty());
}
