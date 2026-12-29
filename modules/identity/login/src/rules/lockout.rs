//! The growing lock after wrong passwords and codes. An attempt is counted BEFORE
//! the password is checked, so attempts at the same moment cannot pass the limit.
//! A correct one gives its count back. Attempts during a lock change nothing, so an
//! attacker cannot make a lock longer by trying.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Policy {
    /// Attempts before the first lock.
    pub(crate) free: i64,
    /// The first lock in seconds; it doubles up to `most`.
    pub(crate) first: i64,
    pub(crate) most: i64,
}

/// One address against one account.
pub(crate) const PAIR: Policy = Policy { free: 5, first: 60, most: 3600 };
/// All addresses against one account. Not for an address that the account knows.
pub(crate) const ACCOUNT: Policy = Policy { free: 20, first: 60, most: 900 };
/// The account alone, while the engine gives no client address.
pub(crate) const ACCOUNT_ONLY: Policy = Policy { free: 5, first: 60, most: 900 };
/// One address against all accounts.
pub(crate) const ADDRESS: Policy = Policy { free: 50, first: 60, most: 3600 };
/// A count starts again a day after its first attempt.
pub(crate) const FORGET: i64 = 86400;

/// How long the lock is after this many failures; 0: no lock.
pub(crate) fn delay(policy: Policy, failures: i64) -> i64 {
    if failures < policy.free {
        return 0;
    }
    let doubles = u32::try_from((failures - policy.free).min(20)).unwrap_or(20);
    policy.first.saturating_mul(1 << doubles).min(policy.most)
}
