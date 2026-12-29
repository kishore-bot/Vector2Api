//! The messages and the rules of a socket.

use super::book::{Act, Book};
use super::message::{self, Incoming};

fn read(text: &str) -> Incoming {
    message::parse(text.as_bytes()).expect(text)
}

fn subscribe(id: &str) -> Incoming {
    read(&format!(r#"{{"id":"{id}","type":"subscribe","payload":{{"query":"subscription{{a}}"}}}}"#))
}

fn acked(most: usize) -> Book<u8> {
    let mut book = Book::new(most);
    assert!(matches!(book.on(read(r#"{"type":"connection_init"}"#)), Act::Ack));
    book
}

fn started(book: &mut Book<u8>, id: &str, handle: u8) -> u64 {
    let Act::Start { seq, .. } = book.on(subscribe(id)) else { panic!("{id} did not start") };
    book.hold(id, handle);
    seq
}

#[test]
fn what_is_no_message_of_the_protocol_is_refused() {
    let long = format!(r#"{{"id":"{}","type":"complete"}}"#, "a".repeat(129));
    for text in [
        "",
        "[]",
        "{}",
        r#"{"type":"connection_ack"}"#,
        r#"{"type":"next","id":"1"}"#,
        r#"{"type":"subscribe","payload":{}}"#,
        r#"{"type":"subscribe","id":1,"payload":{}}"#,
        r#"{"type":"subscribe","id":"","payload":{}}"#,
        r#"{"type":"subscribe","id":"1"}"#,
        r#"{"type":"subscribe","id":"1","payload":"{a}"}"#,
        r#"{"type":"connection_init","payload":7}"#,
        r#"{"type":"complete"}"#,
        long.as_str(),
    ] {
        assert!(message::parse(text.as_bytes()).is_none(), "{text}");
    }
    assert!(matches!(read(r#"{"type":"ping","payload":{"a":1}}"#), Incoming::Ping));
    assert!(matches!(read(r#"{"type":"pong","payload":null}"#), Incoming::Pong));
}

#[test]
fn a_token_in_connection_init_is_refused() {
    for payload in [
        r#"{"Authorization":"Bearer x"}"#,
        r#"{"authToken":"x"}"#,
        r#"{"access_token":"x"}"#,
        r#"{"token":"x"}"#,
        r#"{"headers":{"authorization":"Bearer x"}}"#,
    ] {
        let mut book: Book<u8> = Book::new(1);
        let init = read(&format!(r#"{{"type":"connection_init","payload":{payload}}}"#));
        assert!(matches!(book.on(init), Act::RefuseToken), "{payload}");
        assert!(!book.acked());
    }
    let mut book: Book<u8> = Book::new(1);
    let init = read(r#"{"type":"connection_init","payload":{"client":"web","token":null}}"#);
    assert!(matches!(book.on(init), Act::Ack));
}

#[test]
fn the_order_of_the_messages() {
    let mut book: Book<u8> = Book::new(2);
    assert!(matches!(book.on(read(r#"{"type":"ping"}"#)), Act::Pong));
    assert!(matches!(book.on(subscribe("1")), Act::Close(4401)));
    let mut book = acked(2);
    assert!(matches!(book.on(read(r#"{"type":"connection_init"}"#)), Act::Close(4429)));
    assert!(matches!(book.on(read(r#"{"id":"none","type":"complete"}"#)), Act::Nothing));
}

#[test]
fn one_id_runs_once_and_too_many_are_refused() {
    let mut book = acked(2);
    started(&mut book, "1", 1);
    assert!(matches!(book.on(subscribe("1")), Act::Close(4409)));
    started(&mut book, "2", 2);
    assert!(matches!(book.on(subscribe("3")), Act::Full(id) if id == "3"));
    // Completed by the client: stopped, and its place is free.
    assert!(matches!(book.on(read(r#"{"id":"1","type":"complete"}"#)), Act::Stop(1)));
    started(&mut book, "3", 3);
}

#[test]
fn an_operation_that_was_completed_says_nothing_more() {
    let mut book = acked(2);
    let first = started(&mut book, "1", 1);
    assert!(matches!(book.on(read(r#"{"id":"1","type":"complete"}"#)), Act::Stop(1)));
    let second = started(&mut book, "1", 2);
    // The end of the first one must not free the id of the second.
    assert!(!book.done("1", first));
    assert!(matches!(book.on(subscribe("1")), Act::Close(4409)));
    assert!(book.done("1", second));
    started(&mut book, "1", 3);
}

#[test]
fn the_messages_of_the_server_are_json() {
    let said = [
        message::ack(),
        message::pong(None),
        message::pong(Some("use the \"header\"")),
        message::next("a\"b", br#"{"data":{"x":1}}"#),
        message::error("1", r#"[{"message":"no"}]"#),
        message::complete("1"),
    ];
    for one in said {
        serde_json::from_slice::<serde_json::Value>(&one).expect("JSON");
    }
}
