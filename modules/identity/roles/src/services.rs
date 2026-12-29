//! The services. Arguments start with the asker of the running request or NULL.
//! Only its handle is read: who it is comes from the engine.

pub(crate) mod authzen;
mod leaving;
mod person;

use std::sync::{Arc, OnceLock};

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::admin::{self, Change, RoleInfo};
use crate::code::Code;
use crate::engine::Engine;
use crate::fault::Fault;
use crate::refresh::{Log, Renewal};
use crate::rights::{Actor, rights};
use crate::store::db::DbStore;
use crate::store::{Mode, Store};
pub(crate) use leaving::{forget, forget_user};
pub(crate) use person::{person_erase, person_export};

pub struct State {
    engine: Option<Engine>,
    store: Option<DbStore>,
    /// The database entry of the tables, "" for `[db]`.
    database: String,
    authzen_resource: Option<String>,
    /// Set by `roles.ready/1`. Until then every call is refused.
    code: OnceLock<Code>,
    renewal: Renewal,
    log: Log,
}

/// What a call needs, once the app has started.
struct Ready<'a> {
    engine: &'a Engine,
    store: &'a DbStore,
    code: &'a Code,
}

impl State {
    pub(crate) fn new(engine: Option<Engine>, store: Option<DbStore>, database: String, authzen_resource: Option<String>, log: Log) -> Self {
        Self { engine, store, database, authzen_resource, code: OnceLock::new(), renewal: Renewal::default(), log }
    }

    fn ready(&self) -> Result<Ready<'_>, Fault> {
        let found = (&self.engine, &self.store, self.code.get());
        match found {
            (Some(engine), Some(store), Some(code)) => Ok(Ready { engine, store, code }),
            _ => Err(Fault::Unavailable(
                "stored roles are not running. Give the app Access(stored=StoredRoles()) and use them after the start"
                    .into(),
            )),
        }
    }

    /// The error as Python gets it. An internal one is only in the log.
    fn said(&self, fault: &Fault) -> Error {
        if let Fault::Internal(text) = fault {
            (self.log)(&format!("roles: {text}"));
        }
        fault.error()
    }
}

async fn asker(ready: &Ready<'_>, args: Args<'_>) -> Result<Option<Actor>, Fault> {
    if args.is_null(0) {
        return Ok(None);
    }
    let handle = args.list(0)?.int(0)?;
    Ok(Some(ready.engine.who(handle).await?))
}

async fn known(ready: &Ready<'_>, args: Args<'_>) -> Result<Actor, Fault> {
    let found = asker(ready, args).await?;
    found.ok_or_else(|| Fault::forbidden("roles are changed and read in a request of a known user"))
}

fn words(args: Args<'_>, index: usize) -> Result<Vec<String>, Error> {
    let list = args.list(index)?;
    (0..list.len()).map(|at| list.text(at).map(str::to_owned)).collect()
}

fn strings(values: Vec<String>) -> Val {
    Val::list(values.into_iter().map(Val::from))
}

/// `roles.load/1`: the tables reach the database module.
pub(crate) fn load(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let Some(store) = &state.store else {
            let message = "Access(stored=...) needs a database: add db and a database module to [modules] use";
            return Err(Error::refused("E_UNAVAILABLE", message));
        };
        store.load().await.map_err(|fault| not_ready(&fault))?;
        Ok(Reply::Nothing)
    })
}

fn not_ready(fault: &Fault) -> Error {
    let why = format!("roles: the stored roles cannot be read: {fault:?}. Run `vector2 migrate` to make their tables");
    Error::failed("not_ready", why)
}

/// `roles.ready/1`: once at each start, before the port is open. The first load
/// must work, then the background work keeps the table new.
pub(crate) fn ready(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = Arc::clone(call.instance());
        let (Some(engine), Some(store)) = (&state.engine, &state.store) else {
            return Err(Error::failed("not_ready", "roles: stored roles need the app and a database"));
        };
        let code = engine.code().await.map_err(|fault| not_ready(&fault))?;
        let code = code.ok_or_else(|| Error::failed("not_ready", "roles: the engine says the app has no stored roles"))?;
        store.load().await.map_err(|fault| not_ready(&fault))?;
        store.mark().await.map_err(|fault| not_ready(&fault))?;
        state.renewal.renew(&code, store, engine).await.map_err(|fault| not_ready(&fault))?;
        // Called once at each start. A second call changes nothing.
        if state.code.set(code).is_ok() {
            call.background(keep_new(Arc::clone(&state)))?;
        }
        Ok(Reply::Nothing)
    })
}

/// Ends when the module closes.
async fn keep_new(state: Arc<State>) {
    let mut failed = false;
    loop {
        let Ok(ready) = state.ready() else {
            return;
        };
        let every = ready.code.refresh;
        state.renewal.sleep(every).await;
        // A read that hangs must not hold the next one back.
        let renew = state.renewal.renew(ready.code, ready.store, ready.engine);
        let done = tokio::time::timeout(every * 2, renew).await;
        let good = matches!(done, Ok(Ok(())));
        if !good && !failed {
            (state.log)("roles: the stored roles cannot be read. Callers get a 503 until it works again");
        }
        failed = !good;
    }
}

/// `[asker, permission]`: whether the caller has it now, asked in the database.
pub(crate) fn fresh(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let permission = args.text(1)?;
        let has = async {
            let ready = state.ready()?;
            let Some(actor) = asker(&ready, args).await? else {
                return Ok(false);
            };
            has_now(ready.code, ready.store, &actor, permission).await
        };
        let has = has.await.map_err(|fault| state.said(&fault))?;
        Ok(Reply::Value(Val::Bool(has)))
    })
}

/// Without the lock, so requests do not wait for each other. The number is read
/// before and after: when it moved, the answer may mix two states and is asked again.
pub(crate) async fn has_now(code: &Code, store: &dyn Store, actor: &Actor, permission: &str) -> Result<bool, Fault> {
    if actor.user.is_empty() || actor.tenant.is_empty() {
        return Ok(false);
    }
    for _ in 0..3 {
        let before = store.number().await?;
        let session = store.session(Mode::Loose).await?;
        let mine = rights(code, &*session, actor).await?;
        if store.number().await? == before {
            return Ok(mine.contains(permission));
        }
    }
    Err(Fault::Unavailable("the roles are changing too fast to be read. Try again".into()))
}

async fn apply(state: &State, args: Args<'_>, change: Change) -> Result<(), Fault> {
    let ready = state.ready()?;
    let actor = known(&ready, args).await?;
    admin::change(ready.code, ready.store, &actor, &change).await?;
    // The change is stored. A table that cannot be read now refuses until it can.
    if let Err(fault) = state.renewal.changed(ready.code, ready.store, ready.engine).await {
        (state.log)(&format!("roles: a change is stored, but the table could not be read: {fault:?}"));
    }
    Ok(())
}

fn info(name: String, mut permissions: Vec<String>) -> Val {
    permissions.sort();
    permissions.dedup();
    Val::list([Val::from(name), strings(permissions), Val::Bool(false)])
}

macro_rules! service {
    ($name:ident, |$state:ident, $args:ident| $body:expr) => {
        pub(crate) fn $name(call: Call<Arc<State>>) -> Work {
            Box::pin(async move {
                let ($state, $args) = (call.instance(), call.args()?);
                $body
            })
        }
    };
}

// `[asker, name, permissions]`
service!(add_role, |state, args| {
    let (name, permissions) = (args.text(1)?.to_owned(), words(args, 2)?);
    let change = Change::Add { name: name.clone(), permissions: permissions.clone() };
    apply(state, args, change).await.map_err(|fault| state.said(&fault))?;
    Ok(Reply::Value(info(name, permissions)))
});

// `[asker, name, permissions]`
service!(change_role, |state, args| {
    let (name, permissions) = (args.text(1)?.to_owned(), words(args, 2)?);
    let change = Change::Set { name: name.clone(), permissions: permissions.clone() };
    apply(state, args, change).await.map_err(|fault| state.said(&fault))?;
    Ok(Reply::Value(info(name, permissions)))
});

// `[asker, name]`
service!(remove_role, |state, args| {
    let change = Change::Remove { name: args.text(1)?.to_owned() };
    apply(state, args, change).await.map_err(|fault| state.said(&fault))?;
    Ok(Reply::Nothing)
});

// `[asker, user, role, microseconds since 1970 or NULL]`
service!(give, |state, args| {
    let until = if args.is_null(3) { None } else { Some(args.int(3)?) };
    let change = Change::Give { user: args.text(1)?.to_owned(), role: args.text(2)?.to_owned(), until };
    apply(state, args, change).await.map_err(|fault| state.said(&fault))?;
    Ok(Reply::Nothing)
});

// `[asker, user, role]`
service!(take, |state, args| {
    let change = Change::Take { user: args.text(1)?.to_owned(), role: args.text(2)?.to_owned() };
    apply(state, args, change).await.map_err(|fault| state.said(&fault))?;
    Ok(Reply::Nothing)
});

// `[asker, role]` to the users.
service!(members, |state, args| {
    let role = args.text(1)?;
    let found = async {
        let ready = state.ready()?;
        let actor = known(&ready, args).await?;
        admin::members(ready.code, ready.store, &actor, role).await
    };
    Ok(Reply::Value(strings(found.await.map_err(|fault| state.said(&fault))?)))
});

// `[asker]` to `[[name, permissions, fixed]...]`
service!(roles, |state, args| {
    let found = async {
        let ready = state.ready()?;
        let actor = known(&ready, args).await?;
        admin::roles(ready.code, ready.store, &actor).await
    };
    let found: Vec<RoleInfo> = found.await.map_err(|fault| state.said(&fault))?;
    let rows = found
        .into_iter()
        .map(|role| Val::list([Val::from(role.name), strings(role.permissions), Val::Bool(role.fixed)]));
    Ok(Reply::Value(Val::list(rows)))
});

// `[asker, user]` to the names of the roles.
service!(roles_of, |state, args| {
    let user = args.text(1)?;
    let found = async {
        let ready = state.ready()?;
        let actor = known(&ready, args).await?;
        admin::roles_of(ready.code, ready.store, &actor, user).await
    };
    Ok(Reply::Value(strings(found.await.map_err(|fault| state.said(&fault))?)))
});

// `[asker, user, role]` to microseconds since 1970 or NULL.
service!(ends, |state, args| {
    let (user, role) = (args.text(1)?, args.text(2)?);
    let found = async {
        let ready = state.ready()?;
        let actor = known(&ready, args).await?;
        admin::ends(ready.code, ready.store, &actor, user, role).await
    };
    Ok(Reply::Value(found.await.map_err(|fault| state.said(&fault))?.map_or(Val::Null, Val::Int)))
});

// `[asker, tenant, user, role]`
service!(first_admin, |state, args| {
    let (tenant, user, role) = (args.text(1)?, args.text(2)?, args.text(3)?);
    let done = async {
        let ready = state.ready()?;
        let actor = asker(&ready, args).await?;
        admin::first_admin(ready.code, ready.store, actor.as_ref(), tenant, user, role).await?;
        if let Err(fault) = state.renewal.changed(ready.code, ready.store, ready.engine).await {
            (state.log)(&format!("roles: a change is stored, but the table could not be read: {fault:?}"));
        }
        Ok(())
    };
    done.await.map_err(|fault: Fault| state.said(&fault))?;
    Ok(Reply::Nothing)
});
