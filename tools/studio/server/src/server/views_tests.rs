//! The tabs "App" and "Logs" as the page sees them.

use std::io::{self, Write};
use std::sync::{Arc, Mutex, mpsc};

use serde_json::json;

use super::Server;
use crate::run::live::Told;

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("sink").extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn server() -> (Server, impl FnMut() -> String) {
    let written = Arc::new(Mutex::new(Vec::new()));
    let (events, waiting) = mpsc::sync_channel(64);
    // Held, so a ticker stays connected.
    std::mem::forget(waiting);
    let server = Server::new(Box::new(Sink(written.clone())), events);
    // What was written since the last look, without the lines for the output.
    let said = move || {
        let all = std::mem::take(&mut *written.lock().expect("sink"));
        let all = String::from_utf8_lossy(&all).into_owned();
        let parts = all.split("Content-Length:").filter(|one| one.contains("v2/studio/patch"));
        parts.collect()
    };
    (server, said)
}

fn line(server: &mut Server, text: &str) {
    server.app_told(0, Told::Line { line: text.to_owned(), error: true });
}

const SECOND: &str = r#"{"format":1,"second":{"workers":1,"requests":1,"per_worker":[{"pid":41,"memory_bytes":1048576}]}}"#;

#[test]
fn nothing_goes_to_the_page_while_the_tab_is_closed_and_new_lines_are_appended() {
    let (mut server, mut said) = server();
    line(&mut server, "first");
    server.pulse_told(0, Told::Line { line: SECOND.into(), error: false });
    server.tick();
    server.show_logs();
    server.show_app();
    assert_eq!(said(), "", "no tab is open");
    server.studio_event(&json!({"type": "tab", "name": "logs"}));
    let all = said();
    assert!(all.contains("\"region\":\"loglines\"") && all.contains("first") && all.contains("App started (pid 41)"));
    server.tick();
    assert_eq!(said(), "", "nothing is new");
    line(&mut server, "second");
    server.tick();
    let more = said();
    assert!(more.contains("\"append\":\"loglines\"") && more.contains("second") && !more.contains("first"), "{more}");

    server.studio_event(&json!({"type": "log_pause"}));
    said();
    line(&mut server, "third");
    server.tick();
    assert_eq!(said(), "", "paused");
    server.studio_event(&json!({"type": "log_pause"}));
    assert!(said().contains("third"));

    server.studio_event(&json!({"type": "log_query", "text": "third", "keep": true}));
    let filtered = said();
    assert!(filtered.contains("third") && !filtered.contains("second") && filtered.contains("<option"));
    server.studio_event(&json!({"type": "log_query", "text": "tag:x"}));
    let wrong = said();
    assert!(wrong.contains("The keys are") && !wrong.contains("loglines"), "{wrong}");
    server.studio_event(&json!({"type": "tab", "name": "routes"}));
    line(&mut server, "third again");
    server.tick();
    assert_eq!(said(), "");
}

#[test]
fn the_app_tab_gets_its_parts_and_only_changes() {
    let (mut server, mut said) = server();
    server.studio_event(&json!({"type": "tab", "name": "app"}));
    let first = said();
    assert!(first.contains("Press Run") && first.contains("\"region\":\"requests\""), "{first}");
    server.tick();
    assert_eq!(said(), "", "nothing changed");
    server.studio_event(&json!({"type": "app_pause"}));
    said();
    server.pulse_told(0, Told::Line { line: SECOND.into(), error: false });
    server.tick();
    // An empty part is filled once, then it stands still.
    assert!(said().contains("\"region\":\"charts\""));
    server.pulse_told(0, Told::Line { line: SECOND.replace("41", "42"), error: false });
    server.tick();
    assert_eq!(said(), "", "paused");
    server.studio_event(&json!({"type": "app_pause"}));
    let next = said();
    assert!(next.contains("\"region\":\"charts\"") && !next.contains("\"region\":\"requests\""), "{next}");
}

#[test]
fn pulse_that_is_off_is_not_called_too_old_and_the_next_start_asks_again() {
    let (mut server, _said) = server();
    let off = "error: vector.toml [pulse] enabled is not true, so nothing is recorded";
    server.pulse_told(0, Told::Line { line: off.into(), error: true });
    assert!(server.app_tab.pulse_off);
    server.pulse_told(0, Told::Ended(1));
    assert!(!server.missing.contains_key("pulse"));
    server.missing.insert("pulse", "old".into());
    line(&mut server, "restarted in 5 ms: vector.toml changed");
    assert!(!server.app_tab.pulse_off && !server.missing.contains_key("pulse"));
    assert!(server.app_tab.reload.is_some());
}

#[test]
fn a_question_about_an_error_is_filled_in_and_not_sent() {
    let (mut server, mut said) = server();
    let failed = format!(
        r#"{{"timestamp":"t","level":"ERROR","logger":"shop","message":"failed","exception":"{}KeyError: lost"}}"#,
        "a line\\n".repeat(900)
    );
    line(&mut server, &failed);
    server.studio_event(&json!({"type": "log_ask", "line": "1"}));
    let asked = said();
    assert!(asked.contains("\"fill\":\"question\"") && asked.contains("KeyError: lost"));
    assert!(asked.contains("\"focus_key\":\"ai_connect\""), "no AI is connected");
    assert!(!server.chat.running());
}

const REQUEST: &str = r#"{"format":1,"request":{"route":"/a","time_ms":2.0,"ended_ms":5,"request_id":"ab1"}}"#;

#[test]
fn inspect_shows_only_exact_lines_only_while_open_and_not_for_release() {
    let (mut server, mut said) = server();
    server.pulse_told(0, Told::Line { line: REQUEST.into(), error: false });
    for (id, message) in [("ab1", "mine"), ("ab12", "other")] {
        let wire = json!({"timestamp": "t", "level": "INFO", "logger": "a", "message": message, "request_id": id});
        line(&mut server, &wire.to_string());
    }
    server.tick();
    server.show_inspect();
    assert_eq!(said(), "", "the tab is closed");
    server.studio_event(&json!({"type": "tab", "name": "inspect"}));
    assert!(said().contains("/a"));
    server.studio_event(&json!({"type": "inspect_request", "number": "1"}));
    let one = said();
    assert!(one.contains("mine") && !one.contains("other"), "{one}");
    server.settings.flavor = "release".into();
    server.studio_event(&json!({"type": "tab", "name": "inspect"}));
    let refused = said();
    assert!(refused.contains("only with the flavor dev") && !refused.contains("/a"), "{refused}");
    assert!(refused.contains("\"region\":\"inspectone\""), "the chosen request is taken off the page");
}

#[test]
fn the_database_part_reads_nothing_while_closed_and_refuses_release() {
    let (mut server, mut said) = server();
    server.studio_event(&json!({"type": "inspect_part", "part": "database"}));
    server.studio_event(&json!({"type": "inspect_db", "do": "refresh"}));
    assert_eq!(said(), "", "the tab is closed");
    server.settings.flavor = "release".into();
    server.studio_event(&json!({"type": "tab", "name": "inspect"}));
    let refused = said();
    assert!(refused.contains("only with the flavor dev") && refused.contains("\"region\":\"inspectdb\""), "{refused}");
}
