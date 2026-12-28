//! Experimental NLWeb 0.55 JSON /ask over the caller's RAG documents.

use serde::Deserialize;
use serde_json::{Value, json};
use v2_sdk::{Args, Ask, Call, Error, Host, Module, Reply, Service, Settings, Val, Work, settings};

const NAME: &str = "nlweb";
const VERSION: &str = "0.55";
const PERMISSION: &str = "rag:search";
const MAX_BODY: usize = 4096;
const MAX_QUERY: usize = 500;
const MAX_HIT: usize = 1000;
const RESULTS: usize = 5;

#[derive(Default)]
struct Config {
    enabled: bool,
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut config = Self::default();
        for (key, value) in settings::pairs(NAME, args)? {
            match key.as_str() {
                "folder" | "flavor" | "entries" => {}
                "enabled" => config.enabled = settings::bool(NAME, &key, &value)?,
                _ => return Err(settings::unknown(NAME, &key, &["enabled"])),
            }
        }
        Ok(config)
    }
}

struct State {
    enabled: bool,
    search: Ask,
}

struct NlWeb;

impl Module for NlWeb {
    type Instance = State;
    type Settings = Config;
    const NAME: &'static str = NAME;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const RUNNING: usize = 32;
    const WAITING: usize = 64;
    const SERVICES: &'static [Service<State>] = &[
        Service::now("nlweb.paths/1", paths),
        Service::later("nlweb.ask/1", search),
    ];

    fn open(config: Config, host: &Host) -> Result<State, Error> {
        Ok(State { enabled: config.enabled, search: host.uses().ask(0)? })
    }
}

v2_sdk::export_module!(NlWeb);

fn pair(name: &str, value: Val) -> Val {
    Val::list([Val::from(name), value])
}

fn paths(state: &State, _: Args<'_>) -> Result<Reply, Error> {
    if !state.enabled {
        return Ok(Val::list([]).into());
    }
    let options = Val::list([
        pair("headers", Val::list([Val::from("content-type")])),
        pair("max_body", Val::Int(MAX_BODY as i64)),
        pair("rate", Val::from("30/minute")),
    ]);
    Ok(Val::list([Val::list([Val::from("POST"), Val::from("/ask"), Val::from("nlweb.ask/1"), options])]).into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    query: Query,
    meta: Option<Meta>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Meta {
    version: String,
}

/// Who may search: a user of a known tenant with the permission.
fn may_search<'a>(tenant: &str, user: &str, mut permissions: impl Iterator<Item = &'a str>) -> bool {
    !tenant.is_empty() && !user.is_empty() && permissions.any(|one| one == PERMISSION)
}

fn question(body: &[u8]) -> Option<String> {
    if body.len() > MAX_BODY {
        return None;
    }
    let request: Request = serde_json::from_slice(body).ok()?;
    let text = request.query.text.trim();
    (!text.is_empty() && text.chars().count() <= MAX_QUERY && !text.contains('\0')
        && request.meta.is_none_or(|one| one.version == VERSION)).then(|| text.to_owned())
}

fn hits(answer: Reply) -> Option<Vec<Value>> {
    let Reply::Value(Val::List(rows)) = answer else { return None };
    if rows.len() > RESULTS {
        return None;
    }
    rows.into_iter().map(|hit| {
        let Val::List(values) = hit else { return None };
        // The score and how it was found are not shown.
        let [Val::Text(text), _, Val::List(citation), ..] = values.as_slice() else { return None };
        let [Val::Text(document), Val::Int(index), ..] = citation.as_slice() else { return None };
        Some(json!({
            "@type":"Quotation", "@context":"https://schema.org",
            "identifier": format!("{}#{}", document.chars().take(128).collect::<String>(), index),
            "text": text.chars().take(MAX_HIT).collect::<String>(),
        }))
    }).collect()
}

fn reply(status: i64, body: Value) -> Reply {
    let headers = Val::list([
        pair("content-type", Val::from("application/json")), pair("cache-control", Val::from("no-store")),
    ]);
    Reply::Value(Val::list([Val::Int(status), headers, Val::Bytes(body.to_string().into_bytes())]))
}

fn failure(status: i64, code: &str, message: &str) -> Reply {
    reply(status, json!({
        "_meta":{"version":VERSION,"response_type":"failure"},
        "error":{"code":code,"message":message},
    }))
}

fn json_content(headers: Args<'_>) -> bool {
    let mut values = (0..headers.len()).filter_map(|at| {
        let pair = headers.list(at).ok()?;
        if pair.text(0).ok()? != "content-type" {
            return None;
        }
        pair.text(1).ok()
    });
    values.next().is_some_and(|one| one.split(';').next()
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json")))
        && values.next().is_none()
}

fn search(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        if !state.enabled {
            return Ok(failure(404, "NOT_FOUND", "Search is disabled."));
        }
        let Ok(asker) = args.list(4) else { return Ok(failure(401, "UNAUTHORIZED", "Sign in.")) };
        let permissions = asker.list(3)?;
        let held = (0..permissions.len()).filter_map(|at| permissions.text(at).ok());
        if !may_search(asker.text(1)?, asker.text(2)?, held) {
            return Ok(failure(403, "FORBIDDEN", "Search permission required."));
        }
        if !json_content(args.list(3)?) {
            return Ok(failure(415, "UNSUPPORTED_MEDIA_TYPE", "Use application/json."));
        }
        let Some(text) = question(args.bytes(5)?) else {
            return Ok(failure(400, "INVALID_REQUEST", "Send a bounded query.text and optional version 0.55."));
        };
        let params = Val::list([asker.to_val(), Val::Text(text), Val::Int(RESULTS as i64), Val::Null, Val::Null, Val::Null]);
        let Some(results) = state.search.ask(params).await.ok().and_then(hits) else {
            return Ok(failure(503, "UNAVAILABLE", "Search is temporarily unavailable."));
        };
        if results.is_empty() {
            return Ok(failure(200, "NO_RESULTS", "No matching passages."));
        }
        Ok(reply(200, json!({
            "_meta":{"version":VERSION,"response_type":"answer","response_format":"conversational_search"},
            "results":results,
        })))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_needs_a_tenant_a_user_and_the_permission() {
        assert!(may_search("acme", "ann", ["rag:search"].into_iter()));
        assert!(!may_search("acme", "ann", ["rag:write"].into_iter()));
        assert!(!may_search("", "ann", ["rag:search"].into_iter()));
        assert!(!may_search("acme", "", ["rag:search"].into_iter()));
    }

    #[test]
    fn only_bounded_query_text_is_used_for_search() {
        assert_eq!(question(br#"{"query":{"text":"  orders  "},"meta":{"version":"0.55"}}"#).as_deref(), Some("orders"));
        assert!(question(br#"{"query":{"text":"orders","site":"another"}}"#).is_none());
        assert!(question(br#"{"query":{"text":"orders"},"tenant":"another"}"#).is_none());
        assert!(question(br#"{"query":{"text":"orders"},"meta":{"version":"0.8"}}"#).is_none());
        assert!(question(&vec![b' '; MAX_BODY + 1]).is_none());
    }
}
