//! The services. Arguments of the app start with `[asker, tenant]`.

use v2_db_use::{Param, Time};
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::core::{Core, Shared};
use crate::db::Txn;
use crate::errors::invalid;
use crate::outbox::REFUSED;
use crate::provider::Way;
use crate::queue::{self, Kind};
use crate::receivers;
use crate::send::{self, Notice, Sent};
use crate::ways::Ways;
use crate::store::*;

/// The tenant of the verified caller, or the named one where there is none.
fn tenant(args: Args<'_>) -> Result<String, Error> {
    let caller = if args.is_null(0) { "" } else { args.list(0)?.text(1)? };
    let named = if args.is_null(1) { "" } else { args.text(1)? };
    match (caller, named) {
        ("", named) if !named.is_empty() => Ok(named.to_owned()),
        ("", _) => Err(invalid("notify: there is no tenant here; pass tenant=...")),
        (caller, named) if named.is_empty() || named == caller => Ok(caller.to_owned()),
        _ => Err(Error::refused("E_FORBIDDEN", "a request works on its own tenant only; leave tenant out")),
    }
}

/// A text of 1 to `most` bytes, without the zero byte.
fn text(args: Args<'_>, index: usize, name: &str, most: usize) -> Result<String, Error> {
    let value = args.text(index)?;
    if value.is_empty() || value.len() > most || value.contains('\0') {
        return Err(invalid(format!("pass {name} of 1 to {most} bytes")));
    }
    Ok(value.to_owned())
}

/// The kind is also a part of an event type.
fn kind(args: Args<'_>, index: usize) -> Result<String, Error> {
    let kind = text(args, index, "kind", 100)?;
    if !kind.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)) {
        return Err(invalid("name a kind with letters, digits, `.`, `_` and `-`"));
    }
    Ok(kind)
}

/// A new random id in the form of a UUID (version 4).
pub(crate) fn new_id() -> Result<String, Error> {
    let mut b = [0_u8; 16];
    aws_lc_rs::rand::fill(&mut b).map_err(|_| Error::failed("internal", "notify: no random numbers"))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

/// `[]` -> the database entry, so that Python can begin its transaction on it.
pub(crate) fn open(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Value(Val::from(core.settings.database.as_str())))
    })
}

struct Asked {
    tenant: String,
    transaction: Option<i64>,
    user: String,
    kind: String,
    title: String,
    text: String,
    address: Option<String>,
    key: Option<String>,
    phone: Option<String>,
    devices: Option<Vec<String>>,
}

fn phone(args: Args<'_>, index: usize) -> Result<Option<String>, Error> {
    if args.is_null(index) {
        return Ok(None);
    }
    let number = args.text(index)?;
    receivers::phone(number)?;
    Ok(Some(number.to_owned()))
}

/// Each device token once.
fn devices(args: Args<'_>, index: usize) -> Result<Option<Vec<String>>, Error> {
    if args.is_null(index) {
        return Ok(None);
    }
    let list = args.list(index)?;
    if list.len() > receivers::MAX_DEVICES {
        return Err(invalid(format!("pass at most {} devices", receivers::MAX_DEVICES)));
    }
    let mut found = Vec::with_capacity(list.len());
    for at in 0..list.len() {
        let token = list.text(at)?;
        receivers::device(token)?;
        if !found.iter().any(|have| have == token) {
            found.push(token.to_owned());
        }
    }
    Ok(Some(found))
}

/// The address of the mail, refused here: later only a job could say so.
fn address(args: Args<'_>, index: usize) -> Result<Option<String>, Error> {
    if args.is_null(index) {
        return Ok(None);
    }
    let address = text(args, index, "address", 320)?;
    receivers::address(&address)?;
    Ok(Some(address))
}

fn title(args: Args<'_>, index: usize) -> Result<String, Error> {
    let title = text(args, index, "title", 200)?;
    if title.trim().is_empty() {
        return Err(invalid("pass a title"));
    }
    Ok(title)
}

fn asked(args: Args<'_>) -> Result<Asked, Error> {
    Ok(Asked {
        tenant: tenant(args)?,
        transaction: if args.is_null(2) { None } else { Some(args.int(2)?) },
        user: text(args, 3, "user", 255)?,
        kind: kind(args, 4)?,
        title: title(args, 5)?,
        text: text(args, 6, "text", 8192)?,
        address: address(args, 7)?,
        key: if args.is_null(8) { None } else { Some(text(args, 8, "key", 200)?) },
        phone: phone(args, 9)?,
        devices: devices(args, 10)?,
    })
}

async fn sent(core: &Core, asked: Asked) -> Result<Sent, Error> {
    let id = new_id()?;
    let notice = Notice {
        id: &id,
        user: &asked.user,
        kind: &asked.kind,
        title: &asked.title,
        text: &asked.text,
        address: asked.address.as_deref(),
        key: asked.key.as_deref().unwrap_or(&id),
        phone: asked.phone.as_deref(),
        devices: asked.devices.as_deref(),
    };
    let settings = &core.settings;
    // Old rows of this user go here: no work runs over all tenants.
    let before = Time(Time::now().0 - settings.keep_days * 86_400_000_000);
    let one = async |transaction: i64| {
        let ledger = Txn { core, tenant: &asked.tenant, transaction };
        let done = send::send(&ledger, &notice, settings.ways, settings.limits).await?;
        if matches!(done, Sent::New(_)) {
            let args: [Param; 2] = [notice.user.into(), before.into()];
            core.store.run(CLEAN, Some(transaction), Some(&asked.tenant), &args).await?;
            if core.mail.is_some() || core.phones.sms.is_some() || core.phones.push.is_some() {
                core.store.run(CLEAN_SENT, Some(transaction), Some(&asked.tenant), &args).await?;
            }
        }
        Ok(done)
    };
    match asked.transaction {
        Some(transaction) => one(transaction).await,
        None => core.store.transaction(async |t| one(t.id()).await).await,
    }
}

/// `[asker, tenant, transaction or NULL, user, kind, title, text, address or NULL,
/// key or NULL, phone or NULL, devices LIST or NULL]` -> `[id or NULL, "sent" | "again" | "limited"]`.
pub(crate) fn send(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(asked);
    Box::pin(async move {
        let (id, state) = match sent(&core, asked?).await? {
            Sent::New(id) => (Val::Text(id), "sent"),
            Sent::Again(id) => (Val::Text(id), "again"),
            Sent::Limited => (Val::Null, "limited"),
        };
        Ok(Reply::Value(Val::list([id, Val::from(state)])))
    })
}

/// `[asker, tenant, user, kind, ways LIST]`. An empty list silences the kind.
pub(crate) fn choose(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        let list = args.list(4)?;
        let names = (0..list.len()).map(|at| list.text(at)).collect::<Result<Vec<_>, _>>()?;
        Ok((tenant(args)?, text(args, 2, "user", 255)?, kind(args, 3)?, Ways::read(&names)?))
    });
    Box::pin(async move {
        let (tenant, user, kind, ways) = asked?;
        core.there(ways)?;
        let args: [Param; 4] = [new_id()?.into(), user.into(), kind.into(), ways.names().join(" ").into()];
        core.store.run(CHOOSE, None, Some(&tenant), &args).await?;
        Ok(Reply::Nothing)
    })
}

/// `[asker, tenant, user, kind]` -> the ways, chosen or default.
pub(crate) fn choice(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, text(args, 2, "user", 255)?, kind(args, 3)?)));
    Box::pin(async move {
        let (tenant, user, kind) = asked?;
        let args = [user.into(), kind.into()];
        let rows = core.store.run(CHOICE, None, Some(&tenant), &args).await?.rows()?;
        let ways = match rows.first() {
            Some(row) => row.get::<String>(WAYS)?,
            None => core.settings.ways.names().join(" "),
        };
        Ok(Reply::Value(Val::list(ways.split_whitespace().map(Val::from))))
    })
}

/// `[asker, tenant, user, limit]` -> `[id, kind, title, text, seen, made]` each.
pub(crate) fn inbox(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, text(args, 2, "user", 255)?, args.int(3)?)));
    Box::pin(async move {
        let (tenant, user, limit) = asked?;
        let args = [user.into(), limit.clamp(1, 100).into()];
        let mut rows = Vec::new();
        for row in core.store.run(INBOX, None, Some(&tenant), &args).await?.rows()? {
            rows.push(Val::list([
                Val::Text(row.get(ID)?),
                Val::Text(row.get(KIND)?),
                Val::Text(row.get(TITLE)?),
                Val::Text(row.get(BODY)?),
                Val::Bool(row.get(SEEN)?),
                Val::Int(row.get::<Time>(MADE)?.0 / 1_000_000),
            ]));
        }
        Ok(Reply::Value(Val::List(rows)))
    })
}

/// `[asker, tenant, user, id]` -> BOOL.
pub(crate) fn read(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        Ok((tenant(args)?, text(args, 2, "user", 255)?, text(args, 3, "id", 36)?))
    });
    Box::pin(async move {
        let (tenant, user, id) = asked?;
        let args = [user.into(), id.into()];
        let changed = core.store.run(READ, None, Some(&tenant), &args).await?.count()?;
        Ok(Reply::Value(Val::Bool(changed > 0)))
    })
}

/// `[asker, tenant, user, limit]` -> `[notification id, way, receiver, reason,
/// made]` for each number or device that the provider refused for good.
pub(crate) fn refused(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, text(args, 2, "user", 255)?, args.int(3)?)));
    Box::pin(async move {
        let (tenant, user, limit) = asked?;
        let args = [user.into(), REFUSED.into(), limit.clamp(1, 100).into()];
        let mut rows = Vec::new();
        for row in core.store.run(BAD, None, Some(&tenant), &args).await?.rows()? {
            rows.push(Val::list([
                Val::Text(row.get(NOTICE)?),
                Val::Text(row.get(WAY)?),
                Val::Text(row.get(RECEIVER)?),
                Val::Text(row.get(REASON)?),
                Val::Int(row.get::<Time>(MADE)?.0 / 1_000_000),
            ]));
        }
        Ok(Reply::Value(Val::List(rows)))
    })
}

/// `prepare`: the tables reach the database module.
pub(crate) fn load(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Nothing)
    })
}

/// `ready`: before the port is open.
pub(crate) fn ready(call: Call<Shared>) -> Work {
    Box::pin(async move {
        let core = call.instance().clone();
        core.store.load().await.map_err(|error| {
            let why = format!("notify: {} Run `vector2 migrate` when the tables are missing", error.message());
            Error::failed("not_ready", why)
        })?;
        if let Some(jobs) = core.jobs {
            let ways = [
                (core.mail.is_some(), Kind::Mail),
                (core.phones.sms.is_some(), Kind::Phone(Way::Sms)),
                (core.phones.push.is_some(), Kind::Phone(Way::Push)),
            ];
            if ways.iter().any(|(on, _)| *on) {
                core.same_database(jobs.open, "jobs")
                    .await
                    .map_err(|error| Error::failed("not_ready", format!("notify: {}", error.message())))?;
                if core.started.set(()).is_ok() {
                    for (_, kind) in ways.into_iter().filter(|(on, _)| *on) {
                        let (core, host) = (core.clone(), call.host().clone());
                        call.background(async move { queue::serve(core, jobs, kind, host.stopping()).await })?;
                    }
                }
            }
        }
        Ok(Reply::Nothing)
    })
}
