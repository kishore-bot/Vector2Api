//! The services. Arguments start with the caller cell of the engine.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use aws_lc_rs::digest::{SHA256, digest};
use v2_db_use::Row;
use v2_sdk::{Call, Error, Reply, Val, Work};
use v2_userdata_contract::{Ask, export_reply};

use crate::access::{Caller, caller};
use crate::core::{Core, Shared};
use crate::database;
use crate::errors::{invalid, odd};
use crate::holders::{self, Holders};
use crate::people::People;
use crate::report::{Report, Table};
use crate::runner;
use crate::store::{ADD, ASKER, GIVEN, ID, KIND, ONE, PERSON, REPORT, STATE, TENANT};
use crate::walk::{Count, count, plan_digest};

/// The one person, for the audit row and for a finished request.
pub(crate) fn hash(tenant: &str, user: &str) -> String {
    let text = format!("userdata {}:{tenant}{user}", tenant.len());
    let mut hex = String::from("#");
    for byte in digest(&SHA256, text.as_bytes()).as_ref() {
        // Writing into a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn asker_of(caller: &Caller, person: &str) -> String {
    if caller.user == person { "self".into() } else { caller.user.clone() }
}

/// The caller and the user of `[asker, user, ..]`, when the caller may ask.
fn asked(call: &Call<Shared>) -> Result<(Caller, String), Error> {
    let args = call.args()?;
    let caller = caller(&args, 0)?;
    let person = args.text(1)?.to_owned();
    caller.may(&person, &call.instance().settings.permission)?;
    Ok((caller, person))
}

/// The report of a plan.
pub(crate) fn planned(counts: &[Count], notes: Vec<String>) -> Report {
    let mut tables = BTreeMap::new();
    // An export of the app may have the name of a module's table: one line holds
    // both, and it says "kept" only when all its rows stay.
    for one in counts {
        let new = || Table { planned: 0, removed: 0, given: 0, kept: one.kept.clone() };
        let table = tables.entry(one.table.clone()).or_insert_with(new);
        table.planned += one.rows;
        if one.kept.is_empty() {
            table.kept.clear();
        }
    }
    Report { tables, notes }
}

async fn record(
    core: &Core,
    transaction: Option<i64>,
    who: (&Caller, &str),
    kind: &str,
    state: &str,
    plan: (&str, &Report),
) -> Result<String, Error> {
    let (caller, person) = who;
    // Only a running erase needs the user id.
    let stored = if state == "running" { person.to_owned() } else { hash(&caller.tenant, person) };
    let args = [
        caller.tenant.as_str().into(),
        stored.as_str().into(),
        asker_of(caller, person).as_str().into(),
        kind.into(),
        state.into(),
        plan.0.into(),
        plan.1.text().as_str().into(),
    ];
    core.store.run(ADD, transaction, None, &args).await?.row()?.get(ID)
}

/// The row of a request, when there is one with this id.
async fn request(core: &Core, id: &str) -> Result<Option<Row>, Error> {
    match core.store.run(ONE, None, None, &[id.into()]).await {
        Ok(answer) => Ok(answer.rows()?.pop()),
        // An id that no row can have.
        Err(error) if v2_db_use::reason(&error) == v2_db_use::Reason::Invalid => Ok(None),
        Err(error) => Err(error),
    }
}

/// A later block goes on only for the export that was recorded: the same
/// tenant, the same caller and the same person.
pub(crate) fn same_export(row: (&str, &str, &str, &str), caller: &Caller, person: &str) -> bool {
    let (kind, tenant, asker, stored) = row;
    kind == "export"
        && tenant == caller.tenant
        && asker == asker_of(caller, person)
        && stored == hash(&caller.tenant, person)
}

/// One block of an export. The cursor is the id of its audit row, the place and
/// the place's own cursor, on a line each.
async fn block(core: &Core, caller: &Caller, person: &str, cursor: Option<&str>) -> Result<Reply, Error> {
    let holders = core.holders()?;
    let names = holders.names();
    let wrong = || invalid("this cursor is not from the block before");
    let (id, at, after, mut report) = match cursor {
        None => {
            let id = record(core, None, (caller, person), "export", "done", ("", &Report::default())).await?;
            (id, 0, None, Report::default())
        }
        Some(cursor) => {
            let mut parts = cursor.splitn(3, '\n');
            let (id, name, after) = (parts.next(), parts.next(), parts.next());
            let (Some(id), Some(name), Some(after)) = (id, name, after) else { return Err(wrong()) };
            let row = request(core, id).await?.ok_or_else(wrong)?;
            let report = Report::read(&row.get::<String>(REPORT)?);
            let row = [KIND, TENANT, ASKER, PERSON].map(|col| row.get::<String>(col));
            let [kind, tenant, asker, stored] = row;
            if !same_export((&kind?, &tenant?, &asker?, &stored?), caller, person) {
                return Err(wrong());
            }
            let at = names.iter().position(|one| one == name).ok_or_else(wrong)?;
            (id.to_owned(), at, (!after.is_empty()).then(|| after.to_owned()), report)
        }
    };
    if at >= names.len() {
        return Ok(export_reply(Vec::new(), None));
    }
    let ask = Ask { tenant: caller.tenant.clone(), user: person.to_owned(), after };
    let (parts, next) = holders.export(at, &ask).await?;
    // Counted before the rows leave, so none leaves without a trace.
    if parts.iter().any(|part| !part.rows.is_empty()) {
        report.give(&parts);
        core.store.run(GIVEN, None, None, &[id.as_str().into(), report.text().as_str().into()]).await?;
    }
    let next = match next {
        Some(next) => Some(format!("{id}\n{}\n{next}", names[at])),
        None => names.get(at + 1).map(|name| format!("{id}\n{name}\n")),
    };
    Ok(export_reply(parts, next))
}

/// `[asker, user, cursor or NULL]` -> `[[[table, kept, [row]]], next or NULL]`.
pub(crate) fn export(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let read = asked(&call).and_then(|who| {
        let args = call.args()?;
        let cursor = if args.is_null(2) { None } else { Some(args.text(2)?.to_owned()) };
        Ok((who, cursor))
    });
    Box::pin(async move {
        let ((caller, person), cursor) = read?;
        block(&core, &caller, &person, cursor.as_deref()).await
    })
}

/// `[asker, user]` -> `[digest, [[table, rows, kept]], [note]]`.
pub(crate) fn plan(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let read = asked(&call);
    Box::pin(async move {
        let (caller, person) = read?;
        caller.full()?;
        let holders = core.holders()?;
        let counts = count(holders, &caller.tenant, &person).await?;
        let digest = plan_digest(&caller.tenant, &person, &counts);
        let tables = counts.iter().map(|one| {
            Val::list([Val::from(one.table.as_str()), Val::Int(one.rows), Val::from(one.kept.as_str())])
        });
        let notes = holders.notes.iter().map(|note| Val::from(note.as_str()));
        Ok(Reply::Value(Val::list([Val::Text(digest), Val::list(tables), Val::list(notes)])))
    })
}

/// `[asker, user, digest]` -> the id of the request. The digest is compared here,
/// once: a plan that changed is asked again.
pub(crate) fn erase(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let read = asked(&call).and_then(|who| Ok((who, call.args()?.text(2)?.to_owned())));
    Box::pin(async move {
        let ((caller, person), confirmed) = read?;
        caller.full()?;
        let holders = core.holders()?;
        let counts = count(holders, &caller.tenant, &person).await?;
        if plan_digest(&caller.tenant, &person, &counts) != confirmed {
            return Err(Error::refused("E_CONFLICT", "the data changed since the plan. Ask for a new plan"));
        }
        let report = planned(&counts, holders.notes.clone());
        // The request and its job are stored together, or not at all.
        let id = core
            .store
            .transaction(async |transaction| {
                let t = Some(transaction.id());
                let id = record(&core, t, (&caller, &person), "erase", "running", (&confirmed, &report)).await?;
                runner::put(&core, &caller.tenant, &id, 0, t).await?;
                Ok(id)
            })
            .await?;
        Ok(Reply::Value(Val::Text(id)))
    })
}

fn may_read(core: &Core, caller: &Caller, row: &Row) -> Result<(), Error> {
    let asker: String = row.get(ASKER)?;
    let person: String = row.get(PERSON)?;
    let own = if asker == "self" {
        person == caller.user || person == hash(&caller.tenant, &caller.user)
    } else {
        asker == caller.user
    };
    let allowed = caller.permissions.contains(&core.settings.permission);
    if (own && !caller.user.is_empty()) || allowed { Ok(()) } else { Err(unknown()) }
}

fn unknown() -> Error {
    Error::refused("E_NOT_FOUND", "there is no such request")
}

/// `[asker, id]` -> `[state, report as JSON]`, for who asked or holds the
/// permission, in the tenant of the request only.
pub(crate) fn status(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let read = call.args().and_then(|args| Ok((caller(&args, 0)?, args.text(1)?.to_owned())));
    Box::pin(async move {
        let (caller, id) = read?;
        let row = &request(&core, &id).await?.ok_or_else(unknown)?;
        if row.get::<String>(TENANT)? != caller.tenant {
            return Err(unknown());
        }
        may_read(&core, &caller, row)?;
        let state: String = row.get(STATE)?;
        let report: String = row.get(REPORT)?;
        Ok(Reply::Value(Val::list([Val::Text(state), Val::Text(report)])))
    })
}

/// `userdata.databases/1`: `[[entry, ..]]`, from `vector2.userdata` before the
/// start ends: the database entries that hold models of the app. Only the first
/// call counts.
pub(crate) fn databases(core: &Shared, args: v2_sdk::Args<'_>) -> Result<Reply, Error> {
    let Val::List(items) = args.to_val() else { return Err(invalid("userdata.databases takes one list")) };
    let [Val::List(entries)] = items.as_slice() else { return Err(invalid("userdata.databases takes one list")) };
    let entries = entries.iter().map(|entry| match entry {
        Val::Text(entry) => Ok(entry.clone()),
        _ => Err(invalid("a database entry is a text")),
    });
    let _ = core.databases.set(entries.collect::<Result<_, _>>()?);
    Ok(Reply::Nothing)
}

pub(crate) fn load(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Nothing)
    })
}

/// `userdata.ready/1`: reads the marked methods, so a mistake stops the start,
/// and runs the erases, also those of before a stop.
pub(crate) fn ready(call: Call<Shared>) -> Work {
    Box::pin(async move {
        let core = call.instance().clone();
        core.store.load().await.map_err(|error| {
            let why = format!("userdata: {} Run `vector2 migrate` when the tables are missing", error.message());
            Error::failed("not_ready", why)
        })?;
        // A request and its job go in one transaction.
        match core.jobs.open.ask(Val::list([])).await? {
            Reply::Value(Val::Text(entry)) if entry == core.settings.database => {}
            _ => return Err(invalid("set [userdata] database and [jobs] database to the same entry")),
        }
        let marked = match core.works {
            Some(works) => match works.ask(Val::list([Val::from("userdata")])).await? {
                Reply::Value(value) => holders::marked(&value)?,
                _ => return Err(odd("engine.works/1")),
            },
            None => Default::default(),
        };
        let databases = database::find(&core, call.host()).await?;
        core.set_holders(Holders::new(&core.modules, marked, databases, core.work, core.settings.work_seconds));
        if core.started.set(()).is_ok() {
            let (core, host) = (core.clone(), call.host().clone());
            call.background(async move { runner::serve(core, host.stopping()).await })?;
        }
        Ok(Reply::Nothing)
    })
}
