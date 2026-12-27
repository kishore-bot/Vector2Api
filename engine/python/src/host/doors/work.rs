//! `engine.works/1` and `engine.work/1` (door 3): a module sees the methods that are
//! marked for it, and has one run. Only the module that a mark names may see or run
//! it; the engine knows who asks from the instance, never from the arguments.

use std::sync::{Arc, Weak};

use v2_abi::{Cell, FAILED, OK, REFUSED, Value};
use v2_core::limits::{Gate, Permit};
use v2_loader::{Completer, Owned, Switch, cell_answer, failure};
use v2_schema::parse_json;
use v2_security::{AccessTable, MAX_NAME, MAX_PERMISSIONS, valid_permission};

use super::work_rights::{Direct, Rights, identity_of};
use super::{Engine, read};
use crate::bridge::inbox::Inbox;
use crate::bridge::work_queue::{WorkJob, WorkReply};
use crate::declare::WorkInfo;

/// The longest time limit of one run, in seconds (a year).
const MOST_SECONDS: i64 = 31_536_000;
/// The longest text of a refusal.
const MOST_TEXT: usize = 500;
/// The most permission names of a run when the app has roles.
const MAX_WITH_ROLES: usize = 1024 + MAX_PERMISSIONS;

/// A run that may start, once the rights of its user are known.
struct Admitted {
    job: WorkJob,
    seat: Permit,
    /// The tenant, the user ("" without one), the stored names and `limited`.
    asker: Option<(String, String, Vec<String>, bool)>,
}

/// `(module, handler, options)` of one marked route.
pub(crate) type Marked = (String, String, Vec<(String, Owned)>);

/// What the app binds for these services, when its server is made.
pub(crate) struct WorkDoor {
    /// The place of a method is its number.
    pub list: Arc<[Arc<WorkInfo>]>,
    /// Weak: the server owns the inbox.
    pub inbox: Weak<Inbox>,
    pub seats: Arc<Gate>,
    /// The roles of the app, which count for work too.
    pub roles: Option<Arc<AccessTable>>,
    /// The rights of today, when an auth module can say them.
    pub rights: Option<Arc<Rights>>,
    /// The routes with a step of a module: `(module, handler, options)`. The
    /// module reads them with `engine.works/1`, to check them at the start.
    pub gated: Vec<Marked>,
}

/// Why a run does not start.
struct Refused(&'static str, String);

fn refused(code: &'static str, message: impl Into<String>) -> Refused {
    Refused(code, message.into())
}

fn text_or_null<'a>(cell: &'a Cell<'_>, what: &str) -> Result<Option<&'a str>, Refused> {
    match cell.get() {
        Value::Null => Ok(None),
        Value::Text(text) if !text.is_empty() && text.len() <= MAX_NAME => Ok(Some(text)),
        _ => Err(refused("E_VALIDATION", format!("{what} is a TEXT up to {MAX_NAME} bytes, or NULL"))),
    }
}

fn permissions(cell: &Cell<'_>, most: usize) -> Result<Vec<String>, Refused> {
    let wrong = || refused("E_VALIDATION", format!("permissions is a LIST of up to {most} names"));
    let Value::List(items) = cell.get() else {
        return Err(wrong());
    };
    if items.len() > most {
        return Err(wrong());
    }
    items
        .iter()
        .map(|item| match item.get() {
            Value::Text(name) if valid_permission(name) => Ok(name.to_owned()),
            _ => Err(wrong()),
        })
        .collect()
}

impl Engine {
    /// `[module TEXT]`: the methods marked for this module, as `[number, name,
    /// options, input schema, about, needs_caller]`. While a module prepares, the
    /// marked routes (number -1) are not in it yet.
    pub(super) fn works(&self, asker: &str, args: &Cell<'_>, done: Completer) {
        let module = match args.get() {
            Value::List([one]) => match one.get() {
                Value::Text(module) => Some(module),
                _ => None,
            },
            _ => None,
        };
        let Some(module) = module else {
            return done.answer(failure(FAILED, "args", "engine.works takes a list: [module]"));
        };
        if module != asker {
            let message = "a module sees only the work that is marked for it";
            return done.answer(failure(REFUSED, "E_FORBIDDEN", message));
        }
        let door = read(&self.work);
        let listed = match door.as_ref() {
            Some(door) => Some(door.list.clone()),
            None => read(&self.listed).clone(),
        };
        let Some(listed) = listed else {
            return done.answer(failure(FAILED, "unavailable", "the app is not running"));
        };
        let list = listed.iter().enumerate().filter(|(_, one)| one.module == asker);
        let list = list.map(|(number, info)| {
            let options = info.options.iter().map(|(name, value)| {
                Owned::List(vec![Owned::Text(name.clone()), value.clone()])
            });
            Owned::List(vec![
                Owned::Int(i64::try_from(number).unwrap_or(i64::MAX)),
                Owned::Text(info.name.clone()),
                Owned::List(options.collect()),
                Owned::Text(info.schema.clone()),
                Owned::Text(info.about.clone()),
                Owned::Bool(info.needs_caller),
            ])
        });
        let gated = door.as_ref().map_or(&[][..], |door| &door.gated);
        let gated = gated.iter().filter(|(module, ..)| module == asker);
        // No work has the number -1: these can be read and never run.
        let gated = gated.map(|(_, name, options)| {
            let options = options.iter().map(|(name, value)| {
                Owned::List(vec![Owned::Text(name.clone()), value.clone()])
            });
            Owned::List(vec![
                Owned::Int(-1),
                Owned::Text(name.clone()),
                Owned::List(options.collect()),
                Owned::Text(String::new()),
                Owned::Text(String::new()),
                Owned::Bool(false),
            ])
        });
        done.answer(cell_answer(OK, Owned::List(list.chain(gated).collect())));
    }

    /// `[number, tenant, user, permissions, input, seconds, id, limited]`. `limited`
    /// is true when the work was asked for with a limited credential, such as an API
    /// key. A run that does not start is a refusal; one that ran answers
    /// `[status, body]`.
    pub(super) fn work(&self, asker: &str, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
        let door = read(&self.work);
        let Some(door) = door.as_ref() else {
            return done.answer(failure(FAILED, "unavailable", "the app is not running"));
        };
        let Admitted { mut job, seat, asker: who } = match admit(door, asker, args) {
            Ok(admitted) => admitted,
            Err(Refused(code, message)) => {
                let message: String = message.chars().take(MOST_TEXT).collect();
                return done.answer(failure(REFUSED, code, &message));
            }
        };
        job.reply = WorkReply::new(done, seat);
        let roles = door.roles.clone();
        let inbox = door.inbox.clone();
        // Work without a user, such as a listener or a schedule, asks nothing.
        let ask = door.rights.clone().filter(|_| who.as_ref().is_some_and(|who| !who.1.is_empty()));
        let Some(rights) = ask else {
            return start(job, who, roles.as_deref(), Direct::NotAsked, &inbox, switch);
        };
        let Some(runtime) = self.runtime() else {
            return job.reply.refuse("E_UNAVAILABLE", "the app is not running");
        };
        let limit = self.deadline();
        let cancel = Arc::clone(switch);
        // Dropping the job (an abort) answers that the work was cancelled.
        // The task waits until its abort is armed: else it could arm `cancel_work`
        // first, and the arm below would take that away.
        let (armed, ready) = tokio::sync::oneshot::channel::<()>();
        let task = runtime.spawn(async move {
            if ready.await.is_err() {
                return;
            }
            let (tenant, user) = who.as_ref().map_or(("", ""), |who| (&*who.0, &*who.1));
            match rights.ask(tenant, user, limit).await {
                Ok(today) => start(job, who, roles.as_deref(), today, &inbox, &cancel),
                // The run costs no try: the module asks again later.
                Err(()) => {
                    let message = "the rights of the account cannot be read now";
                    // Not `E_UNAVAILABLE`, which means that every seat is taken.
                    job.reply.refuse("E_ROLES_UNREAD", message);
                }
            }
        });
        switch.arm(move || task.abort());
        // Fails only when the arm has just aborted the task.
        let _ = armed.send(());
    }
}

/// Says who the run is for, and gives it to the Python thread.
fn start(
    mut job: WorkJob,
    who: Option<(String, String, Vec<String>, bool)>,
    roles: Option<&AccessTable>,
    today: Direct,
    inbox: &Weak<Inbox>,
    switch: &Switch,
) {
    if let Some((tenant, user, stored, limited)) = who {
        match identity_of(roles, &tenant, &user, stored, limited, today) {
            Ok(identity) => job.who = Some(identity),
            // A code of its own: it is no full house, and the log must say so.
            Err(()) => return job.reply.refuse("E_ROLES_UNREAD", "the roles cannot be read now"),
        }
    }
    let stopping = |job: WorkJob| {
        job.reply.refuse("E_UNAVAILABLE", "the app is stopping and takes no new work");
    };
    let Some(strong) = inbox.upgrade() else {
        return stopping(job);
    };
    match strong.push_work(job) {
        Ok(id) => {
            let inbox = inbox.clone();
            switch.arm(move || {
                if let Some(inbox) = inbox.upgrade() {
                    inbox.cancel_work(id);
                }
            });
        }
        Err(job) => stopping(job),
    }
}

/// Checks the arguments and takes a seat. The reply of the job is not set yet.
fn admit(
    door: &WorkDoor,
    asker: &str,
    args: &Cell<'_>,
) -> Result<Admitted, Refused> {
    let shape = || {
        refused(
            "E_VALIDATION",
            "engine.work takes [number, tenant, user, permissions, input, seconds, id, limited]",
        )
    };
    let Value::List([number, tenant, user, names, input, seconds, id, limited]) = args.get() else {
        return Err(shape());
    };
    let (Value::Int(number), Value::Bytes(input), Value::Int(seconds), Value::Bool(limited)) =
        (number.get(), input.get(), seconds.get(), limited.get())
    else {
        return Err(shape());
    };
    let found = usize::try_from(number).ok().and_then(|at| Some((at, door.list.get(at)?)));
    let Some((work, info)) = found else {
        return Err(refused("E_NOT_FOUND", "no work has this number"));
    };
    if info.module != asker {
        return Err(refused("E_FORBIDDEN", "only the module that the mark names may run it"));
    }
    if !(1..=MOST_SECONDS).contains(&seconds) {
        return Err(refused("E_VALIDATION", "seconds is a time limit from 1 to 31536000"));
    }
    let tenant = text_or_null(tenant, "tenant")?;
    let user = text_or_null(user, "user")?;
    // With roles a caller has more names than a token: what the roles add too.
    let most = match door.roles {
        Some(_) => MAX_WITH_ROLES,
        None => MAX_PERMISSIONS,
    };
    let permissions = permissions(names, most)?;
    let name = text_or_null(id, "id")?.map(str::to_owned);
    if tenant.is_none() && info.needs_caller {
        let message = format!("{} takes a Caller, so the run needs a tenant", info.name);
        return Err(refused("E_FORBIDDEN", message));
    }
    let input = if input.is_empty() { &b"{}"[..] } else { input };
    let input = parse_json(&info.input, input).map_err(|problems| {
        let lines = problems.iter().map(|one| match &*one.field {
            "" => one.message.clone(),
            field => format!("{field}: {}", one.message),
        });
        let lines = lines.collect::<Vec<_>>().join("; ");
        refused("E_VALIDATION", format!("the input does not fit {}: {lines}", info.name))
    })?;
    let Some(seat) = door.seats.enter() else {
        let message = "all seats for work are taken ([limits] max_work)";
        return Err(refused("E_UNAVAILABLE", message));
    };
    let user = user.unwrap_or_default();
    let who = tenant.map(|tenant| (tenant.to_owned(), user.to_owned(), permissions, limited));
    let job = WorkJob {
        id: 0,
        work,
        who: None,
        input,
        seconds: seconds.unsigned_abs(),
        name,
        reply: WorkReply::empty(),
    };
    Ok(Admitted { job, seat, asker: who })
}
