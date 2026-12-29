//! The tables and functions pass the checks that the database module runs at
//! start, and the key of a member keeps its parts apart.

use v2_db_use::Schema;

use crate::settings::Config;
use crate::store::Member;
use crate::store::db::{key, schema_parts};

#[test]
fn the_tables_and_functions_are_right() {
    let (tables, functions) = schema_parts();
    Schema::new("roles", &tables, &functions).expect("the database module takes them");
}

#[test]
fn two_members_never_share_a_key() {
    let one = |tenant: &str, user: &str, fixed| {
        key(&Member { tenant: tenant.into(), user: user.into(), role: "admin".into(), fixed, ends: None })
    };
    assert_ne!(one("ab", "c", true), one("a", "bc", true));
    assert_ne!(one("a", "b", true), one("a", "b", false));
}

#[test]
fn the_settings_take_only_a_database_entry() {
    let pair = |key: &str, value: &str| v2_sdk::Val::list([v2_sdk::Val::from(key), v2_sdk::Val::from(value)]);
    let made = Config::from_pairs(vec![pair("folder", "/app"), pair("database", "accounts")]).expect("good");
    assert_eq!(made.database, "accounts");
    assert!(Config::from_pairs(vec![pair("refresh", "5")]).is_err());
}
