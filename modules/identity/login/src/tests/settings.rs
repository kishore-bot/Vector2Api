//! What the settings refuse.

use v2_sdk::Val;

use super::helpers::list;
use crate::settings::Config;

fn read(pairs: &[(&str, Val)]) -> Result<Config, v2_sdk::Error> {
    Config::from_pairs(pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect())
}

#[test]
fn wrong_settings_are_refused_with_the_key() {
    for pairs in [
        vec![("sign_up", Val::Bool(true))],
        vec![("cookie", Val::Bool(true))],
        vec![("origins", list(&["http://shop.example.com"]))],
        vec![("origins", list(&["https://shop.example.com/path"]))],
        vec![("passkeys", "example.org".into()), ("origins", list(&["https://evil-example.org"]))],
        vec![("access", "1s".into())],
        vec![("argon_memory_kib", Val::Int(1024))],
        vec![("argon_rounds", Val::Int(1))],
        vec![("confirm_mail", Val::Bool(true))],
        vec![("confirm_mail", Val::Bool(true)), ("confirm_url", "https://example.org/c".into())],
        vec![("reset_url", "http://shop.example.com".into())],
        vec![("sing_up", Val::Bool(true))],
    ] {
        let error = read(&pairs).expect_err("refused");
        assert!(error.message().contains("[login]"), "{}", error.message());
    }
}

#[test]
fn a_host_below_the_passkey_host_counts() {
    let pairs = [("passkeys", "example.org".into()), ("origins", list(&["https://shop.example.org:8443"]))];
    assert!(read(&pairs).is_ok());
}

#[test]
fn the_tables_and_functions_pass_the_checks_of_the_database_module() {
    use crate::store::db::{OWNER, functions_of_module, tables_of_module};
    let checked = v2_db_use::Schema::new(OWNER, &tables_of_module(), &functions_of_module());
    assert!(checked.is_ok(), "{:?}", checked.err());
}
