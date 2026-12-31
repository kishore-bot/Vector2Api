//! One incoming call, in this order: size, signature over the raw bytes, age,
//! and only then the JSON, the id, the kind and the type of the event. A good
//! call is stored once, together with its job.

use aws_lc_rs::digest;
use serde_json::Value;
use v2_db_use::Time;
use v2_sdk::Error;

use crate::incoming::mail;
use crate::incoming::plan::{Hook, Source};
use crate::incoming::scheme::{Headers, Key, Keys};
use crate::incoming::shape;
use crate::repo::{Repo, Sender, Taken};
use crate::seal::Sealer;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Stored now or before, or of a kind that the method does not take.
    Taken,
    /// One answer for every reason, so that none can be found out.
    Refused,
    TooLarge,
    /// Signed well, but no JSON object with an event id.
    NotAnEvent,
    /// Signed well, but it does not fit the type of `event`.
    Wrong(String),
}

/// What the secret of a stored sender is sealed for.
pub(crate) fn belongs(tenant: &str, id: &str) -> String {
    format!("sender\n{tenant}\n{id}")
}

fn is_id(text: &str) -> bool {
    text.len() == 36 && text.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn stored_keys(sealer: &Sealer, sender: &Sender, now: Time) -> Result<Keys, Error> {
    let bound = belongs(&sender.tenant, &sender.id);
    let new = Key::of(sealer.open(&sender.secret, &bound)?);
    let old = match &sender.old_secret {
        Some(old) if sender.old_until.is_some_and(|until| until > now) => Key::of(sealer.open(old, &bound)?),
        _ => Key::none(),
    };
    Ok([new, old])
}

/// The key under which an event is taken once: a hash, so that any id and any
/// body fit an index.
fn once(scope: &str, what: &str, value: &[u8]) -> String {
    let mut context = digest::Context::new(&digest::SHA256);
    for part in [scope.as_bytes(), b"\0", what.as_bytes(), b"\0", value] {
        context.update(part);
    }
    context.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `sender` is the query value `?sender=`, used only by stored senders.
pub(crate) async fn receive(
    repo: &impl Repo,
    sealer: &Sealer,
    hook: &Hook,
    sender: &str,
    headers: &Headers,
    body: &[u8],
    now: Time,
) -> Result<Answer, Error> {
    if body.len() > hook.max_body {
        return Ok(Answer::TooLarge);
    }
    let declared = &hook.declared;
    let signed = |keys: &Keys| declared.scheme.verify(keys, headers, body, now.0 / 1_000_000, hook.tolerance);
    // (tenant, what an event is taken once for)
    let (tenant, scope) = match &hook.source {
        Source::Fixed { keys, tenant } => {
            if !signed(keys) {
                return Ok(Answer::Refused);
            }
            (tenant.clone(), declared.path.clone())
        }
        Source::Stored => {
            // A text of another form is no id, and the database is not asked for it.
            let found = if is_id(sender) { repo.sender(sender).await? } else { None };
            let keys = match &found {
                Some(found) => stored_keys(sealer, found, now)?,
                None => [Key::none(), Key::none()],
            };
            let good = signed(&keys);
            let Some(found) = found.filter(|_| good) else { return Ok(Answer::Refused) };
            let bound = belongs(&found.tenant, &found.id);
            if let Some(renewed) = sealer.renewed(&found.secret, found.old_secret.as_deref(), &bound) {
                // Only after a good signature, so a stranger writes nothing. A fault
                // leaves them as they were, and the next call tries again.
                let _ = repo.renew_sender(&found.tenant, &found.id, renewed).await;
            }
            // By the sender, not the path: a copy of a call must not run another method.
            (found.tenant, found.id)
        }
    };

    let Ok(text) = std::str::from_utf8(body) else { return Ok(Answer::NotAnEvent) };
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(text) else { return Ok(Answer::NotAnEvent) };
    let Some((id, kind)) = declared.scheme.event(headers, &data) else { return Ok(Answer::NotAnEvent) };
    if !declared.kinds.is_empty() && !declared.kinds.contains(&kind) {
        return Ok(Answer::Taken);
    }
    let mut keys = vec![once(&scope, "id", id.as_bytes())];
    let (data, text) = if declared.mail {
        let message = match mail::read(&data) {
            Ok(message) => message,
            Err(why) => return Ok(Answer::Wrong(why.to_owned())),
        };
        let Some(raw) = data.get("raw").and_then(Value::as_str) else { return Ok(Answer::NotAnEvent) };
        keys.push(once(&scope, "mime", raw.as_bytes()));
        (message, None)
    } else {
        (data, Some(text))
    };
    let normalized;
    let fitted = match shape::fit(&declared.schema, Value::Object(data), "") {
        Ok(value) => value,
        Err(why) => return Ok(Answer::Wrong(why)),
    };
    let text = match text {
        Some(raw) => raw,
        None => {
            normalized = fitted.to_string();
            if normalized.len() > hook.max_body {
                return Ok(Answer::TooLarge);
            }
            &normalized
        }
    };
    if !declared.scheme.signs_id() {
        keys.push(once(&scope, "body", body));
    }
    let taken = Taken { tenant: &tenant, scope: &scope, keys: &keys, body: text, path: &declared.path, id: &id, kind: &kind };
    repo.take_once(&taken).await?;
    Ok(Answer::Taken)
}
