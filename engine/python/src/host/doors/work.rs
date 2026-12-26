//! `engine.works/1` and `engine.work/1` (door 3): a module sees the methods that are
//! marked for it, and has one run. Only the module that a mark names may see or run
//! it; the engine knows who asks from the instance, never from the arguments.

use std::sync::{Arc, Weak};

use v2_abi::{Cell, FAILED, OK, REFUSED, Value};
use v2_core::limits::Gate;
use v2_loader::{Completer, Owned, Switch, cell_answer, failure};
use v2_schema::parse_json;
use v2_security::{Identity, MAX_NAME, MAX_PERMISSIONS, Verified, valid_permission};

use super::{Engine, read};
use crate::bridge::inbox::Inbox;
use crate::bridge::work_queue::{WorkJob, WorkReply};
use crate::declare::WorkInfo;

/// The longest time limit of one run, in seconds (a year).
const MOST_SECONDS: i64 = 31_536_000;
/// The longest text of a refusal.
const MOST_TEXT: usize = 500;

/// What the app binds for these services, when its server is made.
pub(crate) struct WorkDoor {
    /// The place of a method is its number.
    pub list: Arc<[Arc<WorkInfo>]>,
    /// Weak: the server owns the inbox.
    pub inbox: Weak<Inbox>,
    pub seats: Arc<Gate>,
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

fn permissions(cell: &Cell<'_>) -> Result<Vec<String>, Refused> {
    let wrong = || refused("E_VALIDATION", format!("permissions is a LIST of up to {MAX_PERMISSIONS} names"));
    let Value::List(items) = cell.get() else {
        return Err(wrong());
    };
    if items.len() > MAX_PERMISSIONS {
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
    /// `[module TEXT]`: the methods marked for this module.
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
        let Some(door) = door.as_ref() else {
            return done.answer(failure(FAILED, "unavailable", "the app is not running"));
        };
        let list = door.list.iter().enumerate().filter(|(_, one)| one.module == asker);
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
            ])
        });
        done.answer(cell_answer(OK, Owned::List(list.collect())));
    }

    /// `[number, tenant, user, permissions, input, seconds, id]`. A run that does not
    /// start is a refusal; one that ran answers `[status, body]`.
    pub(super) fn work(&self, asker: &str, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
        let door = read(&self.work);
        let Some(door) = door.as_ref() else {
            return done.answer(failure(FAILED, "unavailable", "the app is not running"));
        };
        let (mut job, seat) = match admit(door, asker, args) {
            Ok(admitted) => admitted,
            Err(Refused(code, message)) => {
                let message: String = message.chars().take(MOST_TEXT).collect();
                return done.answer(failure(REFUSED, code, &message));
            }
        };
        job.reply = WorkReply::new(done, seat);
        let stopping = |job: WorkJob| {
            job.reply.refuse("E_UNAVAILABLE", "the app is stopping and takes no new work");
        };
        let Some(inbox) = door.inbox.upgrade() else {
            return stopping(job);
        };
        match inbox.push_work(job) {
            Ok(id) => {
                let inbox = door.inbox.clone();
                switch.arm(move || {
                    if let Some(inbox) = inbox.upgrade() {
                        inbox.cancel_work(id);
                    }
                });
            }
            Err(job) => stopping(job),
        }
    }
}

/// Checks the arguments and takes a seat. The reply of the job is not set yet.
fn admit(
    door: &WorkDoor,
    asker: &str,
    args: &Cell<'_>,
) -> Result<(WorkJob, v2_core::limits::Permit), Refused> {
    let shape = || {
        refused(
            "E_VALIDATION",
            "engine.work takes [number, tenant, user, permissions, input, seconds, id]",
        )
    };
    let Value::List([number, tenant, user, names, input, seconds, id]) = args.get() else {
        return Err(shape());
    };
    let (Value::Int(number), Value::Bytes(input), Value::Int(seconds)) =
        (number.get(), input.get(), seconds.get())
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
    let permissions = permissions(names)?;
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
    let who = tenant.map(|tenant| {
        let user = user.unwrap_or_default().to_owned();
        Verified::new(Arc::new(Identity::new(tenant.to_owned(), user, permissions, None)))
    });
    let job = WorkJob {
        id: 0,
        work,
        who,
        input,
        seconds: seconds.unsigned_abs(),
        name,
        reply: WorkReply::empty(),
    };
    Ok((job, seat))
}
