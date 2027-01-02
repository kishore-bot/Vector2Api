//! Lease rows remain after release because their fencing number must never reset.

use v2_db_use::{Arg, Col, Fun, Function, Sign, Table, Tenant, any, change, check, clock, clock_plus, counted, find, get, none, put};

const LEASES: &str = "v2_locks";
const KEY: Col = Col::text("id");
const TOKEN: Col = Col::text("token").nullable();
const UNTIL: Col = Col::time("lease_until").nullable();
pub(crate) const FENCE: Col = Col::int("fence");
const K: Arg = Arg::of("key", KEY);
const T: Arg = Arg::of("token", TOKEN);
const F: Arg = Arg::of("fence", FENCE);
const S: Arg = Arg::int("seconds");

pub(crate) const ACQUIRE: Fun = Fun("acquire lease");
pub(crate) const RENEW: Fun = Fun("renew lease");
pub(crate) const RELEASE: Fun = Fun("release lease");
pub(crate) const GIVE_BACK: Fun = Fun("give back lease");
pub(crate) const PEEK: Fun = Fun("read lease table");
pub(crate) const HELD: &str = "E_LOCK_HELD";

pub(crate) fn tables() -> [Table; 1] {
    [Table::new(LEASES, Tenant::NoTenant).key(KEY).column(TOKEN).column(UNTIL).column(FENCE)]
}

pub(crate) fn plans() -> [Function; 5] {
    let owner = || change(LEASES).when(KEY.eq(K)).when(TOKEN.eq(T)).when(FENCE.eq(F)).when(UNTIL.gt(clock()));
    [
        Function::new(ACQUIRE, &[K, T, S])
            .then(put(LEASES, &[KEY]).set(KEY.set(K)).set(FENCE.set(0)))
            .then(change(LEASES)
                .when(KEY.eq(K))
                .when(any([UNTIL.is_none(), UNTIL.le(clock())]))
                .when(FENCE.lt(i64::MAX))
                .set(TOKEN.set(T))
                .set(UNTIL.set(clock_plus(S)))
                .set(FENCE.set(FENCE.plus(1)))
                .named("claimed"))
            .then(check(counted("claimed"), Sign::Equal, 1, HELD, "the named lease is held"))
            .then(get(LEASES, K))
            .gives(&[FENCE]),
        Function::new(RENEW, &[K, T, F, S])
            .then(owner().set(UNTIL.set(clock_plus(S))))
            .gives_count(),
        Function::new(RELEASE, &[K, T, F])
            .then(owner().set(UNTIL.set(none())).set(TOKEN.set(none())))
            .gives_count(),
        // For a lease that nobody was told of, so nobody knows its number. The token is
        // 128 random bits of one acquisition: it alone says whose it is.
        Function::new(GIVE_BACK, &[K, T])
            .then(change(LEASES).when(KEY.eq(K)).when(TOKEN.eq(T)).set(UNTIL.set(none())).set(TOKEN.set(none())))
            .gives_count(),
        Function::new(PEEK, &[]).then(find(LEASES).limit(1)).gives(&[KEY]),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn lease_plans_have_valid_database_shapes() {
        v2_db_use::Schema::new("locks", &super::tables(), &super::plans()).expect("valid lease plans");
    }
}
