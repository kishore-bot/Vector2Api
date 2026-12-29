//! The seats of live connections of one worker.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use http::{HeaderMap, Method, Uri};
use v2_core::{Error, Response};
use v2_runtime::{Call, Head};
use v2_security::address_group;

use crate::Limits;

#[derive(Clone, Hash, PartialEq, Eq)]
enum Owner {
    /// A call with no address at all.
    Public,
    Fixed(u32),
    Named(String),
    /// An identity that counts by an account of its own.
    Account([u8; 32]),
    /// An anonymous client, by its address. An IPv6 /64 is one client.
    Address(IpAddr),
}

#[derive(Default)]
struct Counts {
    total: usize,
    tenants: HashMap<Owner, usize>,
    callers: HashMap<(Owner, Owner), usize>,
}

/// Bounded session admission for one worker.
pub struct Sessions {
    counts: Mutex<Counts>,
    total: usize,
    tenant: usize,
    caller: usize,
}

impl Default for Sessions {
    fn default() -> Self {
        Self::of(&Limits::default())
    }
}

impl Sessions {
    /// Seats for live connections: `max_live` in all, a quarter of them for one
    /// tenant, and a sixteenth for one caller.
    #[must_use]
    pub fn of(limits: &Limits) -> Self {
        let total = limits.max_live;
        Self::with_limits(total, total.div_ceil(4), total.div_ceil(16))
    }

    pub(crate) fn with_limits(total: usize, tenant: usize, caller: usize) -> Self {
        Self {
            counts: Mutex::default(),
            total,
            tenant,
            caller,
        }
    }

    pub(crate) fn enter(self: &Arc<Self>, call: &Call) -> Result<Seat, Response> {
        self.claim(call).take()
    }

    /// Who `call` counts for. The seat is taken later, when the answer turns out
    /// to be a live one.
    pub(crate) fn claim(self: &Arc<Self>, call: &Call) -> Claim {
        let (tenant, caller) = match (call.caller, &call.identity) {
            (Some(caller), _) => (Owner::Fixed(caller.tenant), Owner::Fixed(caller.id)),
            (_, Some(identity)) => (
                Owner::Named(identity.tenant.clone()),
                match identity.account() {
                    // A token of its own account, such as a fixed one without a user.
                    Some(account) => Owner::Account(*account),
                    None => Owner::Named(identity.user_id.clone()),
                },
            ),
            _ => match call.address {
                Some(address) => {
                    let owner = Owner::Address(address_group(address));
                    (owner.clone(), owner)
                }
                None => (Owner::Public, Owner::Public),
            },
        };
        Claim {
            sessions: self.clone(),
            owners: (tenant, caller),
        }
    }
}

/// A seat that may be taken for one client.
pub(crate) struct Claim {
    sessions: Arc<Sessions>,
    owners: (Owner, Owner),
}

impl Claim {
    /// Takes the seat: 503 when all are taken, 429 when the client has its share.
    pub(crate) fn take(self) -> Result<Seat, Response> {
        let Claim { sessions, owners } = self;
        let tenant = &owners.0;
        let mut counts = sessions.counts.lock().unwrap();
        if counts.total == sessions.total {
            return Err(Error::Busy.into());
        }
        if counts.tenants.get(tenant).copied().unwrap_or(0) == sessions.tenant
            || counts.callers.get(&owners).copied().unwrap_or(0) == sessions.caller
        {
            return Err(Error::TooMany.into());
        }
        counts.total += 1;
        *counts.tenants.entry(tenant.clone()).or_default() += 1;
        *counts.callers.entry(owners.clone()).or_default() += 1;
        drop(counts);
        Ok(Seat { sessions, owners })
    }
}

pub(crate) struct Seat {
    sessions: Arc<Sessions>,
    owners: (Owner, Owner),
}

impl Drop for Seat {
    fn drop(&mut self) {
        fn decrement<K: Eq + std::hash::Hash>(items: &mut HashMap<K, usize>, key: &K) {
            if let Some(seats) = items.get_mut(key) {
                *seats -= 1;
                if *seats == 0 {
                    items.remove(key);
                }
            }
        }
        let mut counts = self.sessions.counts.lock().unwrap();
        counts.total -= 1;
        decrement(&mut counts.callers, &self.owners);
        decrement(&mut counts.tenants, &self.owners.0);
    }
}

pub(crate) fn view<'a>(method: &'a Method, uri: &'a Uri, headers: &'a HeaderMap, peer: IpAddr) -> Head<'a> {
    Head {
        method,
        path: uri.path(),
        query: uri.query().unwrap_or(""),
        headers,
        peer: Some(peer),
    }
}

#[cfg(test)]
mod tests {
    use http::Method;
    use v2_core::Response;
    use v2_runtime::{App, Reply, Route, Service};
    use v2_security::{Network, Proxies};

    use super::*;

    fn service(proxies: Option<Proxies>) -> Arc<dyn Service> {
        let route = Route::new(Method::GET, "/events", |_, _| {
            Reply::Now(Response::json(b"[]".to_vec()))
        });
        let app = App::new(vec![route]).unwrap();
        Arc::new(match proxies {
            Some(proxies) => app.with_proxies(proxies),
            None => app,
        })
    }

    /// The seat of one client, held for as long as the returned value lives.
    fn admit(
        service: &Arc<dyn Service>,
        sessions: &Arc<Sessions>,
        peer: &str,
        forwarded: Option<&str>,
    ) -> Option<Seat> {
        let mut headers = HeaderMap::new();
        if let Some(value) = forwarded {
            headers.insert("x-forwarded-for", value.parse().unwrap());
        }
        let uri = Uri::from_static("/events");
        let call = service
            .admit(&view(&Method::GET, &uri, &headers, peer.parse().unwrap()))
            .ok()?;
        sessions.enter(&call).ok()
    }

    #[test]
    fn anonymous_seats_count_per_address() {
        let service = service(None);
        let sessions = Arc::new(Sessions::with_limits(64, 16, 4));
        let held: Vec<_> = (0..4)
            .map(|_| admit(&service, &sessions, "203.0.113.1", None).unwrap())
            .collect();
        assert!(admit(&service, &sessions, "203.0.113.1", None).is_none());
        assert!(admit(&service, &sessions, "203.0.113.2", None).is_some());
        drop(held);
    }

    #[test]
    fn ipv6_seats_count_per_slash_64() {
        let service = service(None);
        let sessions = Arc::new(Sessions::with_limits(64, 16, 4));
        let held: Vec<_> = [
            "2001:db8:0:1::1",
            "2001:db8:0:1::2",
            "2001:db8:0:1:ffff::3",
            "2001:db8:0:1::4",
        ]
        .iter()
        .map(|peer| admit(&service, &sessions, peer, None).unwrap())
        .collect();
        assert!(admit(&service, &sessions, "2001:db8:0:1:5::9", None).is_none());
        assert!(admit(&service, &sessions, "2001:db8:0:2::1", None).is_some());
        drop(held);
    }

    #[test]
    fn a_trusted_proxy_seats_each_client_it_forwards_for() {
        let trusted = vec![Network::parse("10.0.0.0/8").unwrap()];
        let proxies = Proxies::new(trusted, "x-forwarded-for").unwrap();
        let service = service(Some(proxies));
        let sessions = Arc::new(Sessions::with_limits(64, 16, 4));
        let held: Vec<_> = (0..4)
            .map(|_| admit(&service, &sessions, "10.0.0.9", Some("198.51.100.1")).unwrap())
            .collect();
        assert!(admit(&service, &sessions, "10.0.0.9", Some("198.51.100.1")).is_none());
        assert!(admit(&service, &sessions, "10.0.0.9", Some("198.51.100.2")).is_some());
        drop(held);
    }
}
