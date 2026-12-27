//! The four services of a database module, as the SDK calls them. Each copies its
//! arguments into owned values first, because the work may wait for a database.

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::backend::Backend;
use crate::glue::Glue;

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

/// `db.run/1`: `[plan, transaction or NULL, tenant or NULL, now, arguments, json]`.
pub fn run<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.run(&items?).await })
}

/// `db.begin/1`: `[entry, writes]`. Answers the transaction number.
pub fn begin<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.begin(&items?).await })
}

/// `db.alive/1`: `[entry]`. Answers when the database of the entry answers.
pub fn alive<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.alive(&items?).await })
}

/// `db.command/1`: `[entry, folder, words, flavor]`. Answers `[exit, text]`.
pub fn command<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.command(&items?).await })
}

/// `db.end/1`: `[transaction, commit]`.
pub fn end<B: Backend>(call: Call<Glue<B>>) -> Work {
    let glue = call.instance().clone();
    let items = owned(&call);
    Box::pin(async move { glue.end(&items?).await })
}
