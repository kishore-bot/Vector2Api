//! Stop: what came stays in the talk, and nothing of the stopped run comes later.

use std::sync::mpsc;

use super::Server;
use crate::run::live::Told;

fn line(text: &str) -> Told {
    Told::Line { line: text.to_owned(), error: false }
}

fn asked(server: &mut Server, question: &str) -> u64 {
    server.chat.test_ask(question)
}

#[test]
fn stop_keeps_what_came_and_late_lines_are_ignored() {
    let (events, _waiting) = mpsc::sync_channel(8);
    let mut server = Server::new(Box::new(std::io::sink()), events);
    let first = asked(&mut server, "one");
    server.chat_told(first, line(r#"{"piece":"half"}"#));
    server.chat_stop();
    server.chat_told(first, line(r#"{"piece":" more"}"#));
    server.chat_told(first, line(r#"{"format":1,"answer":"late"}"#));
    server.chat_told(first, Told::Ended(1));
    let turns = server.chat.turns().to_vec();
    assert_eq!(turns[1], ("assistant".to_owned(), "half\n\n(stopped here)".to_owned()));
    assert!(turns.len() == 2 && !server.chat.running());

    let second = asked(&mut server, "two");
    server.chat_told(first, line(r#"{"format":1,"answer":"late"}"#));
    server.chat_told(second, line(r#"{"format":1,"answer":"whole","status":{"configured":true}}"#));
    assert_eq!(server.chat.turns()[3].1, "whole");
    server.chat_new();
    assert!(server.chat.turns().is_empty());
}
