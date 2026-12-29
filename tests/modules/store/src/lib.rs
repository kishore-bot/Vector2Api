//! Fixture `store`: a module with its own job table, through `v2-db-use`. Its
//! module.toml names the four database services in `uses`, as `Store` says.

use v2_db_use::{
    Arg, Col, Fun, Function, Reason, Store, Table, Tenant, add, all, any, change, clock, clock_plus, none, reason,
    remove, take,
};
use v2_sdk::{Call, Error, Host, Module, NoSettings, Reply, Service, Val, Work};

const JOBS: &str = "v2_jobs";
const ID: Col = Col::int("id");
const NAME: Col = Col::text("name");
const STATE: Col = Col::text("state");
const TOKEN: Col = Col::text("token").nullable();
const UNTIL: Col = Col::time("until").nullable();

const ADD: Fun = Fun("add");
const TAKE: Fun = Fun("take");
const DONE: Fun = Fun("done");
const CLEAN: Fun = Fun("clean");

const WHAT: Arg = Arg::of("name", NAME);
const WHICH: Arg = Arg::of("id", ID);
const MINE: Arg = Arg::of("token", TOKEN);
const MANY: Arg = Arg::int("many");
const SECONDS: Arg = Arg::int("seconds");

fn tables() -> [Table; 1] {
    [Table::new(JOBS, Tenant::NoTenant)
        .key(ID)
        .column(NAME)
        .column(STATE)
        .column(TOKEN)
        .column(UNTIL)
        .unique(&[NAME])
        .index(&[STATE, ID])]
}

fn functions() -> [Function; 4] {
    let free = any([STATE.eq("new"), all([STATE.eq("running"), UNTIL.lt(clock())])]);
    [
        Function::new(ADD, &[WHAT]).then(add(JOBS).set(NAME.set(WHAT)).set(STATE.set("new"))).gives(&[ID]),
        Function::new(TAKE, &[MANY, SECONDS, MINE])
            .then(
                take(JOBS, MANY)
                    .when(free)
                    .by(ID.asc())
                    .set(STATE.set("running"))
                    .set(TOKEN.set(MINE))
                    .set(UNTIL.set(clock_plus(SECONDS))),
            )
            .gives(&[ID, NAME]),
        Function::new(DONE, &[WHICH, MINE])
            .then(
                change(JOBS)
                    .when(ID.eq(WHICH))
                    .when(TOKEN.eq(MINE))
                    .set(STATE.set("done"))
                    .set(UNTIL.set(none())),
            )
            .gives_count(),
        Function::new(CLEAN, &[MANY])
            .then(take(JOBS, MANY).when(STATE.eq("done")).set(STATE.set("dropped")))
            .then(remove(JOBS).when(STATE.eq("dropped")))
            .gives_count(),
    ]
}

pub struct Jobs;

impl Module for Jobs {
    type Settings = NoSettings;
    type Instance = Store;

    const NAME: &'static str = "store";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<Store>] = &[
        Service::later("store.load/1", load),
        Service::later("store.add/1", add_one),
        Service::later("store.take/1", take_some),
        Service::later("store.done/1", done),
        Service::later("store.clean/1", clean),
        Service::later("store.pair/1", pair),
    ];

    fn open(_settings: NoSettings, host: &Host) -> Result<Store, Error> {
        Store::open(host.uses(), 0, "", "store", &tables(), &functions())
    }
}

/// `[]`: loads the tables into the database module, as the app should at its start.
fn load(call: Call<Store>) -> Work {
    Box::pin(async move {
        call.instance().load().await?;
        Ok(Reply::Nothing)
    })
}

/// `[name]` -> the id, or 0 when the name is taken.
fn add_one(call: Call<Store>) -> Work {
    Box::pin(async move {
        let name = call.args()?.text(0)?;
        let id = match call.instance().run(ADD, None, None, &[name.into()]).await {
            Ok(answer) => answer.row()?.get::<i64>(ID)?,
            Err(error) if reason(&error) == Reason::Conflict => 0,
            Err(error) => return Err(error),
        };
        Ok(Reply::Value(Val::Int(id)))
    })
}

/// `[many, seconds, token]` -> a list of `[id, name]`.
fn take_some(call: Call<Store>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let values = [args.int(0)?.into(), args.int(1)?.into(), args.text(2)?.into()];
        let rows = call.instance().run(TAKE, None, None, &values).await?.rows()?;
        let rows = rows
            .iter()
            .map(|job| Ok(Val::list([Val::Int(job.get(ID)?), Val::Text(job.get(NAME)?)])))
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Reply::Value(Val::List(rows)))
    })
}

/// `[id, token]` -> how many jobs ended: 0 is a lost race.
fn done(call: Call<Store>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let values = [args.int(0)?.into(), args.text(1)?.into()];
        let count = call.instance().run(DONE, None, None, &values).await?.count()?;
        Ok(Reply::Value(Val::Int(count)))
    })
}

/// `[many]` -> how many finished jobs were removed.
fn clean(call: Call<Store>) -> Work {
    Box::pin(async move {
        let many = call.args()?.int(0)?;
        let count = call.instance().run(CLEAN, None, None, &[many.into()]).await?.count()?;
        Ok(Reply::Value(Val::Int(count)))
    })
}

/// `[first, second]`: adds both in one transaction, or neither.
fn pair(call: Call<Store>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let (first, second) = (args.text(0)?, args.text(1)?);
        call.instance()
            .transaction(async |transaction| {
                transaction.run(ADD, None, &[first.into()]).await?;
                transaction.run(ADD, None, &[second.into()]).await?;
                Ok(())
            })
            .await?;
        Ok(Reply::Nothing)
    })
}

v2_sdk::export_module!(Jobs);
