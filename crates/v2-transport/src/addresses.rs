//! Open connections per client address, for TCP and HTTP/3. An IPv6 /64 is one
//! address, so one host cannot open more connections by changing its low bits.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use v2_core::route_limits::address_group;

/// How many connections are open from each address.
#[derive(Default)]
pub(crate) struct OpenAddresses(Mutex<HashMap<IpAddr, usize>>);

/// One open connection. Given back on drop, so it also counts when the task
/// that holds it is aborted.
pub(crate) struct AddressSeat {
    open: Arc<OpenAddresses>,
    address: IpAddr,
}

impl OpenAddresses {
    /// How many connections are open from the address of `peer`.
    pub(crate) fn held(&self, peer: IpAddr) -> usize {
        let counts = self.0.lock().unwrap();
        counts.get(&address_group(peer)).copied().unwrap_or(0)
    }

    /// A seat for a connection from `peer`, or `None` when its address has
    /// `limit` connections open already.
    pub(crate) fn open(self: &Arc<Self>, peer: IpAddr, limit: usize) -> Option<AddressSeat> {
        let address = address_group(peer);
        let mut counts = self.0.lock().unwrap();
        let open = counts.get(&address).copied().unwrap_or(0);
        if open >= limit {
            return None;
        }
        counts.insert(address, open + 1);
        Some(AddressSeat {
            open: self.clone(),
            address,
        })
    }
}

impl Drop for AddressSeat {
    fn drop(&mut self) {
        let mut counts = self.open.0.lock().unwrap();
        if let Some(open) = counts.get_mut(&self.address) {
            *open -= 1;
            if *open == 0 {
                counts.remove(&self.address);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_ipv6_network_counts_as_one_address() {
        let group = |text: &str| address_group(text.parse().unwrap()).to_string();
        assert_eq!(group("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::");
        assert_eq!(group("2001:db8:1:2:ffff:1:2:3"), "2001:db8:1:2::");
        assert_ne!(group("2001:db8:1:3::1"), group("2001:db8:1:2::1"));
        assert_eq!(group("::ffff:192.0.2.7"), "192.0.2.7");
        assert_eq!(group("192.0.2.7"), "192.0.2.7");
    }

    #[test]
    fn seats_are_given_back_and_refused_past_the_limit() {
        let open = Arc::new(OpenAddresses::default());
        let peer: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let first = open.open(peer, 2).unwrap();
        let second = open.open("2001:db8:1:2:9::9".parse().unwrap(), 2).unwrap();
        assert!(open.open(peer, 2).is_none());
        assert!(open.open("192.0.2.1".parse().unwrap(), 1).is_some());
        drop(first);
        assert!(open.open(peer, 2).is_some());
        drop(second);
        assert!(open.0.lock().unwrap().is_empty());
    }
}
