//! A key of the editor goes only to the address it was stored for.

#![cfg(unix)]

mod common;

use v2_advisor::{Talk, advise, chat};
use v2_config::Vault;
use v2_studio_format::Advise;

use crate::common::{App, KEY, good, said, serve};

/// The editor hands over the key and, on a line of its own, its address.
fn handed(address: &str) -> Option<String> {
    Some(format!("{KEY}\n{address}"))
}

fn refused(answer: &Advise, host: &str) {
    let error = answer.error.clone().unwrap_or_default();
    let want = format!("The address of the AI in vector.toml has changed to {host}. Connect it again if you trust it.");
    assert_eq!(error, want);
    assert!(!serde_json::to_string(answer).unwrap().contains(KEY));
}

#[test]
fn a_key_for_another_address_is_not_sent() {
    let (url, seen) = serve(vec![said("openai", &good(serde_json::json!([])))]);
    let host = url.split('/').nth(2).unwrap();
    let app = App::new("openai", &url, "");
    refused(&advise(&app.args(), handed("https://api.openai.com/v1")), host);
    let talk = Talk { key: handed("https://api.openai.com/v1"), question: "hi".into(), talk: Vec::new() };
    refused(&chat(&app.args(), &talk, &mut |_| {}), host);
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_key_for_this_address_is_sent() {
    let (url, seen) = serve(vec![said("openai", &good(serde_json::json!([])))]);
    let app = App::new("openai", &url, "");
    let answer = advise(&app.args(), handed(&url));
    assert_eq!(answer.error, None);
    assert_eq!(serde_json::to_value(&answer.status).unwrap()["address"], url.as_str());
    let head = seen.lock().unwrap()[0].0.clone();
    assert!(head.contains(&format!("Bearer {KEY}")), "{head}");
}

/// An app whose key is a secret of the vault, as `vector2 secrets set` keeps it.
fn with_vault(url: &str) -> App {
    let app = App::new("openai", url, "key = \"advisor.key\"\n");
    let mut vault = Vault::open(app.path(), "dev").unwrap();
    vault.init().unwrap();
    vault.set("advisor.key", KEY).unwrap();
    app
}

/// As after a `git pull` that changed `vector.toml`.
fn moved(app: &App, from: &str, to: &str) {
    let path = app.path().join("vector.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(from));
    std::fs::write(path, text.replace(from, to)).unwrap();
}

#[test]
fn the_key_of_the_vault_does_not_follow_a_changed_address_by_itself() {
    let reply = || said("openai", &good(serde_json::json!([])));
    let (old, first) = serve(vec![reply(), reply()]);
    let (new, second) = serve(vec![reply(), reply()]);
    let app = with_vault(&old);
    // Without a terminal the first address is not taken by itself either.
    let error = advise(&app.args(), None).error.unwrap_or_default();
    assert!(error.contains(&format!("would be sent to {old}, for the first time")), "{error}");
    assert!(first.lock().unwrap().is_empty());
    // As after the yes at a terminal.
    let kept = app.path().join(".vector/advisor/address-dev.txt");
    std::fs::write(kept, &old).unwrap();
    assert_eq!(advise(&app.args(), None).error, None);
    moved(&app, &old, &new);
    // No terminal: it is refused with the words that would be asked.
    let want = format!("The address of the AI has changed from {old} to {new}.");
    for answer in [advise(&app.args(), None), chat(&app.args(), &Talk { key: None, question: "hi".into(), talk: Vec::new() }, &mut |_| {})] {
        let error = answer.error.clone().unwrap_or_default();
        assert!(error.starts_with(&want), "{error}");
        assert!(!serde_json::to_string(&answer).unwrap().contains(KEY));
    }
    assert!(second.lock().unwrap().is_empty(), "nothing is sent");
    moved(&app, &new, &old);
    assert_eq!(chat(&app.args(), &Talk { key: None, question: "again".into(), talk: Vec::new() }, &mut |_| {}).error, None);
    assert_eq!(first.lock().unwrap().len(), 2);
}
