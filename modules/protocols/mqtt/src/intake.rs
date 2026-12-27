//! One message of a marked method, in this order: size, signature over topic and
//! payload, age, tenant, and only then the JSON and its type. A good message is
//! stored with its job in one transaction; the broker is acknowledged after that.

use std::sync::Arc;

use rumqttc::Publish;
use serde_json::{Value, json};
use v2_brokers::{Core, Intake, Received, Taken, Taking, fingerprint, good_parts};
use v2_db_use::Time;

use crate::Mqtt;
use crate::app::{Jobs, Planned};
use crate::link::property;
use crate::plan::{From, Method, Tenancy};
use crate::{shape, topics};

/// Larger ones do not fit a job (`[jobs] max_input`, 64 KiB at first).
pub(crate) const MOST_PAYLOAD: usize = 32 * 1024;
const MOST_ID: usize = 128;

/// The user properties of a signed message, beside `v2-signature`.
pub(crate) const ID: &str = "v2-id";
pub(crate) const TIME: &str = "v2-time";

/// A checked message.
pub(crate) struct Checked {
    pub(crate) tenant: String,
    /// The id of the sender; without one the message cannot be known again.
    pub(crate) id: Option<String>,
    /// Takes it only once; `None` without an id.
    pub(crate) mark: Option<String>,
    pub(crate) data: Value,
}

/// `now` is in seconds since 1970.
pub(crate) fn check(
    method: &Method,
    map: &[(String, String)],
    message: &Received<Publish>,
    now: i64,
) -> Result<Checked, &'static str> {
    if message.body.len() > MOST_PAYLOAD {
        return Err("it is larger than 32 KiB");
    }
    let topic = message.source.as_str();
    let id = property(&message.token, ID);
    if id.is_some_and(|id| id.is_empty() || id.len() > MOST_ID) {
        return Err("v2-id is empty or longer than 128 bytes");
    }
    let (tenant, sender) = match &method.from {
        From::Public => (topics::tenant_of(map, topic).ok_or("tenants has no entry for its topic")?, ""),
        From::Signed { sender, secrets, tenancy, tolerance } => {
            let (Some(signature), Some(id), Some(time)) = (&message.signature, id, property(&message.token, TIME))
            else {
                return Err("it is not signed: v2-id, v2-time and v2-signature are needed");
            };
            let parts = [topic.as_bytes(), id.as_bytes(), time.as_bytes(), &message.body];
            if !secrets.iter().any(|secret| good_parts(secret, &parts, signature)) {
                return Err("the signature is wrong");
            }
            let sent: i64 = time.parse().map_err(|_| "v2-time is not seconds since 1970")?;
            if sent.abs_diff(now) > tolerance.unsigned_abs() {
                return Err("v2-time is too old or too new (tolerance)");
            }
            let tenant = match tenancy {
                Tenancy::Fixed(tenant) => tenant.as_str(),
                Tenancy::Map(map) => {
                    topics::tenant_of(map, topic).ok_or("the tenants of its sender have no entry for its topic")?
                }
            };
            (tenant, sender.as_str())
        }
    };
    if method.declared.needs_caller && tenant.is_empty() {
        return Err("it has no tenant, and the method needs one");
    }
    let data = serde_json::from_slice(&message.body).map_err(|_| "it is not JSON")?;
    let data = shape::fit(&method.declared.schema, data, "").map_err(|_| "it does not fit the type of the method")?;
    let mark = id.map(|id| fingerprint(&["on", topic, sender, tenant, id]));
    Ok(Checked { tenant: tenant.to_owned(), id: id.map(str::to_owned), mark, data })
}

pub(crate) struct Methods {
    pub(crate) planned: Arc<Planned>,
    pub(crate) jobs: Jobs,
    pub(crate) retries: i64,
}

impl Methods {
    async fn store(&self, core: &Core<Mqtt>, method: &Method, message: &Received<Publish>) -> Taken {
        let now = Time::now().0 / 1_000_000;
        let checked = match check(method, &core.config().tenants, message, now) {
            Ok(checked) => checked,
            Err(why) => return Taken::Never(why),
        };
        let sent_id = checked.id.is_some();
        let input = json!({
            "filter": method.declared.filter,
            "topic": message.source,
            "id": checked.id.unwrap_or_else(|| v2_brokers::unique_name("m")),
            "sent_id": sent_id,
            "again": message.token.dup,
            "data": checked.data,
        });
        let input = input.to_string().into_bytes();
        let put = async |transaction| self.jobs.put(&checked.tenant, input, self.retries, 0, transaction).await;
        let stored = match &checked.mark {
            Some(mark) => core.once(mark, async |transaction| put(Some(transaction)).await).await,
            // One job is stored by one statement of the database.
            None => put(None).await.map(drop),
        };
        match stored {
            Ok(()) => Taken::Stored,
            // Only the size is sure to be the message's own fault; the rest must
            // not lose it.
            Err(error) if error.code() == "E_TOO_LARGE" => Taken::Never("it is larger than [jobs] max_input"),
            Err(error) => Taken::Again(error),
        }
    }
}

impl Intake<Mqtt> for Methods {
    fn sources(&self) -> &[String] {
        self.planned.plan().map_or(&[], |plan| plan.filters())
    }

    fn take<'a>(&'a self, core: &'a Core<Mqtt>, message: &'a Received<Publish>) -> Taking<'a> {
        Box::pin(async move {
            let topic = message.source.as_str();
            match self.planned.plan().and_then(|plan| plan.method(topic)) {
                Some(method) => Some(self.store(core, method, message).await),
                None if core.config().receive.iter().any(|filter| topics::matches(filter, topic)) => None,
                // A subscription of an earlier version of the app.
                None => Some(Taken::Never("no method takes this topic")),
            }
        })
    }
}
