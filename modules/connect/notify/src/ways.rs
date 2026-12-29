//! The ways a notification can take.

use v2_sdk::Error;

use crate::errors::invalid;

/// The ways that a notification takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ways {
    pub(crate) site: bool,
    pub(crate) mail: bool,
    pub(crate) webhook: bool,
    pub(crate) sms: bool,
    pub(crate) push: bool,
}

impl Ways {
    pub(crate) const SITE: Self = Self { site: true, mail: false, webhook: false, sms: false, push: false };

    pub(crate) fn read(names: &[&str]) -> Result<Self, Error> {
        let mut ways = Self::default();
        for name in names {
            match *name {
                "site" => ways.site = true,
                "mail" => ways.mail = true,
                "webhook" => ways.webhook = true,
                "sms" => ways.sms = true,
                "push" => ways.push = true,
                _ => return Err(invalid("choose from the ways site, mail, webhook, sms and push")),
            }
        }
        Ok(ways)
    }

    pub(crate) fn names(self) -> Vec<&'static str> {
        let all = [
            (self.site, "site"),
            (self.mail, "mail"),
            (self.webhook, "webhook"),
            (self.sms, "sms"),
            (self.push, "push"),
        ];
        all.into_iter().filter_map(|(on, name)| on.then_some(name)).collect()
    }
}
