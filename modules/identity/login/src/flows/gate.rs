//! The lock in front of a password or a code: by address, by address and account,
//! and by account. See `rules/lockout.rs`.

use std::net::IpAddr;

use crate::crypto;
use crate::fault::Fault;
use crate::rules::lockout::{ACCOUNT, ACCOUNT_ONLY, ADDRESS, PAIR, Policy};
use crate::store::Store;

/// The text of an address for the lock: an IPv6 /64 counts as one address.
pub(crate) fn address_key(address: &str) -> Option<String> {
    Some(match address.parse::<IpAddr>().ok()?.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let [a, b, c, d, ..] = v6.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
    })
}

/// What is stored on the account for an address that logged in.
pub(crate) fn address_mark(address: &str) -> String {
    crypto::digest_hex(address)[..16].to_owned()
}

/// What happens with a counter after a right answer.
#[derive(Clone, Copy)]
enum Right {
    Forget,
    Refund,
}

pub(crate) struct Gate {
    counters: Vec<(String, Policy, Right)>,
    counted: usize,
}

impl Gate {
    /// The lock in front of a password. `known`: this address logged in to the
    /// account before, so attempts of others cannot keep it out.
    pub(crate) fn new(name: &str, address: Option<&str>, known: bool) -> Self {
        Self::of("", name, address, known)
    }

    /// The lock in front of a code. Counters of their own, so a right password
    /// never gives a code more tries.
    pub(crate) fn codes(name: &str, address: Option<&str>, known: bool) -> Self {
        Self::of("code ", name, address, known)
    }

    fn of(what: &str, name: &str, address: Option<&str>, known: bool) -> Self {
        let key = |kind: &str, text: &str| crypto::digest_hex(&format!("{what}{kind}\n{text}"));
        let mut counters = Vec::with_capacity(3);
        match address {
            Some(address) => {
                counters.push((key("address", address), ADDRESS, Right::Refund));
                counters.push((key("pair", &format!("{name}\n{address}")), PAIR, Right::Forget));
                if !known {
                    counters.push((key("account", name), ACCOUNT, Right::Refund));
                }
            }
            None => counters.push((key("account", name), ACCOUNT_ONLY, Right::Forget)),
        }
        Self { counters, counted: 0 }
    }

    /// Counts the attempt before anything is checked. `false`: locked, and the
    /// counters that were already raised are given back.
    pub(crate) async fn enter(&mut self, store: &dyn Store, now: i64) -> Result<bool, Fault> {
        for (key, policy, _) in &self.counters {
            if !store.attempt(key, *policy, now).await? {
                self.undo(store).await?;
                return Ok(false);
            }
            self.counted += 1;
        }
        Ok(true)
    }

    /// The attempt was not judged: it does not count.
    pub(crate) async fn undo(&mut self, store: &dyn Store) -> Result<(), Fault> {
        for (key, _, _) in self.counters.iter().take(self.counted) {
            store.refund(key).await?;
        }
        self.counted = 0;
        Ok(())
    }

    /// The attempt was right.
    pub(crate) async fn right(&self, store: &dyn Store) -> Result<(), Fault> {
        for (key, _, after) in self.counters.iter().take(self.counted) {
            match after {
                Right::Forget => store.forget(key).await?,
                Right::Refund => store.refund(key).await?,
            }
        }
        Ok(())
    }

    /// The locks of an account after its password was reset: for all addresses,
    /// and for the one that reset it.
    pub(crate) async fn clear(store: &dyn Store, name: &str, address: Option<&str>) -> Result<(), Fault> {
        store.forget(&crypto::digest_hex(&format!("account\n{name}"))).await?;
        if let Some(address) = address {
            store.forget(&crypto::digest_hex(&format!("pair\n{name}\n{address}"))).await?;
        }
        Ok(())
    }
}
