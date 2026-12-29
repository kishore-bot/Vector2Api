//! The four services of a database module, as the SDK calls them. Each copies its
//! arguments into owned values first, because the work may wait for a database.

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::backend::Backend;
use crate::glue::Glue;
use crate::person_wire;

/// The arguments as owned values: one value for each argument.
fn owned<B: Backend>(call: &Call<Glue<B>>) -> Result<Vec<Val>, Error> {
    match call.args()?.to_val() {
        Val::List(items) => Ok(items),
        _ => Err(Error::failed("E_INTERNAL", "the arguments must be one list")),
    }
}

/// `db.load/1`: `[entry, catalog, plans, owner]`. A sync service: it answers at once,
/// because `module_call` refuses a later answer.
pub fn load<B: Backend>(glue: &Glue<B>, args: Args<'_>) -> Result<Reply, Error> {
    match args.to_val() {
        Val::List(items) => glue.load(&items),
        _ => Err(Error::failed("E_INTERNAL", "the arguments must be one list")),
    }
}

/// `db.fixed/1`: `[entry, owner, statements, schema steps]`. A sync service, as
/// `db.load/1` is.
pub fn fixed<B: Backend>(glue: &Glue<B>, args: Args<'_>) -> Result<Reply, Error> {
    match args.to_val() {
        Val::List(items) => glue.fixed(&items),
        _ => Err(Error::failed("E_INTERNAL", "the arguments must be one list")),
    }
}

/// `db.cache/1`: `[pairs of [cache], flavor, [[entry, database]]]`. Private: the
/// engine asks it at the start of an app with `[cache]`.
pub fn cache<B: Backend>(glue: &Glue<B>, args: Args<'_>) -> Result<Reply, Error> {
    match args.to_val() {
        Val::List(items) => glue.cache_server(&items),
        _ => Err(Error::failed("E_INTERNAL", "the arguments must be one list")),
    }
}

/// `db.cache_counts/1`: `[]`. `[hits, misses, fallbacks]` of this worker, or
/// NULL without `[cache]`. Private, for `pulse`.
pub fn cache_counts<B: Backend>(glue: &Glue<B>, _args: Args<'_>) -> Result<Reply, Error> {
    Ok(glue.cache_counts())
}

/// `db.run/1`: `[plan, transaction or NULL, tenant or NULL, now, arguments, json]`.
pub fn run<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move {
        glue.run_with(&items?, None, |watch| {
            let _ = call.background(watch);
        }).await
    })
}

/// `db.run_locked/1`: the name of the lock, then the items of `db.run/1`.
pub fn run_locked<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move {
        let items = items?;
        let Some((Val::Text(name), run)) = items.split_first() else {
            return Err(Error::failed("E_INTERNAL", "db.run_locked/1 needs the name of the lock first"));
        };
        glue.run_with(run, Some(name), |_| {}).await
    })
}

/// `db.begin_locked/1`: `[entry, caller's transaction, lock name, tenant]`.
pub fn begin_locked<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.begin_locked(&items?).await })
}

/// `db.first/1`: the entry, the caller, the lock, then the items of `db.run/1`.
pub fn first<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.first(&items?).await })
}

/// `db.begin/1`: `[entry, writes]`. Answers the transaction number.
pub fn begin<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.begin(&items?).await })
}

/// Checks all entries that require a database security check before serving.
pub fn ready<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    Box::pin(async move {
        for entry in B::ready_entries(&glue.inner.settings) {
            let (catalog, steps) = glue.own_for_ready(&entry);
            B::ready(&glue.inner.settings, &entry, &catalog, &steps).await?;
        }
        Ok(Reply::Nothing)
    })
}

/// `db.alive/1`: `[entry]`. Answers when the database of the entry answers.
pub fn alive<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.alive(&items?).await })
}

/// `db.test_database/1`: `[step, entry, name, flavor]`. Private, for `testing`.
pub fn test_database<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let asked = call.args().and_then(|args| {
        let text = |at| args.text(at).map(str::to_owned);
        Ok([text(0)?, text(1)?, text(2)?, text(3)?])
    });
    Box::pin(async move {
        let [step, entry, name, flavor] = asked?;
        B::test_database(&glue.inner.settings, &step, &entry, &name, &flavor).await?;
        Ok(Reply::Nothing)
    })
}

/// `db.command/1`: `[entry, folder, words, flavor]`. Answers `[exit, text]`.
pub fn command<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.command(&items?).await })
}

/// `db.person_export/1`: `[tenant, user, after or NULL, entry]`. Private.
pub fn person_export<B: Backend>(call: Call<Glue<B>>) -> Work {
    person(call, false)
}

/// `db.person_erase/1`: the same arguments. Private.
pub fn person_erase<B: Backend>(call: Call<Glue<B>>) -> Work {
    person(call, true)
}

fn person<B: Backend>(call: Call<Glue<B>>, erase: bool) -> Work {
    let glue = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((person_wire::read_args(&args)?, args.text(3)?.to_owned())));
    Box::pin(async move {
        let (ask, entry) = asked?;
        match glue.person(&entry) {
            Some(person) if erase => {
                let done = person.erase(&ask).await;
                // The kept answers hold the data too, on the shared server.
                for cache in glue.caches_of(&entry) {
                    cache.purge().await;
                }
                done
            }
            Some(person) => person.export(&ask).await,
            // No table of the app is in this entry.
            None if erase => Ok(person_wire::erase_reply(Vec::new(), None)),
            None => Ok(person_wire::export_reply(Vec::new(), None)),
        }
    })
}

/// `db.person_notes/1`: `[entry]` -> `[[warning], [note]]`: fields that look like
/// a person without a mark, and what else a report of this entry should say.
pub fn person_notes<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let asked = call.args().and_then(|args| Ok(args.text(0)?.to_owned()));
    Box::pin(async move {
        let person = glue.person(&asked?);
        let (warnings, notes) = person.as_deref().map_or_else(Default::default, |person| person.notes());
        let texts = |found: Vec<String>| Val::list(found.into_iter().map(Val::Text));
        Ok(Reply::Value(Val::list([texts(warnings), texts(notes)])))
    })
}

/// `db.end/1`: `[transaction, commit]`.
pub fn end<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.end(&items?).await })
}
