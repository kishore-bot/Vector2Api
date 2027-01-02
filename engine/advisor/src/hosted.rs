//! Vector2 AI: the model behind our own small server, for who has no key. It is
//! asked only after a yes that is kept on this computer, and it never gets source
//! code, a secret or a key. The form of version 1 is the whole of what goes out.

use std::time::Duration;

use serde_json::{Value, json};
use v2_config::AdvisorSettings;
use v2_llm::kind::Kind;

use crate::ask::{Answered, Refused, Request};
use crate::http::{Failure, Piece, stream};
use crate::store::Store;

/// Raised when more would be sent than somebody said yes to.
const CONSENT: u64 = 1;
/// The server takes 96 KiB.
const MOST_BODY: usize = 90 * 1024;

/// What a person reads before the first question.
pub(crate) fn notice(settings: &AdvisorSettings) -> String {
    let host = settings.base_url.split('/').nth(2).unwrap_or_default();
    format!(
        "Vector2 AI is built in and free, but it was not allowed for this app yet. To {host}, which asks Google \
         Gemini, go: the problems of `vector2 check`, your routes (path, handler, who may enter) and your \
         questions. Never source code, rows, secrets or keys. Our server stores no question."
    )
}

pub(crate) fn allowed(store: &Store, settings: &AdvisorSettings) -> bool {
    store.consent().is_some_and(|given| given["host"] == settings.base_url.as_str() && given["text"] == CONSENT)
}

pub(crate) fn allow(store: &Store, settings: &AdvisorSettings, yes: bool) -> Result<(), String> {
    store.keep_consent(yes.then(|| json!({"host": settings.base_url, "text": CONSENT})))
}

fn cut(value: &mut Value, most: usize) {
    if let Value::String(text) = value
        && let Some((at, _)) = text.char_indices().nth(most)
    {
        text.truncate(at);
    }
}

/// `data`: the problems and routes of `prompt::data`; its files are left behind here.
pub(crate) fn request(settings: &AdvisorSettings, mut data: Value, talk: &[(String, String)], question: &str) -> Request {
    let mut take = |name: &str| data[name].as_array_mut().map(std::mem::take).unwrap_or_default();
    let (mut problems, mut routes) = (take("problems"), take("routes"));
    for one in problems.iter_mut().chain(&mut routes) {
        for (word, most) in [("at", 400), ("path", 400), ("handler", 300), ("permission", 200), ("code", 100)] {
            if let Some(value) = one.get_mut(word) {
                cut(value, most);
            }
        }
        for word in ["tables", "events"] {
            if let Some(Value::Array(names)) = one.get_mut(word) {
                names.truncate(50);
            }
        }
    }
    let kind = if question.is_empty() { "advise" } else { "ask" };
    loop {
        let form = json!({"v": 1, "kind": kind, "problems": problems, "routes": routes, "question": question, "talk": talk});
        let body = form.to_string().into_bytes();
        let shorter = if routes.len() > 10 { &mut routes } else { &mut problems };
        if body.len() <= MOST_BODY || shorter.len() < 2 {
            let time = Duration::from_secs(settings.timeout);
            return Request { url: format!("{}/advise", settings.base_url), body, headers: Vec::new(), kind: Kind::Gemini, time, hosted: true };
        }
        shorter.truncate(shorter.len() / 2);
    }
}

fn refusal(status: u16) -> &'static str {
    match status {
        402 => "the free answers of today are used up. Ask tomorrow, or connect an AI of your own",
        413 => "the question is too long. Ask a shorter one",
        426 => "it needs a newer Vector2API",
        429 => "too many questions in one minute. Wait a moment",
        _ => "it is closed at the moment. Ask later, or connect an AI of your own",
    }
}

fn refused(why: &str, charge: bool) -> Refused {
    Refused { text: format!("Vector2 AI: {why}"), charge }
}

/// Never asked twice by itself: each try costs somebody else's money.
pub(crate) fn send(request: &Request, told: &mut dyn FnMut(&str)) -> Result<Answered, Refused> {
    let mut rest = Vec::new();
    let mut said = String::new();
    let mut end = None;
    let mut line = |bytes: &[u8]| -> bool {
        let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
            return bytes.iter().all(u8::is_ascii_whitespace);
        };
        if let Some(text) = value["text"].as_str() {
            said.push_str(text);
            told(text);
        }
        if value.get("end").is_some() || value.get("error").is_some() {
            end = Some(value);
        }
        end.is_none()
    };
    let piece: &mut Piece<'_> = &mut |bytes| {
        rest.extend_from_slice(bytes);
        while let Some(at) = rest.iter().position(|byte| *byte == b'\n') {
            let whole: Vec<u8> = rest.drain(..=at).collect();
            if !line(&whole) {
                return false;
            }
        }
        true
    };
    let (status, _) = stream(&request.url, &request.headers, &request.body, request.time, piece)
        .map_err(|failure| match failure {
            Failure::Connect(_) => refused("it cannot be reached. Check your connection, or connect an AI of your own", false),
            _ => refused("the answer did not come through. The question may have arrived", false),
        })?;
    if status != 200 {
        return Err(refused(refusal(status), false));
    }
    match end {
        Some(end) if end["end"] == "complete" => Ok(Answered { text: said, used: end["used"].as_u64().unwrap_or(0) }),
        Some(end) if end["error"] == "refused" => Err(refused("it does not answer this question", true)),
        Some(end) if end.get("error").is_some() => Err(refused("it is busy. Ask again in a moment", false)),
        _ => Err(refused("the answer was cut. Ask a shorter question", true)),
    }
}
