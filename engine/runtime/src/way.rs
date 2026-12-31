//! The way of one request through the checks, for `vector2 call` in dev: what was
//! passed, and what refused it with its reason. The answer itself stays the same; the
//! way goes out in a header that only a caller of this computer gets who asks for it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use http::header::{FORWARDED, HeaderName, HeaderValue};
use http::{HeaderMap, StatusCode};
use serde::Serialize;
use v2_core::{Error, Response};

use crate::app::App;
use crate::grant::Grant;
use crate::request::Head;
use crate::route::Route;
use crate::service::Reply;

/// Asks for the way, with any value, and carries it.
pub const WAY: HeaderName = HeaderName::from_static("vector2-way");
const FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
/// A header of an answer stays small.
const MOST_SAID: usize = 300;

#[derive(Debug, Serialize)]
struct Step {
    step: &'static str,
    ok: bool,
    said: String,
    ms: f64,
}

#[derive(Debug)]
struct Steps {
    done: Vec<Step>,
    /// What runs now: an answer that comes meanwhile is its.
    now: Option<&'static str>,
    last: Instant,
}

/// The steps of one request, in their order.
#[derive(Debug)]
pub struct Way(Mutex<Steps>);

impl Way {
    fn new() -> Self {
        Self(Mutex::new(Steps { done: Vec::new(), now: None, last: Instant::now() }))
    }

    fn steps(&self) -> MutexGuard<'_, Steps> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, step: &'static str, ok: bool, said: String) {
        let mut steps = self.steps();
        let now = Instant::now();
        let ms = (now - steps.last).as_secs_f64() * 1000.0;
        let said = said.chars().take(MOST_SAID).collect();
        steps.done.push(Step { step, ok, said, ms });
        (steps.last, steps.now) = (now, None);
    }

    pub fn passed(&self, step: &'static str, said: impl Into<String>) {
        self.add(step, true, said.into());
    }

    /// From here on an answer comes from this step.
    pub fn enter(&self, step: &'static str) {
        self.steps().now = Some(step);
    }

    pub(crate) fn refused(&self, step: &'static str, answer: &Response) {
        self.add(step, false, reason(answer));
    }

    /// The end: the answer came from the step that ran. Without one a limit that is
    /// counted on another computer refused it, or it was refused before.
    fn answered(&self, answer: &Response) {
        let good = !answer.status.is_client_error() && !answer.status.is_server_error();
        let (now, stopped) = {
            let steps = self.steps();
            (steps.now, steps.done.last().is_some_and(|last| !last.ok))
        };
        match now {
            Some(step) if good => self.passed(step, answer.status.as_str()),
            Some(step) => self.refused(step, answer),
            None if !good && !stopped => self.refused("limits", answer),
            None => {}
        }
    }

    /// Puts the way into the answer.
    fn tell(&self, answer: &mut Response) {
        let text = serde_json::to_string(&self.steps().done).unwrap_or_default();
        // A header holds ASCII; JSON has a way to write the rest.
        let mut plain = String::with_capacity(text.len());
        for one in text.chars() {
            if one.is_ascii() {
                plain.push(one);
                continue;
            }
            for unit in one.encode_utf16(&mut [0; 2]) {
                plain.push_str(&format!("\\u{unit:04x}"));
            }
        }
        if let Ok(value) = HeaderValue::from_str(&plain) {
            answer.headers.push((WAY, value));
        }
    }

    /// The answer of a request that was let in, now or later.
    pub(crate) fn end(self: Arc<Self>, reply: Reply) -> Reply {
        let told = move |mut answer: Response| {
            self.answered(&answer);
            self.tell(&mut answer);
            answer
        };
        match reply {
            Reply::Now(answer) => Reply::Now(told(answer)),
            Reply::Later(work) => Reply::Later(Box::pin(async move { told(work.await) })),
        }
    }

    /// The answer of a request that a check refused.
    pub(crate) fn stopped(&self, step: &'static str, mut answer: Response) -> Response {
        self.refused(step, &answer);
        self.tell(&mut answer);
        answer
    }

    /// `App::grant` refused: 401 is about who it is, 403 comes after that.
    pub(crate) fn not_let_in(&self, route: &Route, mut answer: Response) -> Response {
        if answer.status != StatusCode::FORBIDDEN {
            return self.stopped("login", answer);
        }
        self.passed("login", "a known caller");
        let missing = Response::from(Error::Forbidden).body == answer.body;
        match &route.permission {
            Some(permission) if missing => self.add("permission", false, format!("{permission} is missing")),
            _ => self.refused("permission", &answer),
        }
        self.tell(&mut answer);
        answer
    }

    /// What was found out about the caller.
    pub(crate) fn known(&self, route: &Route, grant: &Grant) {
        let who = match (&grant.identity, grant.caller) {
            (Some(identity), _) => identity.user_id.to_string(),
            (_, Some(_)) => "a fixed token".to_owned(),
            _ if route.auth.is_some() => "nobody, and the route allows that".to_owned(),
            _ => "not needed, the route is public".to_owned(),
        };
        self.passed("login", who);
        if let Some(permission) = &route.permission {
            self.passed("permission", permission.to_string());
        }
    }
}

/// The same for `App::values`.
pub(crate) fn step_of_values(answer: &Response) -> &'static str {
    match answer.status {
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => "limits",
        StatusCode::UNAUTHORIZED => "login",
        _ => "input",
    }
}

/// The message of an error, as the client gets it.
fn reason(answer: &Response) -> String {
    let body: Option<serde_json::Value> = serde_json::from_slice(&answer.body).ok();
    let error = body.as_ref().and_then(|body| body.get("error"));
    let text = |key: &str| error.and_then(|error| error.get(key)?.as_str());
    match (text("code"), text("message")) {
        (Some(code), Some(message)) => format!("{code}: {message}"),
        _ => answer.status.to_string(),
    }
}

/// Somebody else sent it when a proxy of this computer hands it on.
fn from_here(head: &Head<'_>) -> bool {
    let handed_on = |headers: &HeaderMap| headers.contains_key(FORWARDED) || headers.contains_key(FORWARDED_FOR);
    head.peer.is_some_and(|peer| peer.to_canonical().is_loopback()) && !handed_on(head.headers)
}

impl App {
    /// Tells the way of a request to a caller of this computer. For dev only.
    #[must_use]
    pub fn with_ways(mut self, on: bool) -> Self {
        self.ways = on;
        self
    }

    /// None for every request outside of dev, and for one that does not ask.
    pub(crate) fn way_of(&self, head: &Head<'_>) -> Option<Arc<Way>> {
        (self.ways && head.headers.contains_key(WAY) && from_here(head)).then(|| Arc::new(Way::new()))
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use bytes::Bytes;
    use http::Method;

    use super::*;
    use crate::request::Call;
    use crate::service::Service;

    fn app(on: bool) -> App {
        let run = |call: Call, _: Bytes| {
            if let Some(way) = &call.way {
                way.passed("guard", "");
                way.enter("handler");
            }
            Reply::Now(Error::Forbidden.into())
        };
        App::new(vec![Route::new(Method::GET, "/a", run)]).expect("an app").with_ways(on)
    }

    /// What the app says about a request, as pairs of the step and whether it was passed.
    fn way(app: &App, path: &str, peer: &str, names: &[(&'static str, &'static str)]) -> Option<Vec<(String, bool)>> {
        let mut headers = HeaderMap::new();
        for (name, value) in names {
            headers.insert(*name, HeaderValue::from_static(value));
        }
        let peer: IpAddr = peer.parse().expect("an address");
        let head = Head { method: &Method::GET, path, query: "", headers: &headers, peer: Some(peer) };
        let answer = match app.admit(&head) {
            Err(answer) => answer,
            Ok(call) => match app.run(call, Bytes::new()) {
                Reply::Now(answer) => answer,
                Reply::Later(_) => unreachable!("it does not wait"),
            },
        };
        let (_, value) = answer.headers.iter().find(|(name, _)| *name == WAY)?;
        let steps: serde_json::Value = serde_json::from_slice(value.as_bytes()).expect("JSON");
        let steps = steps.as_array().expect("a list").iter();
        Some(steps.map(|one| (one["step"].as_str().expect("a name").to_owned(), one["ok"] == true)).collect())
    }

    const ASKED: (&str, &str) = ("vector2-way", "1");

    #[test]
    fn it_ends_at_the_step_that_refused() {
        let steps = way(&app(true), "/a", "127.0.0.1", &[ASKED]).expect("told");
        let names: Vec<(&str, bool)> = steps.iter().map(|(name, ok)| (name.as_str(), *ok)).collect();
        assert_eq!(names, [("route", true), ("login", true), ("input", true), ("guard", true), ("handler", false)]);
        let steps = way(&app(true), "/b", "::1", &[ASKED]).expect("told");
        assert_eq!(steps, [("route".to_owned(), false)]);
    }

    #[test]
    fn nobody_else_gets_it() {
        assert!(way(&app(false), "/a", "127.0.0.1", &[ASKED]).is_none(), "outside of dev");
        assert!(way(&app(true), "/a", "127.0.0.1", &[]).is_none(), "not asked");
        assert!(way(&app(true), "/a", "10.0.0.7", &[ASKED]).is_none(), "another computer");
        let proxy = ("x-forwarded-for", "10.0.0.7");
        assert!(way(&app(true), "/a", "127.0.0.1", &[ASKED, proxy]).is_none(), "behind a proxy");
    }

    #[test]
    fn a_reason_with_other_letters_fits_into_a_header() {
        let way = Way::new();
        way.passed("login", "Zoë 日本 😀");
        let mut answer = Response::empty(StatusCode::OK);
        way.tell(&mut answer);
        let steps: serde_json::Value = serde_json::from_slice(answer.headers[0].1.as_bytes()).expect("JSON");
        assert_eq!(steps[0]["said"], "Zoë 日本 😀");
    }
}
