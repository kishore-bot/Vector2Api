//! What the app's Python code may ask. Arguments start with `[asker, tenant]`:
//! the asker of the running request or NULL, and a tenant or NULL. An account is
//! answered as `[id, tenant, username, permissions, enabled]`. No password, hash
//! or token ever goes back to Python.

use std::sync::Arc;

use v2_sdk::{Args, Call, Error, Level, Reply, Val, Work};

use crate::fault::Fault;
use crate::flows::{Caller, admin};
use crate::secret::Secret;
use crate::state::State;
use crate::store::Account;
use crate::web::request::asker;

/// A fault as the error of Python: REFUSED, so the text reaches the developer.
/// An internal one is a failed call: its text is only in the log.
fn said(state: &State, fault: &Fault) -> Error {
    if let Fault::Internal(text) = fault {
        (state.log)(Level::Error, &format!("login: {text}"));
        return Error::failed(fault.code(), fault.message());
    }
    Error::refused(fault.code(), fault.message())
}

fn row(account: &Account) -> Val {
    Val::list([
        Val::from(account.id.as_str()),
        Val::from(account.tenant.as_str()),
        Val::from(account.username.as_str()),
        Val::list(account.permissions.iter().map(|p| Val::from(p.as_str()))),
        Val::Bool(account.enabled),
    ])
}

fn words(args: Args<'_>, index: usize) -> Result<Vec<String>, Error> {
    let list = args.list(index)?;
    (0..list.len()).map(|at| list.text(at).map(str::to_owned)).collect()
}

/// Who asks, and the tenant to act in.
fn scope(state: &State, args: Args<'_>) -> Result<String, Error> {
    let caller = asker(args, 0)?.map(|a| Caller {
        tenant: a.tenant.to_owned(),
        user: a.user.to_owned(),
        limited: a.limited,
        permissions: a.permissions,
    });
    let named = if args.is_null(1) { None } else { Some(args.text(1)?) };
    admin::tenant_of(caller.as_ref(), named).map_err(|fault| said(state, &fault))
}

/// `[asker, tenant, username, password, permissions]`
pub(crate) fn create(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = scope(state, args)?;
        let password = Secret::new(args.text(3)?.to_owned());
        let account = admin::create(state, &tenant, args.text(2)?, &password, &words(args, 4)?)
            .await
            .map_err(|fault| said(state, &fault))?;
        Ok(Reply::Value(row(&account)))
    })
}

/// `[asker, tenant, id]`. Reading is allowed with an API key too.
pub(crate) fn user(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = match asker(args, 0)? {
            Some(a) if args.is_null(1) || args.text(1)? == a.tenant => a.tenant.to_owned(),
            Some(_) => return Err(said(state, &Fault::Forbidden("A request reads accounts of its own tenant only."))),
            None => scope(state, args)?,
        };
        let account = admin::user(state, &tenant, args.text(2)?).await.map_err(|f| said(state, &f))?;
        Ok(Reply::Value(row(&account)))
    })
}

/// `[asker, tenant, id, permissions]`
pub(crate) fn set_permissions(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = scope(state, args)?;
        admin::set_permissions(state, &tenant, args.text(2)?, &words(args, 3)?)
            .await
            .map_err(|fault| said(state, &fault))?;
        Ok(Reply::Nothing)
    })
}

/// `[asker, tenant, id, enabled]`
pub(crate) fn set_enabled(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = scope(state, args)?;
        admin::set_enabled(state, &tenant, args.text(2)?, args.bool(3)?)
            .await
            .map_err(|fault| said(state, &fault))?;
        Ok(Reply::Nothing)
    })
}

/// `[asker, tenant, id]`
pub(crate) fn delete(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = scope(state, args)?;
        admin::delete(state, &tenant, args.text(2)?).await.map_err(|fault| said(state, &fault))?;
        Ok(Reply::Nothing)
    })
}

/// `[asker, tenant, id]`
pub(crate) fn stop_two_step(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = scope(state, args)?;
        admin::stop_two_step(state, &tenant, args.text(2)?).await.map_err(|fault| said(state, &fault))?;
        Ok(Reply::Nothing)
    })
}

/// `[asker, tenant, id]` to how many API keys were removed.
pub(crate) fn remove_keys(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = scope(state, args)?;
        let removed = admin::remove_keys(state, &tenant, args.text(2)?).await.map_err(|f| said(state, &f))?;
        Ok(Reply::Value(Val::Int(removed)))
    })
}

/// `[asker, tenant, id]` to how many passkeys were removed.
pub(crate) fn remove_passkeys(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = scope(state, args)?;
        let removed = admin::remove_passkeys(state, &tenant, args.text(2)?).await.map_err(|f| said(state, &f))?;
        Ok(Reply::Value(Val::Int(removed)))
    })
}

/// `[asker, tenant, id]` to `[[id, name, added, last_used]...]`.
pub(crate) fn passkeys(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = scope(state, args)?;
        let all = admin::passkeys(state, &tenant, args.text(2)?).await.map_err(|f| said(state, &f))?;
        let rows = all.iter().map(|passkey| {
            Val::list([
                Val::from(passkey.id.as_str()),
                Val::from(passkey.name.as_str()),
                Val::Int(passkey.added),
                Val::Int(passkey.last_used),
            ])
        });
        Ok(Reply::Value(Val::list(rows)))
    })
}
