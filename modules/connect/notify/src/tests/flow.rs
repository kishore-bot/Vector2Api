//! What one `send` does, over a store in memory.

use std::cell::{Cell, RefCell};

use v2_sdk::Error;

use crate::provider::Way;
use crate::send::{Ledger, Limits, Notice, Sent, send};
use crate::ways::Ways;

#[derive(Default)]
struct Fake {
    /// `(user, key)` of each kept notice: limits and "only once" are for each user.
    kept: RefCell<Vec<(String, String)>>,
    out: RefCell<Vec<String>>,
    choice: Option<Ways>,
    before: Cell<i64>,
}

impl Ledger for Fake {
    async fn found(&self, user: &str, key: &str) -> Result<Option<String>, Error> {
        let found = self.kept.borrow().iter().find(|(who, have)| who == user && have == key).cloned();
        Ok(found.map(|(_, key)| key))
    }
    async fn in_last_hour(&self, user: &str) -> Result<i64, Error> {
        Ok(self.kept.borrow().iter().filter(|(who, _)| who == user).count() as i64)
    }
    async fn choice(&self, _user: &str, _kind: &str) -> Result<Option<Ways>, Error> {
        Ok(self.choice)
    }
    async fn queued_in_last_hour(&self, _way: Way) -> Result<i64, Error> {
        Ok(self.before.get())
    }
    async fn keep(&self, notice: &Notice<'_>, _shown: bool) -> Result<bool, Error> {
        self.kept.borrow_mut().push((notice.user.to_owned(), notice.key.to_owned()));
        Ok(true)
    }
    async fn mail(&self, _notice: &Notice<'_>, _address: &str) -> Result<(), Error> {
        self.out.borrow_mut().push("mail".to_owned());
        Ok(())
    }
    async fn webhook(&self, _notice: &Notice<'_>) -> Result<(), Error> {
        self.out.borrow_mut().push("webhook".to_owned());
        Ok(())
    }
    async fn queue(&self, _notice: &Notice<'_>, way: Way, receiver: &str) -> Result<(), Error> {
        self.out.borrow_mut().push(format!("{} {receiver}", way.name()));
        Ok(())
    }
}

fn notice<'a>(key: &'a str, address: Option<&'a str>) -> Notice<'a> {
    Notice { id: "n", user: "u", kind: "k", title: "t", text: "x", address, key, phone: None, devices: None }
}

fn limits(per_hour: i64) -> Limits {
    Limits { per_hour, sms_per_hour: 2, push_per_hour: 3 }
}

#[tokio::test]
async fn no_doubles_a_limit_and_the_choice_of_the_user() {
    let choice = Some(Ways::read(&["mail", "webhook"]).unwrap());
    let fake = Fake { choice, ..Fake::default() };
    assert!(send(&fake, &notice("a", None), Ways::SITE, limits(1)).await.is_err());
    assert!(fake.kept.borrow().is_empty());
    let first = notice("a", Some("u@example.com"));
    assert_eq!(send(&fake, &first, Ways::SITE, limits(1)).await.unwrap(), Sent::New("n".into()));
    assert_eq!(send(&fake, &first, Ways::SITE, limits(1)).await.unwrap(), Sent::Again("a".into()));
    assert_eq!(send(&fake, &notice("b", None), Ways::SITE, limits(1)).await.unwrap(), Sent::Limited);
    assert_eq!(*fake.out.borrow(), ["mail", "webhook"]);
    assert!(Ways::read(&["fax"]).is_err());
}

#[tokio::test]
async fn the_limit_and_only_once_are_for_each_user() {
    let choice = Some(Ways::read(&["site"]).unwrap());
    let fake = Fake { choice, ..Fake::default() };
    let ann = notice("a", None);
    let bob = Notice { user: "v", ..ann };
    assert_eq!(send(&fake, &ann, Ways::SITE, limits(1)).await.unwrap(), Sent::New("n".into()));
    // The same key of another user is another notice, and her full hour is not his.
    assert_eq!(send(&fake, &bob, Ways::SITE, limits(1)).await.unwrap(), Sent::New("n".into()));
    assert_eq!(send(&fake, &ann, Ways::SITE, limits(1)).await.unwrap(), Sent::Again("a".into()));
    assert_eq!(send(&fake, &Notice { key: "b", ..bob }, Ways::SITE, limits(1)).await.unwrap(), Sent::Limited);
}

#[tokio::test]
async fn sms_and_push_need_receivers_short_texts_and_room_in_the_tenant() {
    let choice = Some(Ways::read(&["sms", "push"]).unwrap());
    let fake = Fake { choice, ..Fake::default() };
    let devices = ["one".to_owned(), "two".to_owned()];
    let full = Notice { phone: Some("+15005550006"), devices: Some(&devices), ..notice("a", None) };

    let no_phone = Notice { phone: None, ..full };
    let error = send(&fake, &no_phone, Ways::SITE, limits(9)).await.unwrap_err();
    assert!(error.message().contains("phone="), "{}", error.message());
    let full = Notice { phone: Some("+15005550006"), ..no_phone };
    let no_devices = Notice { devices: None, ..full };
    assert!(send(&fake, &no_devices, Ways::SITE, limits(9)).await.is_err());
    let full = Notice { devices: Some(&devices), ..no_devices };

    let long = "x".repeat(1601);
    assert!(send(&fake, &Notice { text: &long, ..full }, Ways::SITE, limits(9)).await.is_err());
    let full = Notice { text: "x", ..full };
    let long = "é".repeat(2001);
    let only_push = Fake { choice: Some(Ways::read(&["push"]).unwrap()), ..Fake::default() };
    assert!(send(&only_push, &Notice { text: &long, ..full }, Ways::SITE, limits(9)).await.is_err());
    let full = Notice { text: "x", ..full };
    assert!(fake.kept.borrow().is_empty());

    // Two devices and two already: more than 3 in the hour, so nothing at all.
    fake.before.set(2);
    assert_eq!(send(&fake, &full, Ways::SITE, limits(9)).await.unwrap(), Sent::Limited);
    assert!(fake.kept.borrow().is_empty() && fake.out.borrow().is_empty());
    fake.before.set(1);
    assert_eq!(send(&fake, &full, Ways::SITE, limits(9)).await.unwrap(), Sent::New("n".into()));
    assert_eq!(*fake.out.borrow(), ["sms +15005550006", "push one", "push two"]);
}

#[test]
fn numbers_and_tokens_are_checked_and_never_repeated_in_an_error() {
    use crate::receivers::{device, phone};
    for bad in ["015005550006", "+1500", "+05005550006", "+15005550006\n", "+1500555000611111", ""] {
        let error = phone(bad).unwrap_err();
        assert!(bad.is_empty() || !error.message().contains(bad.trim()));
    }
    assert!(phone("+15005550006").is_ok());
    assert!(device("dev:abc-1_%2.x").is_ok());
    for bad in ["", "a b", "a\n", &"a".repeat(4097)] {
        assert!(device(bad).is_err());
    }
}
