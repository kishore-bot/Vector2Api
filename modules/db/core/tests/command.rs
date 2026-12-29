//! Tests for `db.command/1`: a module that gives no migrations refuses with a text
//! that may be shown, and no detail goes to the log. Written only; run later.

mod common;

use common::*;
use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_db::Backend;

/// The settings of a module that has no real settings.
struct Plain;

impl v2_sdk::Settings for Plain {
    fn parse(_args: v2_sdk::Args<'_>) -> Result<Self, v2_sdk::Error> {
        Ok(Self)
    }
}

/// A module that keeps the default `command`.
struct Bare;

impl Backend for Bare {
    type Settings = Plain;
    type Driver = Fake;
    const NAME: &'static str = "bare";
    const RELEASE: &'static str = "0.0.0";

    fn encryption_keys(_settings: &Plain, _entry: &str) -> Option<(String, Option<String>)> {
        None
    }

    fn cache_bytes(_settings: &Plain, _entry: &str) -> Option<String> {
        None
    }

    fn open(_settings: &Plain, _entry: &str) -> Result<Fake, v2_sdk::Error> {
        Ok(Fake::default())
    }
}

#[test]
fn a_module_without_migrations_refuses_with_a_shown_text() {
    let result = block_on(Bare::command(&Plain, "", &Catalog::default(), "", Vec::new(), "dev"));
    assert_eq!(
        result,
        Err(CommandError {
            shown: "this database has no migrations yet".into(),
            detail: None,
        })
    );
}

#[test]
fn a_module_runs_no_fixed_sql_unless_it_says_so() {
    const { assert!(!Bare::FIXED_SQL) };
}
