//! The tables. None has an automatic tenant: a user is found by name before any
//! tenant is known, so `tenant` is a normal column, and every call that changes an
//! account for the app names the tenant in its condition. Times are whole seconds
//! since 1970. Secrets are stored only as SHA-256 in hex, as a password hash or
//! sealed with AES-256-GCM.
//!
//! | Table | Key | Fields | Unique | Index |
//! | --- | --- | --- | --- | --- |
//! | `v2_users` | id | tenant, username, password, epoch, permissions, enabled, confirmed, known | username | |
//! | `v2_sessions` | id | user_id (cascade), digest, epoch, expires, ends, authenticated | | user_id; expires |
//! | `v2_keys` | id | user_id (cascade), digest, tenant, name, cap, expires | digest | user_id |
//! | `v2_totp` | id (the user's) | user_id (cascade), sealed, enabled, last_step, epoch | | |
//! | `v2_recovery` | id (hash) | user_id (cascade) | | user_id |
//! | `v2_passkeys` | id (hash) | user_id (cascade), name, algorithm, public_key, counter, added, last_used | | user_id |
//! | `v2_codes` | id (hash) | user_id, purpose, epoch, expires, used, address | | user_id, purpose; address; expires |
//! | `v2_attempts` | id (hash) | failures, locked_until, updated | | updated |
//! | `v2_ended` | id (the user's) | epoch, until | | until |
//! | `v2_ended_sessions` | id (the `sid` claim) | until | | until |
//! | `v2_signing_keys` | id (the generation) | sealed, starts, alone | | |
//!
//! `v2_ended` has no link to the user: the row of a deleted account must stay.
//! `v2_ended_sessions` is its own table, so many logouts never crowd out a
//! password reset or an account that was switched off.
//!
//! Permission names and the known addresses are texts with a space between them.

use v2_db_use::{Col, OnDelete, Table, Tenant};

pub(super) const USERS: &str = "v2_users";
pub(super) const SESSIONS: &str = "v2_sessions";
pub(super) const KEYS: &str = "v2_keys";
pub(super) const TOTP: &str = "v2_totp";
pub(super) const RECOVERY: &str = "v2_recovery";
pub(super) const PASSKEYS: &str = "v2_passkeys";
pub(super) const CODES: &str = "v2_codes";
pub(super) const ATTEMPTS: &str = "v2_attempts";
pub(super) const ENDED: &str = "v2_ended";
pub(super) const ENDED_SESSIONS: &str = "v2_ended_sessions";
pub(super) const SIGNING_KEYS: &str = "v2_signing_keys";

pub(super) const ID: Col = Col::text("id");
pub(super) const USER_ID: Col = Col::text("user_id");
pub(super) const TENANT: Col = Col::text("tenant");
pub(super) const USERNAME: Col = Col::text("username");
pub(super) const PASSWORD: Col = Col::text("password");
pub(super) const EPOCH: Col = Col::int("epoch");
pub(super) const PERMISSIONS: Col = Col::text("permissions");
pub(super) const ENABLED: Col = Col::bool("enabled");
pub(super) const CONFIRMED: Col = Col::bool("confirmed");
pub(super) const KNOWN: Col = Col::text("known");
pub(super) const DIGEST: Col = Col::text("digest");
pub(super) const EXPIRES: Col = Col::int("expires");
pub(super) const ENDS_AT: Col = Col::int("ends");
pub(super) const NAME: Col = Col::text("name");
pub(super) const CAP: Col = Col::text("cap");
pub(super) const SEALED: Col = Col::text("sealed");
pub(super) const LAST_STEP: Col = Col::int("last_step");
pub(super) const ALGORITHM: Col = Col::int("algorithm");
pub(super) const PUBLIC_KEY: Col = Col::text("public_key");
pub(super) const COUNTER: Col = Col::int("counter");
pub(super) const PURPOSE: Col = Col::text("purpose");
pub(super) const USED: Col = Col::bool("used");
pub(super) const FAILURES: Col = Col::int("failures");
pub(super) const LOCKED_UNTIL: Col = Col::int("locked_until");
pub(super) const UPDATED: Col = Col::int("updated");
pub(super) const ADDED: Col = Col::int("added");
pub(super) const LAST_USED: Col = Col::int("last_used");
pub(super) const ADDRESS: Col = Col::text("address");
pub(super) const UNTIL: Col = Col::int("until");
pub(super) const AUTH_AT: Col = Col::int("authenticated");
pub(super) const STARTS: Col = Col::int("starts");
pub(super) const ALONE: Col = Col::bool("alone");

pub(super) fn tables() -> [Table; 11] {
    let owned = |name| Table::new(name, Tenant::NoTenant).key(ID).link(USER_ID, USERS, OnDelete::Cascade);
    [
        Table::new(USERS, Tenant::NoTenant)
            .key(ID)
            .column(TENANT)
            .column(USERNAME)
            .column(PASSWORD)
            .column(EPOCH)
            .column(PERMISSIONS)
            .column(ENABLED)
            .column(CONFIRMED)
            .column(KNOWN)
            .unique(&[USERNAME]),
        owned(SESSIONS)
            .column(DIGEST)
            .column(EPOCH)
            .column(EXPIRES)
            // A session of before this column has ended: its next refresh is refused.
            .column_or(ENDS_AT, 0)
            // A session of before this column never counts as a recent login.
            .column_or(AUTH_AT, 0)
            .index(&[USER_ID])
            .index(&[EXPIRES]),
        owned(KEYS)
            .column(DIGEST)
            .column(TENANT)
            .column(NAME)
            .column(CAP)
            .column(EXPIRES)
            .unique(&[DIGEST])
            .index(&[USER_ID]),
        owned(TOTP).column(SEALED).column(ENABLED).column(LAST_STEP).column(EPOCH),
        owned(RECOVERY).index(&[USER_ID]),
        owned(PASSKEYS)
            .column(NAME)
            .column(ALGORITHM)
            .column(PUBLIC_KEY)
            .column(COUNTER)
            .column(ADDED)
            .column(LAST_USED)
            .index(&[USER_ID]),
        Table::new(CODES, Tenant::NoTenant)
            .key(ID)
            .column(USER_ID)
            .column(PURPOSE)
            .column(EPOCH)
            .column(EXPIRES)
            .column(USED)
            .column(ADDRESS)
            .index(&[USER_ID, PURPOSE])
            .index(&[ADDRESS])
            .index(&[EXPIRES]),
        Table::new(ATTEMPTS, Tenant::NoTenant)
            .key(ID)
            .column(FAILURES)
            .column(LOCKED_UNTIL)
            .column(UPDATED)
            .index(&[UPDATED]),
        Table::new(ENDED, Tenant::NoTenant).key(ID).column(EPOCH).column(UNTIL).index(&[UNTIL]),
        Table::new(ENDED_SESSIONS, Tenant::NoTenant).key(ID).column(UNTIL).index(&[UNTIL]),
        Table::new(SIGNING_KEYS, Tenant::NoTenant).key(ID).column(SEALED).column(STARTS).column(ALONE),
    ]
}
