//! The single AuthZEN 1.0 Access Evaluation endpoint for stored roles.

use std::borrow::Cow;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use super::{State, has_now};
use crate::code::Code;
use crate::fault::Fault;
use crate::rights::Actor;
use crate::store::Store;

const PATH: &str = "/access/v1/evaluation";
pub(crate) const PERMISSION: &str = "authzen:evaluate";
const SERVICE: &str = "roles.authzen/1";
pub(crate) const MAX_BODY: usize = 8192;
const MAX_NAME: usize = 256;

/// Advertise no route until an application resource is configured.
pub(crate) fn paths(state: &Arc<State>, _: Args<'_>) -> Result<Reply, Error> {
    let mut paths = Vec::new();
    if state.authzen_resource.is_some() {
        let options = Val::list([
            Val::list([Val::from("headers"), Val::list([Val::from("content-type"), Val::from("x-request-id")])]),
            Val::list([Val::from("max_body"), Val::Int(MAX_BODY as i64)]),
            Val::list([Val::from("rate"), Val::from("120/minute")]),
        ]);
        paths.push(Val::list([Val::from("POST"), Val::from(PATH), Val::from(SERVICE), options]));
    }
    Ok(Val::List(paths).into())
}

#[derive(Deserialize)]
pub(crate) struct Evaluation<'a> {
    #[serde(borrow)]
    subject: Entity<'a>,
    #[serde(borrow)]
    resource: Entity<'a>,
    #[serde(borrow)]
    action: Action<'a>,
    #[serde(default)]
    context: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize)]
struct Entity<'a> {
    #[serde(rename = "type")]
    #[serde(borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    id: Cow<'a, str>,
    #[serde(default)]
    properties: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize)]
struct Action<'a> {
    #[serde(borrow)]
    name: Cow<'a, str>,
    #[serde(default)]
    properties: Option<serde_json::Map<String, Value>>,
}

impl Evaluation<'_> {
    pub(crate) fn parse(body: &[u8]) -> Option<Evaluation<'_>> {
        if body.len() > MAX_BODY {
            return None;
        }
        let value: Evaluation<'_> = serde_json::from_slice(body).ok()?;
        if ![
            value.subject.kind.as_ref(), value.subject.id.as_ref(), value.resource.kind.as_ref(),
            value.resource.id.as_ref(), value.action.name.as_ref(),
        ].into_iter().all(name) {
            return None;
        }
        Some(value)
    }

    fn subject(&self, tenant: &str, application: &str) -> Option<Actor> {
        if self.subject.kind != "user" || self.resource.kind != "application" || self.resource.id != application
            || !permission(&self.action.name)
            || self.subject.properties.as_ref().is_some_and(|one| !one.is_empty())
            || self.resource.properties.as_ref().is_some_and(|one| !one.is_empty())
            || self.action.properties.as_ref().is_some_and(|one| !one.is_empty())
            || self.context.as_ref().is_some_and(|context| context.iter().any(|(key, value)| {
                key != "tenant" || value.as_str() != Some(tenant)
            }))
        {
            return None;
        }
        Some(Actor { tenant: tenant.to_owned(), user: self.subject.id.to_string(), ..Actor::default() })
    }
}

pub(crate) fn name(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_NAME && !text.chars().any(char::is_control)
}

fn permission(text: &str) -> bool {
    name(text) && !text.chars().any(char::is_whitespace)
}

/// The tenant that the answer is for: that of the asker, who needs the permission
/// to ask. Nothing that the body says about a tenant counts.
pub(crate) fn gate<'a>(
    tenant: &'a str,
    user: &str,
    mut permissions: impl Iterator<Item = &'a str>,
) -> Result<&'a str, u16> {
    if !name(tenant) || !name(user) || !permissions.any(|one| one == PERMISSION) {
        return Err(403);
    }
    Ok(tenant)
}

fn tenant<'a>(args: &Args<'a>) -> Result<&'a str, u16> {
    let asker = args.list(4).map_err(|_| 401_u16)?;
    let tenant = asker.text(1).map_err(|_| 403_u16)?;
    let user = asker.text(2).map_err(|_| 403_u16)?;
    let permissions = asker.list(3).map_err(|_| 403_u16)?;
    gate(tenant, user, (0..permissions.len()).filter_map(|at| permissions.text(at).ok()))
}

/// The answer from the roles. A question that this app cannot answer is "no".
pub(crate) async fn decide(
    code: &Code,
    store: &dyn Store,
    tenant: &str,
    application: &str,
    evaluation: &Evaluation<'_>,
) -> Result<bool, Fault> {
    match evaluation.subject(tenant, application) {
        Some(actor) => has_now(code, store, &actor, &evaluation.action.name).await,
        None => Ok(false),
    }
}

fn headers<'a>(args: &Args<'a>) -> Option<(bool, Option<&'a str>)> {
    let list = args.list(3).ok()?;
    let mut json = None;
    let mut matched: Option<&str> = None;
    for at in 0..list.len() {
        let pair = list.list(at).ok()?;
        let name = pair.text(0).ok()?;
        let value = pair.text(1).ok()?;
        if name == "content-type" {
            if json.is_some() {
                return None;
            }
            json = Some(value.split(';').next()?.trim().eq_ignore_ascii_case("application/json"));
        }
        if name == "x-request-id" {
            if matched.is_some() || value.is_empty() || value.len() > MAX_NAME
                || !value.bytes().all(|byte| byte.is_ascii_graphic() || byte == b' ')
            {
                return None;
            }
            matched = Some(value);
        }
    }
    Some((json.unwrap_or(false), matched))
}

fn reply(status: u16, body: Value, request_id: Option<&str>) -> Reply {
    let pair = |name: &str, value: &str| Val::list([Val::from(name), Val::from(value)]);
    let mut headers = vec![pair("cache-control", "no-store"), pair("content-type", "application/json")];
    if let Some(id) = request_id {
        headers.push(pair("x-request-id", id));
    }
    Reply::Value(Val::list([Val::Int(status.into()), Val::List(headers), Val::Bytes(body.to_string().into_bytes())]))
}

pub(crate) fn evaluate(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let Some(application) = call.instance().authzen_resource.as_deref() else {
            return Ok(reply(404, json!({"error":"not found"}), None));
        };
        let Some((json, id)) = headers(&args) else {
            return Ok(reply(400, json!({"error":"invalid evaluation headers"}), None));
        };
        let tenant = match tenant(&args) {
            Ok(tenant) => tenant,
            Err(status) => return Ok(reply(status, json!({"error":"permission required"}), id)),
        };
        if !json {
            return Ok(reply(415, json!({"error":"use application/json"}), id));
        }
        let body = args.bytes(5)?;
        let Some(evaluation) = Evaluation::parse(body) else {
            return Ok(reply(400, json!({"error":"send a valid access evaluation"}), id));
        };
        let ready = match call.instance().ready() {
            Ok(ready) => ready,
            Err(_) => return Ok(reply(503, json!({"error":"stored roles unavailable"}), id)),
        };
        match decide(ready.code, ready.store, tenant, application, &evaluation).await {
            Ok(decision) => Ok(reply(200, json!({"decision":decision}), id)),
            Err(_) => Ok(reply(503, json!({"error":"stored roles unavailable"}), id)),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &[u8] = br#"{"subject":{"type":"user","id":"fixture"},"resource":{"type":"application","id":"orders"},"action":{"name":"orders:read"},"context":{"tenant":"test"}}"#;

    #[test]
    fn the_subject_is_always_scoped_to_the_verified_tenant_and_resource() {
        let query = Evaluation::parse(BODY).expect("valid evaluation");
        let subject = query.subject("test", "orders").expect("supported contract");
        assert_eq!((subject.tenant.as_str(), subject.user.as_str()), ("test", "fixture"));
        assert!(query.subject("other", "orders").is_none());
        assert!(query.subject("test", "another").is_none());
    }

    #[test]
    fn malformed_bodies_do_not_reach_roles() {
        assert!(Evaluation::parse(b"{}").is_none());
        assert!(Evaluation::parse(&vec![b' '; MAX_BODY + 1]).is_none());
        assert!(Evaluation::parse(br#"{"subject":{"type":"user","id":12},"resource":{"type":"application","id":"orders"},"action":{"name":"orders:read"}}"#).is_none());
    }
}
