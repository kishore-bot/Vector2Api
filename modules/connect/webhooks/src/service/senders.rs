//! The named senders of incoming calls, and the messages that they sent.

use v2_db_use::{Param, Time};
use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::core::{Core, Shared};
use crate::db::sender_of;
use crate::errors::{invalid, not_found};
use crate::inbound::belongs;
use crate::repo::{Repo, Sender};
use crate::service::endpoints::MOST_OVERLAP;
use crate::service::tenant;
use crate::sign;
use crate::store::inbox;
use crate::store::tables::{BODY, MESSAGE, SENDER};

/// The secret that the other side gave, or a new one.
fn secret_of(given: Option<String>) -> Result<String, Error> {
    match given {
        Some(secret) => sign::key_of(&secret).map(|_| secret),
        None => sign::new_secret(),
    }
}

async fn owned(core: &Core, tenant: &str, id: &str) -> Result<Sender, Error> {
    let found = core.sender(id).await?.filter(|sender| sender.tenant == tenant);
    found.ok_or_else(|| not_found("sender"))
}

struct New {
    tenant: String,
    name: String,
    job: String,
    secret: Option<String>,
}

/// `[asker, tenant, name, job, secret or NULL]` -> `[id, secret]`.
pub(crate) fn add(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        Ok(New {
            tenant: tenant(args)?,
            name: args.text(2)?.to_owned(),
            job: args.text(3)?.to_owned(),
            secret: if args.is_null(4) { None } else { Some(args.text(4)?.to_owned()) },
        })
    });
    Box::pin(async move {
        let new = asked?;
        if new.name.is_empty() || new.name.len() > 64 {
            return Err(invalid("give the sender a name of 1 to 64 bytes"));
        }
        if !new.job.contains('.') || new.job.contains('/') || new.job.len() > 160 {
            return Err(invalid("name the job of the app as Class.method"));
        }
        let found = core.run(inbox::SENDER_ALL, None, &[new.tenant.as_str().into()]).await?.rows()?;
        if found.len() >= 100 {
            return Err(invalid("this tenant has 100 senders, the most; remove one"));
        }
        // A job that can never be added would answer every call with 503 for ever,
        // so it is asked with what a call gives it: these two inputs and no rights.
        let inputs = Val::list([Val::from("sender"), Val::from("message_id")]);
        core.jobs.check.ask(Val::list([Val::from(new.job.as_str()), inputs, Val::list([])])).await?;
        let id = sign::new_id()?;
        let secret = secret_of(new.secret)?;
        let sealed = core.sealer.seal(&secret, &belongs(&new.tenant, &id))?;
        let args: [Param; 5] =
            [new.tenant.into(), id.as_str().into(), new.name.into(), new.job.into(), sealed.into()];
        core.run(inbox::SENDER_ADD, None, &args).await?;
        Ok(Reply::Value(Val::list([Val::Text(id), Val::Text(secret)])))
    })
}

/// `[asker, tenant]` -> `[id, name, job]` each.
pub(crate) fn list(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(tenant);
    Box::pin(async move {
        let tenant = asked?;
        let mut rows = Vec::new();
        for row in core.run(inbox::SENDER_ALL, None, &[tenant.into()]).await?.rows()? {
            let sender = sender_of(&row)?;
            rows.push(Val::list([Val::Text(sender.id), Val::Text(sender.name), Val::Text(sender.job)]));
        }
        Ok(Reply::Value(Val::List(rows)))
    })
}

/// `[asker, tenant, id]` -> BOOL.
pub(crate) fn remove(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, args.text(2)?.to_owned())));
    Box::pin(async move {
        let (tenant, id) = asked?;
        let args = [tenant.into(), id.into()];
        let removed = core.run(inbox::SENDER_REMOVE, None, &args).await?.count()?;
        Ok(Reply::Value(Val::Bool(removed > 0)))
    })
}

/// `[asker, tenant, id, secret or NULL, overlap seconds]` -> the new secret.
pub(crate) fn rotate(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        let given = if args.is_null(3) { None } else { Some(args.text(3)?.to_owned()) };
        Ok((tenant(args)?, args.text(2)?.to_owned(), given, args.int(4)?))
    });
    Box::pin(async move {
        let (tenant, id, given, overlap) = asked?;
        if !(0..=MOST_OVERLAP).contains(&overlap) {
            return Err(invalid("give an overlap from 0 to 604800 seconds"));
        }
        let old = owned(&core, &tenant, &id).await?;
        let secret = secret_of(given)?;
        let sealed = core.sealer.seal(&secret, &belongs(&tenant, &id))?;
        let until = Time(Time::now().0.saturating_add(overlap * 1_000_000));
        let args: [Param; 5] =
            [tenant.into(), id.into(), sealed.into(), old.secret.into(), until.into()];
        if core.run(inbox::SENDER_ROTATE, None, &args).await?.count()? == 0 {
            return Err(Error::refused("E_CONFLICT", "the secret was changed at the same moment; try again"));
        }
        Ok(Reply::Value(Val::Text(secret)))
    })
}

/// `[asker, tenant, message id]` -> `[sender name, webhook id, body BYTES]`.
pub(crate) fn message(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((tenant(args)?, args.text(2)?.to_owned())));
    Box::pin(async move {
        let (tenant, id) = asked?;
        let args = [tenant.as_str().into(), id.into()];
        let rows = core.run(inbox::RECEIVED_ONE, None, &args).await?.rows()?;
        let row = rows.first().ok_or_else(|| not_found("message"))?;
        let sender = owned(&core, &tenant, &row.get::<String>(SENDER)?).await?;
        Ok(Reply::Value(Val::list([
            Val::Text(sender.name),
            Val::Text(row.get(MESSAGE)?),
            Val::Bytes(row.get::<String>(BODY)?.into_bytes()),
        ])))
    })
}
