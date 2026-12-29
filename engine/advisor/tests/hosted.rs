//! Vector2 AI, with our server as a small server on this computer. Nothing goes out
//! without a yes, and never a key or source code.

#![cfg(unix)]

mod common;

use serde_json::{Value, json};
use v2_advisor::{Args, Talk, advise, chat};
use v2_studio_format::Advise;

use crate::common::{App, KEY, Reply, ROUTE, serve};

fn lines(values: &[Value]) -> Reply {
    (200, values.iter().map(|one| format!("{one}\n")).collect(), 0)
}

fn explained() -> Reply {
    let answer = json!({"summary": "one problem", "problems": [{"n": 1, "why": "because", "ideas": ["do this"]}], "ideas": []}).to_string();
    let (one, two) = answer.split_at(20);
    lines(&[json!({"text": one}), json!({"text": two}), json!({"end": "complete", "used": 120})])
}

fn app(url: &str) -> App {
    let app = App::new("vector2", url, "");
    std::fs::write(app.path().join("vector.toml"), format!("[advisor]\nprovider = \"vector2\"\nbase_url = \"{url}\"\ntimeout = 1\n")).unwrap();
    app
}

fn allow(app: &App, yes: bool) -> Advise {
    advise(&Args { allow: Some(yes), ..app.args() }, None)
}

fn question(text: &str) -> Talk {
    Talk { key: Some(KEY.into()), question: text.into(), talk: vec![("user".into(), "before".into()), ("assistant".into(), "then".into())] }
}

fn talk(app: &App, text: &str) -> (Advise, String) {
    let mut told = String::new();
    let answer = chat(&app.args(), &question(text), &mut |part| told.push_str(part));
    (answer, told)
}

#[test]
fn nothing_goes_out_without_a_yes() {
    let (url, seen) = serve(vec![explained()]);
    let app = app(&url);
    let answer = app.ask();
    assert_eq!((answer.error, answer.problems.len(), answer.status.configured), (None, 2, false));
    assert!(answer.notes.join("\n").contains("--allow") && answer.status.notice.is_some(), "{:?}", answer.notes);
    assert!(talk(&app, "why?").0.error.unwrap().contains("--allow"));
    // What would go can be read before the yes.
    let shown = advise(&Args { show: true, ..app.args() }, None).sent.expect("the text");
    assert!(shown.starts_with(&format!("POST {url}/advise\n")) && shown.contains(ROUTE), "{shown}");
    assert!(seen.lock().unwrap().is_empty());

    assert!(allow(&app, true).status.configured);
    assert_eq!(app.ask().summary, "one problem");
    assert!(allow(&app, false).status.notice.is_some());
    assert!(!app.ask().status.configured);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_yes_is_for_this_address_only() {
    let (url, _) = serve(Vec::new());
    let app = app(&url);
    allow(&app, true);
    std::fs::write(app.path().join("vector.toml"), "[advisor]\nprovider = \"vector2\"\nbase_url = \"http://127.0.0.1:9/other\"\n").unwrap();
    assert!(app.ask().status.notice.is_some());
}

#[test]
fn no_key_no_source_and_only_the_form_of_version_1() {
    let (url, seen) = serve(vec![explained(), lines(&[json!({"text": "limit "}), json!({"text": "it"}), json!({"end": "complete", "used": 7})])]);
    let app = app(&url);
    std::fs::write(app.path().join("app.py"), "x = 'source-4711'\n").unwrap();
    allow(&app, true);
    // `ask` hands over a key, as the editor does with the one it keeps.
    let answer = app.ask();
    assert_eq!((answer.problems[0].why.as_str(), answer.status.used), ("because", 120));
    let (answer, told) = talk(&app, "how do I fix problem 1?");
    assert_eq!((answer.error, answer.answer.as_str(), told.as_str()), (None, "limit it", "limit it"));
    let seen = seen.lock().unwrap();
    for (head, body) in seen.iter() {
        assert!(!format!("{head}{body}").contains(KEY) && !head.to_ascii_lowercase().contains("authorization"), "{head}");
        assert!(!body.contains("source-4711") && !body.contains("row-value-4711"), "{body}");
        let form: Value = serde_json::from_str(body).unwrap();
        let mut words: Vec<&String> = form.as_object().unwrap().keys().collect();
        words.sort();
        assert_eq!(words, ["kind", "problems", "question", "routes", "talk", "v"]);
    }
    assert!(seen[1].1.contains("\"talk\":[[\"user\",\"before\"],[\"assistant\",\"then\"]]"), "{}", seen[1].1);
    // The tests of the server read these two.
    if let Ok(folder) = std::env::var("V2_WIRE") {
        for (name, (_, body)) in ["advise.json", "ask.json"].iter().zip(seen.iter()) {
            std::fs::write(std::path::Path::new(&folder).join(name), body).unwrap();
        }
    }
}

#[test]
fn when_it_cannot_answer_the_words_of_the_engine_stay_and_it_is_not_asked_twice() {
    let (url, seen) = serve(vec![
        (402, "{}".into(), 0), (429, "{}".into(), 0), (503, "{}".into(), 0),
        lines(&[json!({"error": "busy"})]), lines(&[json!({"text": "half"})]),
    ]);
    let app = app(&url);
    allow(&app, true);
    for word in ["used up", "one minute", "closed", "busy", "cut"] {
        let answer = app.ask();
        assert_eq!((answer.error, answer.problems.len()), (None, 2), "{word}");
        assert!(answer.notes.join("\n").contains(word), "{word}: {:?}", answer.notes);
    }
    assert_eq!(seen.lock().unwrap().len(), 5);
    std::fs::write(app.path().join("vector.toml"), "[advisor]\nprovider = \"vector2\"\nbase_url = \"http://127.0.0.1:1\"\n").unwrap();
    allow(&app, true);
    assert!(app.ask().notes.join("\n").contains("cannot be reached"));
}

#[test]
fn never_in_release_and_never_when_it_is_off() {
    let (url, seen) = serve(vec![explained()]);
    let app = app(&url);
    allow(&app, true);
    assert!(advise(&Args { flavor: "release".into(), ..app.args() }, None).error.unwrap().contains("release"));
    for own in ["[advisor]\nprovider = \"off\"\n", "[app]\nname = \"x\"\n"] {
        std::fs::write(app.path().join("vector.toml"), own).unwrap();
        // It is not open yet: without an address nobody is asked.
        assert!(!app.ask().status.configured && allow(&app, true).error.is_some(), "{own}");
    }
    assert!(seen.lock().unwrap().is_empty());
}
