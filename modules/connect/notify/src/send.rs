//! What one `send` does. The store is a trait, so that the tests need none.

use v2_sdk::Error;

use crate::errors::invalid;

/// The ways that a notification takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ways {
    pub(crate) site: bool,
    pub(crate) mail: bool,
    pub(crate) webhook: bool,
}

impl Ways {
    pub(crate) const SITE: Self = Self { site: true, mail: false, webhook: false };

    pub(crate) fn read(names: &[&str]) -> Result<Self, Error> {
        let mut ways = Self::default();
        for name in names {
            match *name {
                "site" => ways.site = true,
                "mail" => ways.mail = true,
                "webhook" => ways.webhook = true,
                _ => return Err(invalid("choose from the ways site, mail and webhook; SMS and push are not there")),
            }
        }
        Ok(ways)
    }

    pub(crate) fn names(self) -> Vec<&'static str> {
        let all = [(self.site, "site"), (self.mail, "mail"), (self.webhook, "webhook")];
        all.into_iter().filter_map(|(on, name)| on.then_some(name)).collect()
    }
}

pub(crate) struct Notice<'a> {
    pub(crate) id: &'a str,
    pub(crate) user: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) title: &'a str,
    pub(crate) text: &'a str,
    pub(crate) address: Option<&'a str>,
    /// Two sends with the same key are one.
    pub(crate) key: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    New(String),
    /// Sent before with this key; nothing was done.
    Again(String),
    /// The user has the most for this hour; nothing was done.
    Limited,
}

/// All of it in one transaction.
pub(crate) trait Ledger {
    async fn found(&self, user: &str, key: &str) -> Result<Option<String>, Error>;
    async fn in_last_hour(&self, user: &str) -> Result<i64, Error>;
    async fn choice(&self, user: &str, kind: &str) -> Result<Option<Ways>, Error>;
    /// False: another send with this key was first.
    async fn keep(&self, notice: &Notice<'_>, shown: bool) -> Result<bool, Error>;
    async fn mail(&self, notice: &Notice<'_>, address: &str) -> Result<(), Error>;
    async fn webhook(&self, notice: &Notice<'_>) -> Result<(), Error>;
}

pub(crate) async fn send(
    ledger: &impl Ledger,
    notice: &Notice<'_>,
    default: Ways,
    per_hour: i64,
) -> Result<Sent, Error> {
    if let Some(id) = ledger.found(notice.user, notice.key).await? {
        return Ok(Sent::Again(id));
    }
    // Sends at the same moment may pass the limit by a few.
    if ledger.in_last_hour(notice.user).await? >= per_hour {
        return Ok(Sent::Limited);
    }
    let ways = ledger.choice(notice.user, notice.kind).await?.unwrap_or(default);
    // A mail without an address is a mistake of the app: nothing is stored.
    let address = match (ways.mail, notice.address) {
        (true, None) => return Err(invalid("this user gets mail for this kind; pass address=...")),
        (true, address) => address,
        (false, _) => None,
    };
    if !ledger.keep(notice, ways.site).await? {
        let id = ledger.found(notice.user, notice.key).await?;
        return Ok(Sent::Again(id.unwrap_or_default()));
    }
    if let Some(address) = address {
        ledger.mail(notice, address).await?;
    }
    if ways.webhook {
        ledger.webhook(notice).await?;
    }
    Ok(Sent::New(notice.id.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::{Ledger, Notice, Sent, Ways, send};
    use v2_sdk::Error;

    #[derive(Default)]
    struct Fake {
        kept: RefCell<Vec<String>>,
        out: RefCell<Vec<&'static str>>,
        choice: Option<Ways>,
    }

    impl Ledger for Fake {
        async fn found(&self, _user: &str, key: &str) -> Result<Option<String>, Error> {
            Ok(self.kept.borrow().iter().find(|have| *have == key).cloned())
        }
        async fn in_last_hour(&self, _user: &str) -> Result<i64, Error> {
            Ok(self.kept.borrow().len() as i64)
        }
        async fn choice(&self, _user: &str, _kind: &str) -> Result<Option<Ways>, Error> {
            Ok(self.choice)
        }
        async fn keep(&self, notice: &Notice<'_>, _shown: bool) -> Result<bool, Error> {
            self.kept.borrow_mut().push(notice.key.to_owned());
            Ok(true)
        }
        async fn mail(&self, _notice: &Notice<'_>, _address: &str) -> Result<(), Error> {
            self.out.borrow_mut().push("mail");
            Ok(())
        }
        async fn webhook(&self, _notice: &Notice<'_>) -> Result<(), Error> {
            self.out.borrow_mut().push("webhook");
            Ok(())
        }
    }

    fn notice<'a>(key: &'a str, address: Option<&'a str>) -> Notice<'a> {
        Notice { id: "n", user: "u", kind: "k", title: "t", text: "x", address, key }
    }

    #[tokio::test]
    async fn no_doubles_a_limit_and_the_choice_of_the_user() {
        let choice = Some(Ways::read(&["mail", "webhook"]).unwrap());
        let fake = Fake { choice, ..Fake::default() };
        assert!(send(&fake, &notice("a", None), Ways::SITE, 1).await.is_err());
        assert!(fake.kept.borrow().is_empty());
        let first = notice("a", Some("u@example.com"));
        assert_eq!(send(&fake, &first, Ways::SITE, 1).await.unwrap(), Sent::New("n".into()));
        assert_eq!(send(&fake, &first, Ways::SITE, 1).await.unwrap(), Sent::Again("a".into()));
        assert_eq!(send(&fake, &notice("b", None), Ways::SITE, 1).await.unwrap(), Sent::Limited);
        assert_eq!(*fake.out.borrow(), ["mail", "webhook"]);
        assert!(Ways::read(&["sms"]).is_err());
    }
}
