//! Opt-in rates for each caller of a route.

use std::future::Future;
use std::net::{IpAddr, Ipv6Addr};
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ring::digest::{Context, SHA256};

use crate::auth::Caller;
use crate::identity::Identity;

/// An exact allowance within a window starting at a caller's first request.
#[derive(Clone, Copy, Debug)]
pub struct RouteRate {
    pub requests: NonZeroU32,
    pub seconds: NonZeroU32,
}

impl RouteRate {
    /// Creates a positive allowance and window length, in seconds.
    pub fn new(requests: u32, seconds: u32) -> Option<Self> {
        Some(Self {
            requests: NonZeroU32::new(requests)?,
            seconds: NonZeroU32::new(seconds)?,
        })
    }
}

/// Why an otherwise eligible request could not take its route rate allowance.
#[derive(Debug, PartialEq, Eq)]
pub enum RateRefusal {
    Wait(Duration),
    Busy,
}

/// One account on one declared route. The digest keeps identities out of the store.
pub type RateKey = [u8; 32];

/// A count that needs another computer: the answer of the request waits for it.
pub type RateCheck = Pin<Box<dyn Future<Output = Result<(), RateRefusal>> + Send>>;

/// Counter store for an application, held locally or shared by worker processes.
pub trait RateStore: Send + Sync {
    fn take(&self, key: RateKey, rate: RouteRate) -> Result<(), RateRefusal>;

    /// [`RateStore::take`] for a store that may have to ask: `Ok(Some)` is a
    /// check that must pass before the request runs. It never blocks.
    fn ask(&self, key: RateKey, rate: RouteRate) -> Result<Option<RateCheck>, RateRefusal> {
        self.take(key, rate).map(|()| None)
    }
}

pub struct CallerRate {
    route: Context,
    rate: RouteRate,
    store: Arc<dyn RateStore>,
}

impl CallerRate {
    pub fn new(method: &str, pattern: &str, rate: RouteRate, store: Arc<dyn RateStore>) -> Self {
        let mut route = Context::new(&SHA256);
        add(&mut route, method.as_bytes());
        add(&mut route, pattern.as_bytes());
        // Worker replacements can start after a policy edit. Distinct policies
        // have independent windows even if their worker lifetimes overlap.
        route.update(&rate.requests.get().to_be_bytes());
        route.update(&rate.seconds.get().to_be_bytes());
        Self { route, rate, store }
    }

    pub fn take(
        &self,
        caller: Option<Caller>,
        subject: Option<(&str, &str)>,
        identity: Option<&Identity>,
        peer: Option<IpAddr>,
    ) -> Result<Option<RateCheck>, RateRefusal> {
        let mut hash = self.route.clone();
        if let Some((tenant, user)) = subject {
            hash.update(b"subject");
            add(&mut hash, tenant.as_bytes());
            add(&mut hash, user.as_bytes());
        } else {
            match (caller, identity, peer.map(address_group)) {
                (Some(caller), _, _) => {
                    hash.update(b"fixed");
                    hash.update(&caller.tenant.to_be_bytes());
                    hash.update(&caller.id.to_be_bytes());
                }
                (_, Some(identity), _) if identity.account().is_some() => {
                    hash.update(b"account");
                    hash.update(identity.account().map_or(&[][..], |account| account));
                }
                (_, Some(identity), _) => {
                    hash.update(b"identity");
                    add(&mut hash, identity.tenant.as_bytes());
                    add(&mut hash, identity.user_id.as_bytes());
                }
                (_, _, Some(IpAddr::V4(ip))) => {
                    hash.update(b"v4");
                    hash.update(&ip.octets());
                }
                (_, _, Some(IpAddr::V6(ip))) => {
                    hash.update(b"v6");
                    hash.update(&ip.octets());
                }
                _ => hash.update(b"local"),
            }
        }
        let mut key: RateKey = hash
            .finish()
            .as_ref()
            .try_into()
            .expect("SHA-256 is 32 bytes");
        let known = subject.is_some() || caller.is_some() || identity.is_some();
        key[PART_BYTE] = (key[PART_BYTE] & !1) | u8::from(known);
        self.store.ask(key, self.rate)
    }
}

/// The key of a limit for each address. One IPv6 host usually owns a whole
/// /64, so the /64 counts as one address. An IPv4-mapped address is IPv4.
pub fn address_group(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX))),
        v4 @ IpAddr::V4(_) => v4,
    }
}

fn add(ctx: &mut Context, data: &[u8]) {
    ctx.update(&(data.len() as u64).to_be_bytes());
    ctx.update(data);
}

/// The table holds up to `RATE_SHARDS * RATE_SLOTS` accounts. Half of the slots are for
/// verified callers and half for addresses, so many addresses on a public route cannot
/// take the places of signed-in callers.
pub const RATE_SHARDS: usize = 16;
pub const RATE_SLOTS: usize = 1024;
const PART: usize = RATE_SLOTS / 2;
/// The lowest bit of this byte of a key says which half: 1 for a verified caller.
const PART_BYTE: usize = 3;
/// Slots looked at for one key. It bounds the work under the lock when the table is full.
const PROBES: usize = 128;

/// One slot in a bounded store. Zero expiry marks a slot never used.
#[derive(Clone, Copy, Debug, Default)]
pub struct RateSlot {
    pub key: RateKey,
    pub expires_ns: u64,
    pub used: u32,
}

/// Which independently locked part of the table owns this identity.
pub fn rate_shard(key: &RateKey) -> usize {
    usize::from(key[0]) % RATE_SHARDS
}

/// Finds the update to apply while the backing shard is exclusively held.
/// Expired slots may be reused, and an active quota is never evicted.
pub fn rate_update(
    key: RateKey,
    rate: RouteRate,
    now_ns: u64,
    mut read: impl FnMut(usize) -> Result<RateSlot, RateRefusal>,
) -> Result<(usize, RateSlot), RateRefusal> {
    let part = usize::from(key[PART_BYTE] & 1) * PART;
    let start = usize::from(u16::from_le_bytes([key[1], key[2]]));
    let mut free = None;
    for offset in 0..PROBES {
        let at = part + (start + offset) % PART;
        let slot = read(at)?;
        if slot.expires_ns <= now_ns {
            free.get_or_insert(at);
        } else if slot.key == key {
            if slot.used >= rate.requests.get() {
                return Err(RateRefusal::Wait(Duration::from_nanos(
                    slot.expires_ns - now_ns,
                )));
            }
            return Ok((
                at,
                RateSlot {
                    used: slot.used + 1,
                    ..slot
                },
            ));
        }
        if slot.expires_ns == 0 {
            break;
        }
    }
    let at = free.ok_or(RateRefusal::Busy)?;
    Ok((
        at,
        RateSlot {
            key,
            expires_ns: now_ns.saturating_add(u64::from(rate.seconds.get()) * 1_000_000_000),
            used: 1,
        },
    ))
}

/// Creates an application-local caller counter shared by all of its rate-limited routes.
pub fn local_rates() -> Arc<dyn RateStore> {
    struct LocalRates {
        start: Instant,
        shards: [Mutex<Box<[RateSlot]>>; RATE_SHARDS],
    }

    impl RateStore for LocalRates {
        fn take(&self, key: RateKey, rate: RouteRate) -> Result<(), RateRefusal> {
            let mut shard = self.shards[rate_shard(&key)]
                .lock()
                .map_err(|_| RateRefusal::Busy)?;
            let now = u64::try_from(self.start.elapsed().as_nanos()).unwrap_or(u64::MAX);
            let (at, slot) = rate_update(key, rate, now, |at| Ok(shard[at]))?;
            shard[at] = slot;
            Ok(())
        }
    }

    Arc::new(LocalRates {
        start: Instant::now(),
        shards: std::array::from_fn(|_| Mutex::new(vec![RateSlot::default(); RATE_SLOTS].into())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_wait_for_their_own_expiry_and_recycle_old_slots() {
        let rate = RouteRate::new(2, 1).unwrap();
        let mut table = [RateSlot::default(); RATE_SLOTS];
        let mut take = |key, now| {
            let (at, slot) = rate_update(key, rate, now, |at| Ok(table[at]))?;
            table[at] = slot;
            Ok(())
        };
        let a = [0; 32];
        let mut b = a;
        b[4] = 1;
        assert_eq!(take(a, 0), Ok(()));
        assert_eq!(take(b, 100), Ok(()));
        assert_eq!(take(b, 100), Ok(()));
        assert_eq!(
            take(b, 1_000_000_000),
            Err(RateRefusal::Wait(Duration::from_nanos(100)))
        );
        assert_eq!(take(a, 1_000_000_000), Ok(()));
        assert_eq!(take(b, 1_000_000_100), Ok(()));
    }

    #[test]
    fn full_places_refuse_new_addresses_but_not_verified_callers() {
        let mut table = [RateSlot::default(); RATE_SLOTS];
        let rate = RouteRate::new(1, 1).unwrap();
        for id in 0..PROBES {
            let mut key = [0; 32];
            key[4] = id as u8;
            let (at, slot) = rate_update(key, rate, 0, |at| Ok(table[at])).unwrap();
            table[at] = slot;
        }
        let mut extra = [0; 32];
        extra[5] = 1;
        assert!(matches!(
            rate_update(extra, rate, 0, |at| Ok(table[at])),
            Err(RateRefusal::Busy)
        ));
        let mut verified = extra;
        verified[PART_BYTE] = 1;
        assert!(rate_update(verified, rate, 0, |at| Ok(table[at])).is_ok());
        assert!(rate_update(extra, rate, 1_000_000_000, |at| Ok(table[at])).is_ok());
    }

    /// Keeps the keys that a limit asks for.
    #[derive(Default)]
    struct Seen(Mutex<Vec<RateKey>>);

    impl RateStore for Seen {
        fn take(&self, key: RateKey, _rate: RouteRate) -> Result<(), RateRefusal> {
            self.0.lock().unwrap().push(key);
            Ok(())
        }
    }

    #[test]
    fn one_ipv6_network_is_one_account_and_callers_have_their_own_half() {
        let seen = Arc::new(Seen::default());
        let limit = CallerRate::new("GET", "/a", RouteRate::new(1, 1).unwrap(), seen.clone());
        for text in [
            "2001:db8:1:2::1",
            "2001:db8:1:2:ffff:ffff:ffff:ffff",
            "2001:db8:1:3::1",
            "192.0.2.1",
            "::ffff:192.0.2.1",
            "192.0.2.2",
        ] {
            let peer = Some(text.parse().unwrap());
            limit.take(None, None, None, peer).unwrap();
        }
        let caller = Caller { id: 1, tenant: 1 };
        limit.take(Some(caller), None, None, None).unwrap();
        limit
            .take(Some(caller), Some(("t", "u")), None, None)
            .unwrap();
        let keys = seen.0.lock().unwrap();
        assert_eq!(keys[0], keys[1]);
        assert_ne!(keys[0], keys[2]);
        assert_eq!(keys[3], keys[4]);
        assert_ne!(keys[3], keys[5]);
        assert!(keys[..6].iter().all(|key| key[PART_BYTE] & 1 == 0));
        assert!(keys[6..].iter().all(|key| key[PART_BYTE] & 1 == 1));
    }
}
