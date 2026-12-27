//! Tables of a module of Vector2API: login, jobs, events, ledger and so on. The
//! module says its tables and functions in Rust, and the database module of the
//! app runs them with the same tenant rules, locks and errors as the `@db`
//! functions of the app. No module writes SQL.
//!
//! - A column is a constant ([`Col`]), a table is a [`Table`] that says whom its
//!   rows belong to ([`Tenant`]).
//! - A [`Function`] is a list of steps: [`get`], [`find`], [`count`], [`add`],
//!   [`change`], [`remove`], [`page`], [`take`], [`put`] and [`check`].
//! - Many new rows go in one statement: `add(TABLE).each(ROWS)` with
//!   [`Arg::rows`] and [`item`].
//! - [`Store::open`] checks them when the module opens; [`Store::run`] runs one.
//! - What no step can say (vectors, geometry) is constant SQL of PostgreSQL:
//!   [`FixedStore`].
//!
//! The time of the call ([`now`]) comes from the machine of the module. Where
//! several machines work on the same rows, write and compare leases with
//! [`clock`] and [`clock_plus`]: that is the clock of the database.
//!
//! On MySQL and MariaDB a `take` needs an index that fits its condition and its
//! order; without one it may lock more rows than it takes.
//!
//! # A job table
//!
//! ```no_run
//! use v2_db_use::sdk::{Error, Host};
//! use v2_db_use::{
//!     Arg, Col, Fun, Function, Store, Table, Tenant, add, all, any, change, clock, clock_plus, none,
//!     remove, take,
//! };
//!
//! const JOBS: &str = "v2_jobs";
//! const ID: Col = Col::uuid("id");
//! // A worker reads the jobs of all tenants, so this is a normal column.
//! const TENANT: Col = Col::text("tenant");
//! const PAYLOAD: Col = Col::text("payload");
//! const STATE: Col = Col::text("state");
//! const MADE: Col = Col::time("made");
//! const TOKEN: Col = Col::text("token").nullable();
//! const UNTIL: Col = Col::time("until").nullable();
//!
//! const ADD: Fun = Fun("add");
//! const TAKE: Fun = Fun("take");
//! const DONE: Fun = Fun("done");
//! const CLEAN: Fun = Fun("clean");
//!
//! const FOR: Arg = Arg::of("tenant", TENANT);
//! const WHAT: Arg = Arg::of("payload", PAYLOAD);
//! const WHICH: Arg = Arg::of("id", ID);
//! const MINE: Arg = Arg::of("token", TOKEN);
//! const MANY: Arg = Arg::int("many");
//! const SECONDS: Arg = Arg::int("seconds");
//!
//! fn tables() -> [Table; 1] {
//!     [Table::new(JOBS, Tenant::NoTenant)
//!         .key(ID)
//!         .column(TENANT)
//!         .column(PAYLOAD)
//!         .column(STATE)
//!         .made_now(MADE)
//!         .column(TOKEN)
//!         .column(UNTIL)
//!         .index(&[STATE, MADE])]
//! }
//!
//! fn functions() -> [Function; 4] {
//!     [
//!         Function::new(ADD, &[FOR, WHAT])
//!             .then(add(JOBS).set(TENANT.set(FOR)).set(PAYLOAD.set(WHAT)).set(STATE.set("new")))
//!             .gives(&[ID]),
//!         // A free job, or one whose worker let the lease end.
//!         Function::new(TAKE, &[MANY, SECONDS, MINE])
//!             .then(
//!                 take(JOBS, MANY)
//!                     .when(any([STATE.eq("new"), all([STATE.eq("running"), UNTIL.lt(clock())])]))
//!                     .by(MADE.asc())
//!                     .set(STATE.set("running"))
//!                     .set(TOKEN.set(MINE))
//!                     .set(UNTIL.set(clock_plus(SECONDS))),
//!             )
//!             .gives(&[ID, TENANT, PAYLOAD]),
//!         // Only the holder of the token ends the job: a count of 0 is a lost race.
//!         Function::new(DONE, &[WHICH, MINE])
//!             .then(
//!                 change(JOBS)
//!                     .when(ID.eq(WHICH))
//!                     .when(STATE.eq("running"))
//!                     .when(TOKEN.eq(MINE))
//!                     .set(STATE.set("done"))
//!                     .set(UNTIL.set(none())),
//!             )
//!             .gives_count(),
//!         // One block of finished jobs, in one transaction.
//!         Function::new(CLEAN, &[MANY])
//!             .then(take(JOBS, MANY).when(STATE.eq("done")).set(STATE.set("dropped")))
//!             .then(remove(JOBS).when(STATE.eq("dropped")))
//!             .gives_count(),
//!     ]
//! }
//!
//! // In `open` of the module; `uses` of module.toml is shown at `Store`.
//! fn open(host: &Host) -> Result<Store, Error> {
//!     Store::open(host.uses(), 0, "", "jobs", &tables(), &functions())
//! }
//!
//! // In a service of the module.
//! async fn work(store: &Store, token: &str) -> Result<(), Error> {
//!     store.run(ADD, None, None, &["acme".into(), "{}".into()]).await?;
//!     let taken = store.run(TAKE, None, None, &[10.into(), 60.into(), token.into()]).await?;
//!     for job in taken.rows()? {
//!         let id: String = job.get(ID)?;
//!         let done = store.run(DONE, None, None, &[id.into(), token.into()]).await?;
//!         if done.count()? == 0 {
//!             // The lease ended and another worker has the job now.
//!         }
//!     }
//!     while store.run(CLEAN, None, None, &[500.into()]).await?.count()? == 500 {}
//!     Ok(())
//! }
//! ```

mod encode;
mod error;
mod expr;
mod fits;
mod fixed;
mod function;
mod param;
mod resolve;
mod row;
mod rows;
mod schema;
mod step;
mod store;
mod table;

pub use v2_sdk as sdk;

pub use error::{Reason, public, reason};
pub use expr::{
    Arg, Assign, Cond, Expr, Order, Sign, all, any, clock, clock_plus, counted, given, none, not, now, row, was_new,
};
pub use fixed::{Ddl, Fixed, FixedAnswer, FixedRow, FixedStore, Kind};
pub use function::{Fun, Function};
pub use param::{FromCell, Param, Time};
pub use row::{Answer, Row};
pub use rows::item;
pub use schema::Schema;
pub use step::{Step, add, change, check, count, find, get, page, put, remove, take};
pub use store::{Store, Transaction};
pub use table::{Col, OnDelete, Table, Tenant};

/// The cells that [`Store::open`] sends, for tests of this crate.
#[doc(hidden)]
pub mod cells {
    pub use crate::encode::{catalog, datum, plan};
}
