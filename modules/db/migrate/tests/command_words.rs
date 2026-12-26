//! The words of the `db` command, read without a database (not run yet).

use v2_migrate::{Action, parse_words};

fn words(text: &[&str]) -> Vec<String> {
    text.iter().map(|word| (*word).to_owned()).collect()
}

#[test]
fn each_action_word_is_read() {
    for (text, action) in [
        ("status", Action::Status),
        ("generate", Action::Generate),
        ("inspect", Action::Inspect),
        ("apply", Action::Apply),
        ("migrate", Action::Migrate),
        ("rollback", Action::Rollback),
        ("dev", Action::Dev),
        ("start", Action::Start),
    ] {
        assert_eq!(parse_words(&words(&[text])).expect("a known word").action, action);
    }
}

#[test]
fn an_unknown_action_has_the_1_0_0_text() {
    let error = parse_words(&words(&["diff"])).expect_err("not a word of this command");
    assert_eq!(error.to_string(), "unknown migration action, see vector2 db --help");
    assert!(parse_words(&[]).is_err());
}

#[test]
fn generate_takes_one_optional_name() {
    let read = parse_words(&words(&["generate", "add_users"])).expect("a name");
    assert_eq!(read.name, "add_users");
    assert_eq!(parse_words(&words(&["generate"])).expect("no name").name, "");
    assert!(parse_words(&words(&["generate", "a", "b"])).is_err());
    assert!(parse_words(&words(&["apply", "name"])).is_err());
}

#[test]
fn approve_is_read_with_a_space_or_an_equals_sign() {
    let spaced = parse_words(&words(&["apply", "--approve", "abc"])).expect("approval");
    assert_eq!(spaced.approve.as_deref(), Some("abc"));
    let joined = parse_words(&words(&["rollback", "--approve=xyz"])).expect("approval");
    assert_eq!(joined.approve.as_deref(), Some("xyz"));
}

#[test]
fn approve_is_refused_where_1_0_0_does_not_use_it() {
    let error = parse_words(&words(&["status", "--approve", "abc"])).expect_err("not for status");
    assert_eq!(error.to_string(), "--approve is not used by status");
    assert!(parse_words(&words(&["generate", "--approve", "abc"])).is_err());
}

#[test]
fn rename_is_repeated_and_checked() {
    let read = parse_words(&words(&[
        "generate",
        "--rename",
        "orders.old_code=code",
        "--rename",
        "people=users",
    ]))
    .expect("two renames");
    assert_eq!(read.renames["orders.old_code"], "code");
    assert_eq!(read.renames["people"], "users");

    let twice = parse_words(&words(&["migrate", "--rename", "a=b", "--rename", "a=c"]));
    assert_eq!(twice.expect_err("one new name only").to_string(), "choose only one new name for a");
    assert!(parse_words(&words(&["generate", "--rename", "a.b.c=d"])).is_err());
    assert!(parse_words(&words(&["generate", "--rename", "a=1b"])).is_err());
    assert!(parse_words(&words(&["apply", "--rename", "a=b"])).is_err());
}

#[test]
fn an_unknown_option_is_refused() {
    assert!(parse_words(&words(&["apply", "--force"])).is_err());
}

#[test]
fn the_words_of_the_engine_take_only_their_own_option() {
    assert!(parse_words(&words(&["migrate", "--plan"])).expect("a plan").plan);
    assert!(parse_words(&words(&["start", "--migrate"])).expect("apply").apply);
    assert!(parse_words(&words(&["apply", "--plan"])).is_err());
    assert!(parse_words(&words(&["migrate", "--migrate"])).is_err());
    assert!(parse_words(&words(&["start", "--approve", "abc"])).is_err());
}
