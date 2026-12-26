//! How often one address may start or finish a login, in each worker. The engine
//! limits requests as a whole; this keeps one address from filling the list of
//! used `state` values or from calling the provider without end.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};

const PER_MINUTE: u32 = 30;
const MAX_ADDRESSES: usize = 10_000;
const WINDOW: u64 = 60;

/// An IPv6 client has a whole /64, so that is counted as one.
fn group(address: &str) -> String {
    match address.parse::<IpAddr>() {
        Ok(IpAddr::V6(ip)) => match ip.to_ipv4_mapped() {
            Some(mapped) => mapped.to_string(),
            None => {
                let [a, b, c, d, ..] = ip.segments();
                format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
            }
        },
        _ => address.to_owned(),
    }
}

#[derive(Default)]
pub(crate) struct Rate(Mutex<HashMap<String, (u64, u32)>>);

impl Rate {
    /// Counts one try. `false`: over the limit, or the table is full.
    pub(crate) fn allow(&self, address: &str, now: u64) -> bool {
        let key = group(address);
        let mut table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if table.len() >= MAX_ADDRESSES && !table.contains_key(&key) {
            table.retain(|_, (from, _)| now < from.saturating_add(WINDOW));
            if table.len() >= MAX_ADDRESSES {
                return false;
            }
        }
        let (from, count) = table.entry(key).or_insert((now, 0));
        if now >= from.saturating_add(WINDOW) {
            (*from, *count) = (now, 0);
        }
        *count = count.saturating_add(1);
        *count <= PER_MINUTE
    }
}
