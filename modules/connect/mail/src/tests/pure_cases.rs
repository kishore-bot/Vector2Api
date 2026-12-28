//! Rules that need no network: header checks, encodings, folding, dates and the
//! dot stuffing of the data.

use crate::address::{one_line, plain_address};
use crate::encode::{dot_stuff, has_bare_break};
use crate::ids::date_now;
use crate::reply::{assemble, line_code};
use crate::words::{address_line, filename_params, subject_line};

#[test]
fn a_line_break_or_nul_is_never_a_header() {
    assert!(one_line("Hello\r\nBcc: x@example.com", "subject", 200).is_err());
    assert!(one_line("Hello\0", "subject", 200).is_err());
    assert!(one_line("Hello", "subject", 200).is_ok());
    assert!(one_line("   ", "subject", 200).is_err());
    assert!(one_line(&"a".repeat(201), "subject", 200).is_err());
}

#[test]
fn only_a_plain_ascii_address_is_accepted() {
    assert_eq!(
        plain_address("ann@example.com", "to").as_deref(),
        Ok("ann@example.com")
    );
    assert!(plain_address("Ann <ann@example.com>", "to").is_err());
    assert!(plain_address("ann@example.com\r\nBcc: x@example.com", "to").is_err());
    assert!(plain_address("ann@example", "to").is_err());
    assert!(plain_address("ann@@example.com", "to").is_err());
    assert!(plain_address("ännä@example.com", "to").is_err());
}

#[test]
fn a_bare_line_break_is_found() {
    assert!(!has_bare_break(b"A: b\r\n\r\nbody\r\n"));
    assert!(has_bare_break(b"A: b\n"));
    assert!(has_bare_break(b"A: b\rC: d\r\n"));
    assert!(has_bare_break(b"A: b\r"));
}

#[test]
fn a_dot_at_the_start_of_a_line_is_doubled() {
    assert_eq!(
        dot_stuff(b".a\r\nb\r\n..c\r\n"),
        b"..a\r\nb\r\n...c\r\n".to_vec()
    );
    assert_eq!(dot_stuff(b"x"), b"x\r\n".to_vec());
}

#[test]
fn a_non_ascii_subject_is_encoded_in_short_words() {
    let line = subject_line(&"Grüße aus Köln ".repeat(12));
    assert!(line.starts_with("Subject: =?UTF-8?B?"));
    for word in line
        .trim_end()
        .trim_start_matches("Subject: ")
        .split("\r\n ")
    {
        assert!(
            word.len() <= 75,
            "an encoded word is {} characters",
            word.len()
        );
        assert!(word.starts_with("=?UTF-8?B?") && word.ends_with("?="));
    }
    assert_eq!(subject_line("Plain"), "Subject: Plain\r\n");
    assert!(subject_line("a =? b").starts_with("Subject: =?UTF-8?B?"));
}

#[test]
fn a_long_address_list_is_folded_between_addresses() {
    let many: Vec<String> = (0..12).map(|i| format!("person{i}@example.com")).collect();
    let line = address_line("To", &many);
    assert!(line.contains(",\r\n "));
    for part in line.split("\r\n") {
        assert!(part.len() <= 78, "a line is {} characters", part.len());
    }
}

#[test]
fn a_long_file_name_is_sent_in_short_segments() {
    let params = filename_params("filename", &"Übersicht-Ärger ".repeat(20));
    assert!(params[0].starts_with("filename=\""));
    assert!(
        params.len() > 2,
        "the long name needs more than one segment"
    );
    for param in &params[1..] {
        assert!(param.len() <= 80, "a segment is {} characters", param.len());
        assert!(param.is_ascii());
    }
}

#[test]
fn the_date_has_the_rfc_2822_shape() {
    let date = date_now();
    assert_eq!(date.len(), "Sat, 26 Dec 2026 10:00:00 +0000".len());
    assert!(date.ends_with(" +0000"));
    assert_eq!(date.as_bytes()[3], b',');
}

#[test]
fn a_reply_with_two_codes_is_refused() {
    assert!(line_code(b"250-x").is_some());
    assert!(assemble(&[b"250-x".to_vec(), b"451 y".to_vec()]).is_err());
}

fn pairs(list: &[(&str, v2_sdk::Val)]) -> Vec<(String, v2_sdk::Val)> {
    list.iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn text(value: &str) -> v2_sdk::Val {
    v2_sdk::Val::Text(value.to_owned())
}

#[test]
fn a_plain_loopback_relay_needs_no_login_and_a_remote_one_does() {
    let base = [
        ("host", text("127.0.0.1")),
        ("tls", text("none")),
        ("sender", text("noreply@example.com")),
    ];
    assert!(crate::settings::MailSettings::from_pairs(pairs(&base)).is_ok());
    let remote = [
        ("host", text("smtp.example.com")),
        ("sender", text("noreply@example.com")),
    ];
    assert!(
        crate::settings::MailSettings::from_pairs(pairs(&remote)).is_err(),
        "no login off this computer"
    );
}

#[test]
fn a_plain_connection_to_a_remote_host_is_refused() {
    let remote = [
        ("host", text("smtp.example.com")),
        ("tls", text("none")),
        ("sender", text("noreply@example.com")),
    ];
    assert!(crate::settings::MailSettings::from_pairs(pairs(&remote)).is_err());
}

#[test]
fn an_empty_host_and_an_unchecked_certificate_are_refused() {
    let empty = [("host", text("")), ("sender", text("noreply@example.com"))];
    assert!(crate::settings::MailSettings::from_pairs(pairs(&empty)).is_err());
    let unchecked = [
        ("host", text("smtp.example.com")),
        ("username", text("app")),
        ("password", text("pw")),
        ("sender", text("noreply@example.com")),
        ("verify_certificates", v2_sdk::Val::Bool(false)),
    ];
    assert!(crate::settings::MailSettings::from_pairs(pairs(&unchecked)).is_err());
}

#[test]
fn an_inbound_key_and_an_unknown_key_are_refused_and_null_counts_as_missing() {
    let inbound = [
        ("host", text("127.0.0.1")),
        ("sender", text("noreply@example.com")),
        ("inbound_secret", text("x")),
    ];
    assert!(crate::settings::MailSettings::from_pairs(pairs(&inbound)).is_err());
    let unknown = [
        ("host", text("127.0.0.1")),
        ("sender", text("noreply@example.com")),
        ("colour", text("red")),
    ];
    assert!(crate::settings::MailSettings::from_pairs(pairs(&unknown)).is_err());
    let read_by_nothing = [
        ("host", text("127.0.0.1")),
        ("sender", text("noreply@example.com")),
        ("secrets", text("password")),
    ];
    assert!(crate::settings::MailSettings::from_pairs(pairs(&read_by_nothing)).is_err());
    let with_null = [
        ("host", text("127.0.0.1")),
        ("sender", text("noreply@example.com")),
        ("username", v2_sdk::Val::Null),
        ("password", v2_sdk::Val::Null),
    ];
    assert!(crate::settings::MailSettings::from_pairs(pairs(&with_null)).is_ok());
}
