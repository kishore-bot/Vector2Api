//! The open store of a module: it loads its tables into the database module, runs
//! its functions and holds its transactions.

use std::marker::PhantomData;

use tokio::sync::{OnceCell, oneshot};
use v2_db::datum::Datum;
use v2_db::model::Kind;
use v2_sdk::{Ask, Error, Reply, Uses, Val};

use crate::encode;
use crate::function::{Fun, Function};
use crate::param::{Param, Time};
use crate::row::Answer;
use crate::schema::{Built, Schema};
use crate::table::Table;

/// The tables and functions of a module on one database entry.
///
/// Keep it in the instance of the module. It needs four places in `uses` of
/// module.toml, in this order, from the place given to [`Store::open`]:
///
/// ```toml
/// uses = [
///     { service = "db.load/1", entry = "database" },
///     { service = "db.run/1", entry = "database" },
///     { service = "db.begin/1", entry = "database" },
///     { service = "db.end/1", entry = "database" },
/// ]
/// ```
pub struct Store {
    load: Ask,
    run: Ask,
    begin: Ask,
    end: Ask,
    entry: String,
    /// The arguments of `db.load/1`.
    loading: Val,
    /// Asks the database module for the finer codes of faults.
    fine: bool,
    functions: Vec<Built>,
    /// The plan numbers, in the order of the functions.
    numbers: OnceCell<Vec<i64>>,
}

impl Store {
    /// Checks the tables and functions and finds the database services. Call it
    /// in `open` of the module. `entry` is the database entry of the settings of
    /// the module (`""` for `[db]`), `owner` the name of the module.
    ///
    /// The tables reach the database module with the first call (or with
    /// [`Store::load`]): the engine lets a module ask another one only after
    /// `open`. So what only the database can refuse (Neo4j has no `take`) shows
    /// then.
    ///
    /// # Errors
    /// A mistake in the tables or functions, with their names, or a missing use.
    pub fn open(
        uses: Uses,
        place: usize,
        entry: &str,
        owner: &str,
        tables: &[Table],
        functions: &[Function],
    ) -> Result<Self, Error> {
        let schema = Schema::new(owner, tables, functions)?;
        let plans = schema.plans.iter().map(encode::plan).collect::<Result<Vec<_>, _>>()?;
        let loading = Val::list([
            Val::from(entry),
            encode::catalog(&schema.catalog),
            Val::List(plans),
            Val::from(owner),
        ]);
        Ok(Self {
            load: uses.ask(place)?,
            run: uses.ask(place + 1)?,
            begin: uses.ask(place + 2)?,
            end: uses.ask(place + 3)?,
            entry: entry.to_owned(),
            loading,
            fine: false,
            functions: schema.functions,
            numbers: OnceCell::new(),
        })
    }

    /// Errors of this store tell a row in use from a taken value, and a timeout
    /// from a busy database ([`crate::reason`]). They carry codes of their own for
    /// that: pass them through [`crate::public`] before they leave the module.
    #[must_use]
    pub fn telling(mut self) -> Self {
        self.fine = true;
        self
    }

    /// Loads the tables and functions, once. Every other call does it too; a
    /// module may offer it as a service, so that the app can do it at its start.
    ///
    /// # Errors
    /// The database module refuses them; the text says why.
    pub async fn load(&self) -> Result<(), Error> {
        self.numbers().await.map(drop)
    }

    async fn numbers(&self) -> Result<&[i64], Error> {
        let numbers = self.numbers.get_or_try_init(|| async {
            let numbers = match self.load.ask(self.loading.clone()).await? {
                Reply::Value(Val::List(items)) => items,
                _ => return Err(odd("db.load/1")),
            };
            if numbers.len() != self.functions.len() {
                return Err(odd("db.load/1"));
            }
            numbers
                .into_iter()
                .map(|number| match number {
                    Val::Int(number) => Ok(number),
                    _ => Err(odd("db.load/1")),
                })
                .collect()
        });
        numbers.await.map(Vec::as_slice)
    }

    /// Runs a function. `transaction` is one of [`Store::begin`], or the number
    /// that `vector2.db.context.transaction()` gave to Python; without one the
    /// call stands alone. `tenant` is required for a table with a tenant.
    ///
    /// On SQLite a call without the number waits for an open write transaction
    /// of the caller, and ends as `Busy`: pass the number.
    ///
    /// # Errors
    /// The arguments do not fit, or the database says no: see [`crate::reason`].
    pub async fn run(
        &self,
        fun: Fun,
        transaction: Option<i64>,
        tenant: Option<&str>,
        args: &[Param],
    ) -> Result<Answer, Error> {
        let (place, function) = self.function(fun)?;
        fits(function, args)?;
        let number = self.numbers().await?[place];
        let mut cells = vec![
            Val::Int(number),
            transaction.map_or(Val::Null, Val::Int),
            tenant.map_or(Val::Null, Val::from),
            // The time of the call. A lease takes `clock()`, the database time.
            Val::Int(Time::now().0),
            Val::list(args.iter().map(|arg| encode::datum(&arg.0))),
            Val::Bool(false),
        ];
        if self.fine {
            cells.push(Val::Bool(true));
        }
        let call = Val::List(cells);
        let value = match self.run.ask(call).await? {
            Reply::Value(value) => value,
            Reply::Nothing => Val::Null,
            _ => return Err(odd("db.run/1")),
        };
        Ok(Answer::new(function.shape, function.columns.clone(), value))
    }

    fn function(&self, fun: Fun) -> Result<(usize, &Built), Error> {
        let found = self.functions.iter().enumerate().find(|(_, made)| made.fun == fun);
        found.ok_or_else(|| Error::failed("bad_tables", format!("Store::open got no function {}", fun.0)))
    }

    /// A transaction for several calls. It is rolled back when it is dropped
    /// without [`Transaction::commit`].
    ///
    /// # Errors
    /// No connection in time, or the database module refuses.
    pub async fn begin(&self) -> Result<Transaction<'_>, Error> {
        self.numbers().await?;
        let call = Val::list([Val::from(self.entry.as_str()), Val::Bool(true)]);
        // The ask runs as its own task: a caller that is cancelled must not lose a
        // number that comes later. A `Held` that nobody takes rolls back.
        let (send, receive) = oneshot::channel();
        let (begin, end, fine) = (self.begin, self.end, self.fine);
        tokio::task::spawn_local(async move {
            let held = match begin.ask(call).await {
                Ok(Reply::Value(Val::Int(id))) => Ok(Held { end, id, fine, open: true }),
                Ok(_) => Err(odd("db.begin/1")),
                Err(error) => Err(error),
            };
            // When the caller has left, the value is dropped here.
            drop(send.send(held));
        });
        let held = receive.await.map_err(|_| odd("db.begin/1"))??;
        Ok(Transaction { store: self, held, thread: PhantomData })
    }

    /// Runs `work` in one transaction: `Ok` commits, an error rolls back. Nothing
    /// is run again by itself; after `Busy` the caller may.
    ///
    /// # Errors
    /// Those of `work`, of the begin and of the commit.
    pub async fn transaction<T>(
        &self,
        work: impl AsyncFnOnce(&Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let transaction = self.begin().await?;
        match work(&transaction).await {
            Ok(value) => {
                transaction.commit().await?;
                Ok(value)
            }
            Err(error) => {
                // The error of the work counts, not one of the rollback.
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }
}

fn odd(service: &str) -> Error {
    Error::failed("bad_answer", format!("{service} gave an answer of another form. Update the database module"))
}

/// The arguments of a call against the list of the function.
pub(crate) fn fits(function: &Built, args: &[Param]) -> Result<(), Error> {
    let name = function.fun.0;
    let wrong = |message: String| Error::failed("bad_arguments", format!("{name}: {message}"));
    if args.len() != function.args.len() {
        return Err(wrong(format!("it takes {} arguments, not {}", function.args.len(), args.len())));
    }
    for (arg, value) in function.args.iter().zip(args) {
        let one = |value: &Datum| {
            matches!(
                (arg.kind, value),
                (Kind::Bool, Datum::Bool(_))
                    | (Kind::Int, Datum::Int(_))
                    | (Kind::Float, Datum::Float(_) | Datum::Int(_))
                    | (Kind::Time, Datum::Time(_))
                    | (Kind::Text | Kind::Date | Kind::Uuid | Kind::Decimal, Datum::Text(_))
            )
        };
        let good = match &value.0 {
            Datum::Null => arg.optional,
            Datum::List(items) => arg.list && items.iter().all(one),
            other => !arg.list && one(other),
        };
        if !good {
            return Err(wrong(format!("the value of {} has another type, or is empty", arg.name)));
        }
    }
    Ok(())
}

/// A number of the database module that must be ended.
struct Held {
    end: Ask,
    id: i64,
    fine: bool,
    open: bool,
}

/// An open transaction. It stays on the thread of the module.
pub struct Transaction<'a> {
    store: &'a Store,
    held: Held,
    thread: PhantomData<*const ()>,
}

impl Transaction<'_> {
    /// Its number, for a call of another module that joins it.
    #[must_use]
    pub fn id(&self) -> i64 {
        self.held.id
    }

    /// Like [`Store::run`], in this transaction.
    ///
    /// # Errors
    /// As [`Store::run`]. After a database fault the transaction can only end.
    pub async fn run(&self, fun: Fun, tenant: Option<&str>, args: &[Param]) -> Result<Answer, Error> {
        self.store.run(fun, Some(self.held.id), tenant, args).await
    }

    /// # Errors
    /// The database did not store it.
    pub async fn commit(self) -> Result<(), Error> {
        self.held.finish(true).await
    }

    /// # Errors
    /// The database module did not answer; it rolls back by itself then.
    pub async fn rollback(self) -> Result<(), Error> {
        self.held.finish(false).await
    }
}

impl Held {
    async fn finish(mut self, commit: bool) -> Result<(), Error> {
        // The database module forgets the number whatever the answer is.
        self.open = false;
        self.end.ask(end_args(self.id, commit, self.fine)).await.map(drop)
    }
}

fn end_args(id: i64, commit: bool, fine: bool) -> Val {
    let mut cells = vec![Val::Int(id), Val::Bool(commit)];
    if fine {
        cells.push(Val::Bool(true));
    }
    Val::List(cells)
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.open {
            // A drop cannot wait, so the rollback goes as its own task on the
            // thread of the module, which is where a transaction lives.
            let (end, args) = (self.end, end_args(self.id, false, false));
            tokio::task::spawn_local(async move {
                // Nobody is left to tell; the database module ends an idle one.
                let _ = end.ask(args).await;
            });
        }
    }
}
