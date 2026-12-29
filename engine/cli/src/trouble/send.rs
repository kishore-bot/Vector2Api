//! `vector2 report --send`: to the maker's own server, after the developer has read
//! the text and typed yes. Never without a terminal, so no program can say it.

use std::io::{BufRead, IsTerminal, Write};

use serde_json::{Value, json};
use v2_faults::Whose;

use super::Facts;

const MOST_WORDS: usize = 1_000;

/// The form of version 1: numbers, fixed words and places inside the engine.
fn form(facts: &Facts, words: &str) -> Value {
    let faults: Vec<Value> = facts
        .faults
        .iter()
        .filter(|one| matches!(one.fault.whose, Whose::Engine | Whose::Module))
        .take(20)
        .map(|one| {
            json!({"kind": one.fault.kind, "whose": one.fault.whose, "places": one.fault.places, "version": one.fault.version,
                   "count": one.count, "first": one.first, "last": one.last})
        })
        .collect();
    let speed = facts.speed.as_ref().ok().map(|speed| {
        let routes: Vec<Value> = speed
            .routes
            .iter()
            .map(|one| json!({"method": one.method, "requests": one.requests, "errors": one.errors, "p50": one.p50, "p95": one.p95}))
            .collect();
        json!({"workers": speed.workers, "per_second": speed.per_second, "in_flight": speed.in_flight, "memory_mib": speed.memory_mib,
               "cpu_percent": speed.cpu_percent, "requests": speed.requests, "errors": speed.errors, "routes": routes, "halves": speed.halves})
    });
    json!({"v": 1, "note": words, "engine": facts.engine, "python": facts.python, "system": facts.system, "processors": facts.processors,
           "flavor": facts.flavor, "settings": facts.settings, "modules": facts.modules, "faults": faults, "speed": speed})
}

fn line(question: &str) -> Option<String> {
    print!("{question}");
    std::io::stdout().flush().ok()?;
    let mut said = String::new();
    std::io::stdin().lock().read_line(&mut said).ok().filter(|read| *read > 0)?;
    Some(said.trim().chars().filter(|c| !c.is_control()).take(MOST_WORDS).collect())
}

/// `address`: of the server, without a last `/`. None: it is not open.
pub(super) fn send(facts: &Facts, address: Option<&str>) -> Result<(), String> {
    let address = address.ok_or("sending is not open yet. Paste the text into an issue instead")?;
    if !std::io::stdin().is_terminal() {
        return Err("--send asks for a yes, so it needs a terminal. Nothing was sent".into());
    }
    let host = address.split('/').nth(2).unwrap_or_default();
    println!("\nThis text would go to {host}, the server of the maker of Vector2API. There is no account and no name in it.");
    let words = line("What did you do before it happened? One line, or Enter for nothing.\nNo names, keys or data of people, please: ").ok_or("nothing was sent")?;
    let answer = line("Send it? Type yes: ").unwrap_or_default();
    if !answer.eq_ignore_ascii_case("yes") && !answer.eq_ignore_ascii_case("y") {
        println!("Nothing was sent.");
        return Ok(());
    }
    let status = v2_advisor::post_json(&format!("{address}/report"), &form(facts, &words).to_string())?;
    match status {
        200 => {
            println!("Sent. Thank you.");
            Ok(())
        }
        426 => Err("the server needs a newer Vector2API. Nothing was kept".into()),
        429 => Err("enough reports for today. Nothing was kept; try tomorrow or open an issue".into()),
        _ => Err(format!("the server did not take it (status {status}). Paste the text into an issue instead")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use v2_faults::{Fault, Seen, Whose};

    use super::super::{Facts, speed};
    use super::form;

    #[test]
    fn the_form_holds_no_failure_of_the_app() {
        let seen = |kind: &str, whose| Seen {
            fault: Fault { kind: kind.into(), whose, places: vec!["vector2/jobs/run.py:41 start".into(), "app".into()], version: "2.0.0-beta.2".into() },
            count: 3, first: 1_767_000_000, last: 1_767_000_060,
        };
        let slot = |p95: f64| json!({"requests": 200, "p95_ms": p95});
        let facts = Facts {
            engine: "2.0.0-beta.2".into(), python: "3.15.3".into(), system: "linux x86_64".into(), processors: 8, flavor: "dev".into(),
            settings: vec!["event loop = uvloop".into()], modules: vec!["db".into(), "and 1 of the app".into()],
            faults: vec![seen("TypeError", Whose::Engine), seen("module call failed", Whose::Module), seen("SecretError", Whose::App)],
            speed: Ok(speed::of(&json!({"workers": 1, "routes": [{"method": "GET", "route": "/patients", "requests": 400, "p95_ms": 9.0}], "series": [slot(2.0), slot(8.0)]}))),
        };
        let form = form(&facts, "I pressed save");
        assert_eq!(form["faults"].as_array().map(Vec::len), Some(2));
        let text = form.to_string();
        assert!(!text.contains("SecretError") && !text.contains("patients"), "{text}");
        // The tests of the server read it.
        if let Ok(folder) = std::env::var("V2_WIRE") {
            std::fs::write(std::path::Path::new(&folder).join("report.json"), text).unwrap();
        }
    }
}
