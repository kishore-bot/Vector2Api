//! Takes stored events and sends them. A delivery ends as done only after the
//! broker said yes.

use std::time::Duration;

use futures_util::future::join_all;
use tokio::time::{sleep, timeout};
use v2_sdk::{AsyncHost, Error, Reply, Val};

use crate::inbox::{CAME_AS, REMEMBER};
use crate::link::{Driver, Fault, Link, Outgoing};
use crate::run::{Core, Halt, SHORTEST};
use crate::sign;

/// The pause while nothing waits.
const IDLE: Duration = Duration::from_millis(200);
const IDLE_MOST: Duration = Duration::from_secs(2);
/// What a send in flight gets once the app stops.
const GRACE: Duration = Duration::from_secs(1);

/// One delivery of `events.take/1`.
struct Item {
    id: String,
    token: String,
    tenant: String,
    kind: String,
    key: String,
    body: String,
    content_type: String,
}

fn odd() -> Error {
    Error::failed("bad_answer", "events.take/1 gave another form. Update vector2api")
}

fn item(value: Val) -> Result<Item, Error> {
    let Val::List(parts) = value else { return Err(odd()) };
    let Ok([Val::Text(id), Val::Text(token), _, tenant, Val::Text(kind), key, _, Val::Text(body), Val::Text(media)]) =
        <[Val; 9]>::try_from(parts)
    else {
        return Err(odd());
    };
    let text = |value: Val| match value {
        Val::Text(text) => text,
        _ => String::new(),
    };
    Ok(Item { id, token, tenant: text(tenant), kind, key: text(key), body, content_type: media })
}

/// The outcome of `events.finish/1` for a fault.
fn outcome(fault: Option<Fault>) -> (&'static str, &'static str, &'static str) {
    match fault {
        None => ("done", "", ""),
        Some(Fault::Down(text)) => ("wait", "BrokerDown", text),
        Some(Fault::Refused(text)) => ("retry", "BrokerRefused", text),
        Some(Fault::Invalid(text)) => ("dead", "CannotBeSent", text),
    }
}

/// The destination of an event type, or `None` when its name cannot be one.
fn destination(pattern: &str, kind: &str) -> Option<String> {
    if !pattern.contains("{type}") {
        return Some(pattern.to_owned());
    }
    let safe = kind.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
    (safe && !kind.is_empty()).then(|| pattern.replace("{type}", kind))
}

/// The `source` and `id` of the CloudEvent.
fn origin(body: &str) -> (String, String) {
    let event: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let text = |key: &str| event.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    (text("source"), text("id"))
}

/// Sends one. `Err` is a fault of the database, not of the broker.
async fn one<D: Driver>(core: &Core<D>, link: &D::Link, host: &AsyncHost, item: &Item) -> Result<Option<Fault>, Error> {
    let (source, id) = origin(&item.body);
    // What came in through this broker does not go out through it again.
    if !core.store.run(CAME_AS, None, None, &[id.as_str().into()]).await?.rows()?.is_empty() {
        return Ok(None);
    }
    let Some(destination) = destination(&core.config.send, &item.kind) else {
        return Ok(Some(Fault::Invalid("the event type cannot be part of a destination")));
    };
    if !core.config.receive.is_empty() {
        // Marked before it goes, so that it is not taken in when it comes back.
        let mark = sign::fingerprint(&["sent", &source, &id]);
        core.store.run(REMEMBER, None, None, &[core.mark(&mark).into_owned().into()]).await?;
    }
    let secret = core.config.secret.as_ref();
    let signature = secret.map(|s| sign::sign(s.expose(), &item.tenant, &item.key, item.body.as_bytes()));
    let message = Outgoing {
        destination: &destination,
        id: &id,
        body: item.body.as_bytes(),
        content_type: &item.content_type,
        tenant: &item.tenant,
        key: &item.key,
        signature: signature.as_deref(),
    };
    let limit = Duration::from_secs(core.config.send_timeout);
    let stop = host.stopping();
    let cut = async {
        stop.await;
        sleep(GRACE).await;
    };
    let sent = tokio::select! {
        biased;
        sent = timeout(limit, link.send(&message)) => sent,
        () = cut => return Ok(Some(Fault::Down("the app stops"))),
    };
    Ok(match sent {
        Ok(Ok(())) => None,
        Ok(Err(fault)) => Some(fault),
        Err(_) => Some(Fault::Down("the broker did not answer in send_timeout")),
    })
}

async fn deliver<D: Driver>(core: &Core<D>, link: &D::Link, halt: &Halt, host: &AsyncHost, item: Item) {
    let fault = match one(core, link, host, &item).await {
        Ok(fault) => fault,
        // The lease ends and it is given again.
        Err(error) => return core.warn_rarely("inbox", &format!("the id table failed ({})", error.code())),
    };
    if let Some(fault) = fault {
        core.warn_rarely("send", &format!("an event was not sent: {}", fault.text()));
        if matches!(fault, Fault::Down(_)) {
            halt.set();
        }
    }
    let (end, class, text) = outcome(fault);
    let args = Val::list([item.id.into(), item.token.into(), end.into(), class.into(), text.into()]);
    if let Err(error) = core.finish.ask(args).await {
        core.warn_rarely("finish", &format!("events.finish/1 failed ({}), the event is sent again", error.code()));
    }
}

async fn taken<D: Driver>(core: &Core<D>) -> Result<Vec<Item>, Error> {
    let names = Val::list([Val::from(format!("{}/out", D::NAME))]);
    match core.take.ask(Val::list([names, Val::Int(core.config.max_open as i64)])).await? {
        Reply::Value(Val::List(items)) => items.into_iter().map(item).collect(),
        _ => Err(odd()),
    }
}

/// Runs until `halt`; what was taken is finished first.
pub(crate) async fn run<D: Driver>(core: &Core<D>, link: &D::Link, halt: &Halt, host: &AsyncHost) {
    let mut wait = IDLE;
    while !halt.is_set() {
        match taken(core).await {
            Ok(items) if items.is_empty() => {
                halt.pause(wait).await;
                wait = (wait * 2).min(IDLE_MOST);
            }
            Ok(items) => {
                join_all(items.into_iter().map(|item| deliver(core, link, halt, host, item))).await;
                wait = IDLE;
            }
            Err(error) => {
                core.warn_rarely("take", &format!("events.take/1 failed ({})", error.code()));
                halt.pause(SHORTEST * 5).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_broker_that_is_down_uses_no_try() {
        assert_eq!(outcome(None).0, "done");
        assert_eq!(outcome(Some(Fault::Down("x"))).0, "wait");
        assert_eq!(outcome(Some(Fault::Refused("x"))).0, "retry");
        assert_eq!(outcome(Some(Fault::Invalid("x"))).0, "dead");
        assert_eq!(destination("app.{type}", "Paid"), Some("app.Paid".into()));
        assert_eq!(destination("app.{type}", "a b"), None);
    }
}
