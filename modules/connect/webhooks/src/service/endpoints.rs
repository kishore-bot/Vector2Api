//! The endpoints of a tenant: add, list, change, remove and a new secret.

use v2_db_use::{Param, Time};
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::address;
use crate::core::Shared;
use crate::db::endpoint_of;
use crate::deliver::belongs;
use crate::errors::{invalid, not_found};
use crate::repo::Endpoint;
use crate::service::send::event_type;
use crate::service::tenant;
use crate::sign;
use crate::store::endpoints;

/// The longest time that an old secret still signs: a week.
pub(crate) const MOST_OVERLAP: i64 = 7 * 86400;

/// The event types of a list, checked and joined. An empty list is every type.
fn types(args: Args<'_>, index: usize) -> Result<String, Error> {
    let list = args.list(index)?;
    if list.len() > 50 {
        return Err(invalid("name at most 50 event types, or none for all of them"));
    }
    let mut names = Vec::with_capacity(list.len());
    for at in 0..list.len() {
        let name = list.text(at)?;
        event_type(name)?;
        names.push(name.to_owned());
    }
    Ok(names.join(" "))
}

fn row(endpoint: Endpoint, now: Time) -> Val {
    let paused = endpoint.paused_until.filter(|until| *until > now);
    let state = match (endpoint.active, paused) {
        (false, _) => "off",
        (true, Some(_)) => "paused",
        (true, None) => "active",
    };
    Val::list([
        Val::Text(endpoint.id),
        Val::Text(endpoint.url),
        Val::list(endpoint.events.split_whitespace().map(Val::from)),
        Val::from(state),
        Val::Int(endpoint.failures),
        paused.map_or(Val::Null, |until| Val::Int(until.0 / 1_000_000)),
        Val::Text(endpoint.last_error),
    ])
}

/// `[asker, tenant, url, types]` -> `[id, secret]`. The secret is shown only here.
pub(crate) fn add(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, args.text(2)?.to_owned(), types(args, 3)?)));
    Box::pin(async move {
        let (tenant, url, types) = asked?;
        address::check(&url).await?;
        let found = core.store.run(endpoints::COUNT, None, Some(&tenant), &[]).await?.count()?;
        // Adds at the same moment may pass the limit by a few.
        if found >= core.settings.max_endpoints {
            return Err(invalid("this tenant has the most endpoints; remove one or raise [webhooks] max_endpoints"));
        }
        let id = sign::new_id()?;
        let secret = sign::new_secret()?;
        let sealed = core.sealer.seal(&secret, &belongs(&tenant, &id))?;
        let args: [Param; 4] = [id.as_str().into(), url.into(), types.into(), sealed.into()];
        core.store.run(endpoints::ADD, None, Some(&tenant), &args).await?;
        Ok(Reply::Value(Val::list([Val::Text(id), Val::Text(secret)])))
    })
}

/// `[asker, tenant]` -> `[id, url, types, state, failures, paused_until, last_error]` each.
pub(crate) fn list(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(tenant);
    Box::pin(async move {
        let tenant = asked?;
        let found = core.store.run(endpoints::ALL, None, Some(&tenant), &[]).await?.rows()?;
        let now = Time::now();
        let rows = found.iter().map(|r| endpoint_of(r).map(|e| row(e, now))).collect::<Result<Vec<_>, _>>()?;
        Ok(Reply::Value(Val::List(rows)))
    })
}

struct Change {
    tenant: String,
    id: String,
    url: Option<String>,
    types: Option<String>,
    active: Option<bool>,
}

/// `[asker, tenant, id, url or NULL, types or NULL, active or NULL]` -> BOOL.
pub(crate) fn change(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        Ok(Change {
            tenant: tenant(args)?,
            id: args.text(2)?.to_owned(),
            url: if args.is_null(3) { None } else { Some(args.text(3)?.to_owned()) },
            types: if args.is_null(4) { None } else { Some(types(args, 4)?) },
            active: if args.is_null(5) { None } else { Some(args.bool(5)?) },
        })
    });
    Box::pin(async move {
        let asked = asked?;
        if let Some(url) = &asked.url {
            address::check(url).await?;
        }
        let Some(old) = core.endpoint_in(&asked.tenant, &asked.id, None).await? else {
            return Ok(Reply::Value(Val::Bool(false)));
        };
        let args: [Param; 4] = [
            asked.id.as_str().into(),
            asked.url.unwrap_or(old.url).into(),
            asked.types.unwrap_or(old.events).into(),
            asked.active.unwrap_or(old.active).into(),
        ];
        let changed = core.store.run(endpoints::CHANGE, None, Some(&asked.tenant), &args).await?.count()?;
        Ok(Reply::Value(Val::Bool(changed > 0)))
    })
}

/// `[asker, tenant, id]` -> BOOL. Deliveries that wait end as dead.
pub(crate) fn remove(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, args.text(2)?.to_owned())));
    Box::pin(async move {
        let (tenant, id) = asked?;
        let args = [id.as_str().into()];
        let removed = core.store.run(endpoints::REMOVE, None, Some(&tenant), &args).await?.count()?;
        Ok(Reply::Value(Val::Bool(removed > 0)))
    })
}

/// `[asker, tenant, id, overlap seconds]` -> the new secret. The old one signs
/// too until the overlap ends.
pub(crate) fn rotate(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, args.text(2)?.to_owned(), args.int(3)?)));
    Box::pin(async move {
        let (tenant, id, overlap) = asked?;
        if !(0..=MOST_OVERLAP).contains(&overlap) {
            return Err(invalid("give an overlap from 0 to 604800 seconds"));
        }
        let old = core.endpoint_in(&tenant, &id, None).await?.ok_or_else(|| not_found("endpoint"))?;
        let secret = sign::new_secret()?;
        let sealed = core.sealer.seal(&secret, &belongs(&tenant, &id))?;
        let until = Time(Time::now().0.saturating_add(overlap * 1_000_000));
        let args: [Param; 4] = [id.as_str().into(), sealed.into(), old.secret.into(), until.into()];
        if core.store.run(endpoints::ROTATE, None, Some(&tenant), &args).await?.count()? == 0 {
            return Err(Error::refused("E_CONFLICT", "the secret was changed at the same moment; try again"));
        }
        Ok(Reply::Value(Val::Text(secret)))
    })
}
