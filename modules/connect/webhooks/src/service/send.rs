//! `send`, `test`, the dead list and `retry`.

use v2_db_use::{Param, Time};
use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::core::{Core, Shared};
use crate::db::{delivery_of, endpoint_of};
use crate::errors::{invalid, not_found};
use crate::repo::Endpoint;
use crate::service::tenant;
use crate::sign;
use crate::store::tables::{LAST_ERROR, STATUS};
use crate::store::{endpoints, outbox};

/// The specification asks for small payloads: link to large data.
const MOST_DATA: usize = 64 * 1024;
const TEST: &str = "webhooks.test";

pub(crate) fn event_type(name: &str) -> Result<(), Error> {
    let good = |b: u8| b.is_ascii_alphanumeric() || b"_.-".contains(&b);
    if name.is_empty() || name.len() > 128 || !name.bytes().all(good) {
        return Err(invalid("name an event type such as order.paid: letters, digits, `.`, `_` and `-`, up to 128"));
    }
    Ok(())
}

/// `2026-01-31T10:00:00Z` of a time since 1970.
fn stamp(time: Time) -> String {
    let seconds = time.0.div_euclid(1_000_000);
    let (days, rest) = (seconds.div_euclid(86400), seconds.rem_euclid(86400));
    // Days to a date of the proleptic calendar (the usual 400-year method).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 { month_part + 3 } else { month_part - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

/// The exact bytes that are stored, signed and sent.
fn body(kind: &str, data: &[u8], now: Time) -> Result<String, Error> {
    if data.len() > MOST_DATA {
        return Err(Error::refused("E_TOO_LARGE", "the data is over 64 KiB; send an id or a link instead"));
    }
    let data = std::str::from_utf8(data)
        .ok()
        .filter(|text| serde_json::from_str::<serde_json::Value>(text).is_ok() && !text.contains('\0'))
        .ok_or_else(|| invalid("pass data that JSON can hold"))?;
    Ok(format!(r#"{{"type":"{kind}","timestamp":"{}","data":{data}}}"#, stamp(now)))
}

fn listens(endpoint: &Endpoint, kind: &str) -> bool {
    endpoint.active && (endpoint.events.is_empty() || endpoint.events.split(' ').any(|name| name == kind))
}

struct Event<'a> {
    tenant: &'a str,
    kind: &'a str,
    body: &'a str,
    id: &'a str,
    /// The user that it tells about.
    person: Option<&'a str>,
    /// Only this endpoint, for a test.
    only: Option<&'a str>,
}

/// The event, and for each endpoint that listens a delivery and its job.
async fn store(core: &Core, transaction: i64, event: &Event<'_>) -> Result<(), Error> {
    let at = Some(transaction);
    let found = core.store.run(endpoints::ALL, at, Some(event.tenant), &[]).await?;
    let mut targets = Vec::new();
    for row in found.rows()? {
        let endpoint = endpoint_of(&row)?;
        let wanted = match event.only {
            Some(only) => endpoint.id == only,
            None => listens(&endpoint, event.kind),
        };
        if wanted {
            targets.push(endpoint.id);
        }
    }
    if targets.is_empty() {
        return Ok(());
    }
    let args: [Param; 5] =
        [event.tenant.into(), event.id.into(), event.kind.into(), event.body.into(), event.person.into()];
    core.run(outbox::EVENT_ADD, at, &args).await?;
    let mut deliveries = Vec::with_capacity(targets.len());
    let mut rows: Vec<Vec<Param>> = Vec::with_capacity(targets.len());
    for endpoint in targets {
        let delivery = sign::new_id()?;
        rows.push(vec![delivery.as_str().into(), endpoint.into()]);
        deliveries.push(delivery);
    }
    // All deliveries in one statement: at most [webhooks] max_endpoints rows.
    let args: [Param; 3] = [event.tenant.into(), event.id.into(), rows.into()];
    core.run(outbox::ADD, at, &args).await?;
    for delivery in deliveries {
        core.put_delivery(event.tenant, &delivery, 0, 0, at).await?;
    }
    Ok(())
}

async fn sent(core: &Core, transaction: Option<i64>, event: &Event<'_>) -> Result<(), Error> {
    core.same_database().await?;
    match transaction {
        Some(id) => store(core, id, event).await,
        None => core.store.transaction(async |t| store(core, t.id(), event).await).await,
    }
}

/// `[]` -> the database entry, so that Python can begin its transaction on it.
pub(crate) fn open(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Value(Val::from(core.settings.database.as_str())))
    })
}

/// `[asker, tenant, transaction or NULL, type, data BYTES, user]` -> the event id. The
/// user may be left out: whom the event tells about, so that `userdata` can erase it.
pub(crate) fn send(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        let transaction = if args.is_null(2) { None } else { Some(args.int(2)?) };
        let person = if args.is_null(5) { None } else { Some(args.text(5)?.to_owned()) };
        Ok((tenant(args)?, transaction, args.text(3)?.to_owned(), args.bytes(4)?.to_vec(), person))
    });
    Box::pin(async move {
        let (tenant, transaction, kind, data, person) = asked?;
        event_type(&kind)?;
        let id = sign::new_id()?;
        let body = body(&kind, &data, Time::now())?;
        let person = person.as_deref();
        let event = Event { tenant: &tenant, kind: &kind, body: &body, id: &id, person, only: None };
        sent(&core, transaction, &event).await?;
        Ok(Reply::Value(Val::Text(id)))
    })
}

/// `[asker, tenant, endpoint id]` -> the event id. The same way as every event.
pub(crate) fn test(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, args.text(2)?.to_owned())));
    Box::pin(async move {
        let (tenant, endpoint) = asked?;
        let found = core.endpoint_in(&tenant, &endpoint, None).await?.ok_or_else(|| not_found("endpoint"))?;
        if !found.active {
            return Err(invalid("switch the endpoint on before you test it"));
        }
        let id = sign::new_id()?;
        let body = body(TEST, b"{}", Time::now())?;
        let event = Event { tenant: &tenant, kind: TEST, body: &body, id: &id, person: None, only: Some(&endpoint) };
        sent(&core, None, &event).await?;
        Ok(Reply::Value(Val::Text(id)))
    })
}

/// `[asker, tenant, limit]` -> `[id, endpoint, event, tries, status, error, made]` each.
pub(crate) fn dead(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, args.int(2)?)));
    Box::pin(async move {
        let (tenant, limit) = asked?;
        let args = [tenant.as_str().into(), limit.clamp(1, 100).into()];
        let mut rows = Vec::new();
        for row in core.run(outbox::DEAD_ONES, None, &args).await?.rows()? {
            let found = delivery_of(&row)?;
            rows.push(Val::list([
                Val::Text(found.id),
                Val::Text(found.endpoint),
                Val::Text(found.event),
                Val::Int(found.tries),
                Val::Int(row.get(STATUS)?),
                Val::Text(row.get(LAST_ERROR)?),
                Val::Int(found.made.0 / 1_000_000),
            ]));
        }
        Ok(Reply::Value(Val::List(rows)))
    })
}

/// `[asker, tenant, delivery id]` -> whether a dead delivery waits again.
pub(crate) fn retry(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, args.text(2)?.to_owned())));
    Box::pin(async move {
        let (tenant, id) = asked?;
        core.same_database().await?;
        let args: [Param; 3] = [tenant.as_str().into(), id.as_str().into(), Time::now().into()];
        let revived = core
            .store
            .transaction(async |t| {
                let at = Some(t.id());
                if core.run(outbox::REVIVE, at, &args).await?.count()? == 0 {
                    return Ok(false);
                }
                core.put_delivery(&tenant, &id, 0, 0, at).await?;
                Ok(true)
            })
            .await?;
        Ok(Reply::Value(Val::Bool(revived)))
    })
}

#[cfg(test)]
mod tests {
    use super::{body, stamp};
    use v2_db_use::Time;

    #[test]
    fn the_body_has_the_form_of_the_specification() {
        assert_eq!(stamp(Time(0)), "1970-01-01T00:00:00Z");
        assert_eq!(stamp(Time(1_709_251_199_000_000)), "2024-02-29T23:59:59Z");
        let made = body("order.paid", br#"{"id":1}"#, Time(0)).unwrap();
        assert_eq!(made, r#"{"type":"order.paid","timestamp":"1970-01-01T00:00:00Z","data":{"id":1}}"#);
        assert!(body("a", b"{", Time(0)).is_err());
    }
}
