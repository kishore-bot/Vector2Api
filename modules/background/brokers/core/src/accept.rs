//! What a message from outside is taken as, and storing it once.

use std::collections::HashMap;

use serde_json::value::RawValue;
use v2_sdk::{Error, Reply, Val};

use crate::inbox::SEEN;
use crate::link::{Driver, Received};
use crate::run::Core;
use crate::settings::Config;
use crate::sign;

/// The most data of an event, and room for the rest of the CloudEvent.
const MOST_BODY: usize = 64 * 1024 + 8 * 1024;

/// `Driver::tenant_of`.
pub(crate) type Mapped = for<'a> fn(&'a Config, &str) -> Option<&'a str>;

/// A message that may become an event.
#[derive(Debug)]
pub(crate) struct Event {
    pub(crate) source: String,
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) data: Vec<u8>,
    pub(crate) tenant: String,
    pub(crate) key: String,
}

/// Reads and checks a message. `Err` says why it can never be taken.
pub(crate) fn read<T>(config: &Config, message: &Received<T>, mapped: Mapped) -> Result<Event, &'static str> {
    if message.body.len() > MOST_BODY {
        return Err("the message is larger than an event may be");
    }
    let (tenant, key) = trusted(config, message, mapped)?;
    // Raw values: `data` is stored as it arrived, with every digit of its numbers.
    let event: HashMap<String, &RawValue> =
        serde_json::from_slice(&message.body).map_err(|_| "the message is not a CloudEvent in JSON")?;
    let text = |name: &str| {
        let found = event.get(name).and_then(|raw| serde_json::from_str::<String>(raw.get()).ok());
        found
            .filter(|v| !v.is_empty() && v.len() <= 255)
            .ok_or("the CloudEvent needs source, id and type, each up to 255 bytes")
    };
    let (source, id, kind) = (text("source")?, text("id")?, text("type")?);
    if !config.accept.contains(&kind) {
        return Err("the event type is not in accept");
    }
    let data = event.get("data").ok_or("the CloudEvent has no data in JSON")?;
    Ok(Event { source, id, kind, data: data.get().as_bytes().to_vec(), tenant, key })
}

/// The tenant and key: from a good signature, else the tenant of the map.
fn trusted<T>(config: &Config, message: &Received<T>, mapped: Mapped) -> Result<(String, String), &'static str> {
    let tenant = message.tenant.as_deref().unwrap_or_default();
    let key = message.key.as_deref().unwrap_or_default();
    if let (Some(signature), Some(secret)) = (&message.signature, &config.secret) {
        if !sign::good(secret.expose(), tenant, key, &message.body, signature) {
            return Err("the signature is wrong");
        }
        return Ok((tenant.to_owned(), key.to_owned()));
    }
    let mapped = mapped(config, &message.source).ok_or("no signature, and tenants has no entry for its source")?;
    Ok((mapped.to_owned(), String::new()))
}

/// Stores the event unless this one was stored before: the id and the event are
/// in one transaction.
pub(crate) async fn store<D: Driver>(core: &Core<D>, event: Event) -> Result<(), Error> {
    let sent = sign::fingerprint(&["sent", &event.source, &event.id]);
    if !core.store.run(SEEN, None, None, &[core.mark(&sent).into_owned().into()]).await?.rows()?.is_empty() {
        return Ok(());
    }
    let mark = sign::fingerprint(&["in", &event.tenant, &event.source, &event.id]);
    core.once(&mark, async |transaction| {
        let optional = |text: String| if text.is_empty() { Val::Null } else { Val::Text(text) };
        let args = Val::list([
            Val::Text(event.kind),
            Val::Bytes(event.data),
            optional(event.key),
            optional(event.tenant),
            Val::Int(transaction),
        ]);
        match core.publish.ask(args).await? {
            Reply::Value(Val::Text(made)) => Ok(made),
            _ => Err(Error::failed("bad_answer", "events.publish/1 gave another form. Update vector2api")),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use v2_sdk::Val;

    fn config() -> Config {
        let list = |items: &[&str]| Val::list(items.iter().map(|&item| Val::from(item)));
        let pairs = vec![
            ("servers".to_owned(), list(&["b:1"])),
            ("receive".to_owned(), list(&["orders"])),
            ("accept".to_owned(), list(&["Paid"])),
            ("tenants".to_owned(), list(&["orders=acme"])),
            ("secret".to_owned(), Val::from("s".repeat(32).as_str())),
        ];
        Config::from_pairs("nats", &[], pairs).expect("good")
    }

    fn message(source: &str, kind: &str) -> Received<()> {
        let body = format!("{{\"source\":\"x\",\"id\":\"1\",\"type\":\"{kind}\",\"data\":{{}}}}");
        Received { source: source.into(), body: body.into_bytes(), tenant: None, key: None, signature: None, token: () }
    }

    #[test]
    fn a_tenant_in_a_message_is_believed_only_when_signed() {
        let config = config();
        let mut unsigned = message("orders", "Paid");
        unsigned.tenant = Some("other".into());
        assert_eq!(read(&config, &unsigned, Config::tenant_of).expect("mapped").tenant, "acme");

        let mut signed = message("elsewhere", "Paid");
        signed.tenant = Some("other".into());
        signed.signature = Some(sign::sign(&"s".repeat(32), "other", "", &signed.body));
        assert_eq!(read(&config, &signed, Config::tenant_of).expect("signed").tenant, "other");
        signed.tenant = Some("third".into());
        assert!(read(&config, &signed, Config::tenant_of).is_err());

        assert!(read(&config, &message("elsewhere", "Paid"), Config::tenant_of).is_err());
        assert!(read(&config, &message("orders", "Deleted"), Config::tenant_of).is_err());
    }
}
