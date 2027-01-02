//! The results of tools are made to fit the input of the next model call.

use v2_sdk::Val;

use super::*;
use crate::fit::Input;
use crate::memo::State;
use crate::quote::{self, HEADING};

const GET: (&str, &str) = ("Orders__get", r#"{"id":"7"}"#);

fn limited(most: usize) -> Agent {
    Agent { input: Some(Input { most, redacts: false }), ..agent() }
}

/// What the gateway counts of these messages, with no tools.
fn counted(messages: &Val) -> (usize, Vec<String>) {
    let text = |value: &Val| match value {
        Val::Text(text) => text.clone(),
        _ => String::new(),
    };
    let (mut total, mut results) = (32, Vec::new());
    let Val::List(messages) = messages else { panic!("messages") };
    for message in messages {
        let Val::List(fields) = message else { panic!("message") };
        match fields.as_slice() {
            [_, body, _] => total += text(body).len() + 16,
            [kind, Val::List(items)] => {
                for item in items {
                    let Val::List(parts) = item else { panic!("item") };
                    let body = text(&parts[2]);
                    total += body.len() + 16;
                    if text(kind) == "results" {
                        results.push(body);
                    }
                }
            }
            _ => panic!("message"),
        }
    }
    (total, results)
}

#[test]
fn one_full_result_is_cut_and_the_run_goes_on() {
    block_on(async {
        let world = World::new([calls(&[GET]), answer("done")]);
        "x".repeat(9000).clone_into(&mut world.fake.data.borrow_mut());
        let run = world.run().start(&ann(), &limited(8192), "show order 7", "t").await.expect("run");
        assert_eq!(run.state, State::Done);
        let (total, results) = counted(&world.fake.asked.borrow()[1]);
        assert!(total <= 8192 && total > 8000, "{total}");
        assert!(results[0].starts_with(HEADING) && results[0].contains("bytes left out]"), "{}", results[0]);
        // The stored run keeps the whole result, so a resumed run reads the same.
        assert!(run.body.turns[0].results[0].text.len() > 8192);
    });
}

#[test]
fn older_results_are_cut_first() {
    block_on(async {
        let world = World::new([calls(&[GET, GET, GET]), answer("done")]);
        "y".repeat(3000).clone_into(&mut world.fake.data.borrow_mut());
        let run = world.run().start(&ann(), &limited(5000), "show order 7", "t").await.expect("run");
        assert_eq!(run.state, State::Done);
        let (total, results) = counted(&world.fake.asked.borrow()[1]);
        assert!(total <= 5000, "{total}");
        let sizes: Vec<usize> = results.iter().map(String::len).collect();
        assert!(sizes[0] <= 512 && sizes[1] < sizes[2] && sizes[2] == run.body.turns[0].results[2].text.len(), "{sizes:?}");
    });
}

#[test]
fn a_cut_stays_quoted_at_a_character_border() {
    let data = "\u{1f600}\"\\\n".repeat(500);
    let whole = quote::result("Orders.get", 200, &data, 100_000);
    for most in 400..440 {
        let made = quote::shorter(&whole, most, false).expect("cut");
        assert!(made.len() <= most, "{most}: {}", made.len());
        let line = made.strip_prefix(HEADING).expect("heading").trim_end();
        let read: serde_json::Value = serde_json::from_str(line).expect("one line of JSON");
        let kept = read["data"].as_str().expect("data");
        assert!(data.starts_with(kept));
        let left = format!("[cut: {} of {} bytes left out]", data.len() - kept.len(), data.len());
        assert_eq!((read["cut"].as_bool(), read["mark"].as_str()), (Some(true), Some(left.as_str())));
    }
}

#[test]
fn a_cut_for_a_profile_that_redacts_leaves_no_half_address() {
    let data = "write to john.smith@example.com or +49 170 1234567, ".repeat(20);
    let whole = quote::result("Orders.get", 200, &data, 100_000);
    for most in 300..420 {
        let made = quote::shorter(&whole, most, true).expect("cut");
        let line = made.strip_prefix(HEADING).expect("heading").trim_end();
        let read: serde_json::Value = serde_json::from_str(line).expect("json");
        let kept = read["data"].as_str().expect("data");
        let next = &data[kept.len()..];
        let half = ["ohn.smith", "mith@", "@example", "example.com", "xample.com", ".com", "170 ", "1234567", "234567"];
        assert!(!half.iter().any(|part| next.starts_with(part)), "{kept:?}");
    }
}

#[test]
fn a_refusal_is_never_cut_and_too_much_ends_the_run_as_before() {
    block_on(async {
        let world = World::new([calls(&[("Users__delete", "{}")]), answer("no")]);
        let run = world.run().start(&ann(), &limited(200), "delete", "t").await.expect("run");
        assert_eq!(run.state, State::Done);
        let (total, results) = counted(&world.fake.asked.borrow()[1]);
        assert!(total > 200, "the gateway refuses this, as before");
        assert_eq!(results, ["Refused: you were not given this tool."]);
    });
}

#[test]
fn a_cut_for_a_profile_that_redacts_leaves_no_half_of_a_number_with_a_slash() {
    let data = "call 030/123456 now. ".repeat(40);
    let whole = quote::result("Orders.get", 200, &data, 100_000);
    for most in 300..400 {
        let made = quote::shorter(&whole, most, true).expect("cut");
        let line = made.strip_prefix(HEADING).expect("heading").trim_end();
        let read: serde_json::Value = serde_json::from_str(line).expect("json");
        let kept = read["data"].as_str().expect("data");
        let next = &data[kept.len()..];
        assert!(!["30/", "0/1", "/12", "123456", "23456"].iter().any(|part| next.starts_with(part)), "{kept:?}");
    }
}
