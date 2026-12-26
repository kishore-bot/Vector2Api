//! The state of a database module: its entries, their plan numbers and its open
//! transactions. One instance holds all entries; plan and transaction numbers are
//! unique over all of them, so a number alone says which database it belongs to.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use v2_sdk::{Error, Host, Level, Reply, Val};

use crate::backend::Backend;
use crate::cells::{boolean, datum, int, list, option, parts, text};
use crate::datum::Datum;
use crate::db::{Db, Limits};
use crate::decode;
use crate::driver::{Driver, Fault};
use crate::failure::Failure;
use crate::model::Catalog;
use crate::reply::Out;
use crate::retry::Pause;
use crate::to_val;

const AT: &str = "db.glue";

/// How often the idle transactions of every entry are rolled back.
const SWEEP_EVERY: Duration = Duration::from_secs(5);

/// The pause before a retry, on the timer of the runtime of the module.
#[derive(Clone, Copy, Debug, Default)]
pub struct TokioPause;

impl Pause for TokioPause {
    fn pause(&self, how_long: Duration) -> impl Future<Output = ()> + Send {
        tokio::time::sleep(how_long)
    }
}

/// The instance of a module. It is cheap to clone: the work of a call keeps a copy.
pub struct Glue<B: Backend> {
    pub(crate) inner: Arc<Inner<B>>,
}

impl<B: Backend> Clone for Glue<B> {
    fn clone(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }
}

pub(crate) struct Inner<B: Backend> {
    /// Shared with the command thread, which may outlive one call.
    pub(crate) settings: Arc<B::Settings>,
    /// The host: its log takes the database text of every fault.
    pub(crate) host: Host,
    state: Mutex<State<B::Driver>>,
}

pub(crate) struct State<D: Driver> {
    entries: Vec<Entry<D>>,
    /// Transaction number -> (index of the entry, its own transaction number).
    txs: HashMap<u64, (usize, u64)>,
    next_tx: u64,
    /// How many plan numbers are handed out so far.
    plans: u64,
    /// The sweep timer is running on the runtime of the module.
    sweeping: bool,
}

struct Entry<D: Driver> {
    name: String,
    /// The first plan number of this entry; its plans follow in order.
    first: u64,
    count: u64,
    db: Arc<Db<D, TokioPause>>,
}

/// What a call needs from its database: the database, its plan and transaction numbers.
type Routed<D> = (Arc<Db<D, TokioPause>>, usize, Option<u64>);

impl<B: Backend> Glue<B> {
    #[must_use]
    pub fn new(settings: B::Settings, host: Host) -> Self {
        let state = State {
            entries: Vec::new(),
            txs: HashMap::new(),
            next_tx: 0,
            plans: 0,
            sweeping: false,
        };
        Self {
            inner: Arc::new(Inner {
                settings: Arc::new(settings),
                host,
                state: Mutex::new(state),
            }),
        }
    }

    /// The catalog of a loaded entry; an entry that no `@db` function uses has none.
    pub(crate) fn catalog_of(&self, name: &str) -> Catalog {
        self.lock()
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .map_or_else(Catalog::default, |entry| entry.db.catalog().clone())
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State<B::Driver>> {
        // A panic in another call leaves the maps whole, so the data is still good.
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `db.load/1`: `[entry, catalog, plans]`. Gives the plan numbers of the entry.
    pub fn load(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, 3, AT)?;
        let name = text(&f[0], AT)?;
        let (catalog, plans) = decode::load(&f[1], &f[2])?;
        let driver = B::open(&self.inner.settings, name)?;
        let mut db = Db::new(driver, TokioPause, catalog, &plans, Limits::default())?;
        let host = self.inner.host;
        db.set_log(Arc::new(move |text: &str| host.log(Level::Error, text)));
        let count = u64::try_from(db.plan_count()).unwrap_or(u64::MAX);
        let mut state = self.lock();
        if state.entries.iter().any(|entry| entry.name == name) {
            return Err(Error::refused("E_CONFLICT", format!("the entry {name:?} is loaded already")));
        }
        let first = state.plans;
        state.plans += count;
        state.entries.push(Entry { name: name.to_owned(), first, count, db: Arc::new(db) });
        let numbers = (first..first + count).map(|number| Val::Int(i64::try_from(number).unwrap_or(i64::MAX)));
        Ok(Reply::Value(Val::list(numbers)))
    }

    /// `db.run/1`: `[plan, transaction or NULL, tenant or NULL, now, arguments, json]`.
    pub async fn run(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, 6, AT)?;
        let plan = u64::try_from(int(&f[0], AT)?)
            .map_err(|_| Error::failed("E_INTERNAL", "the plan number is out of range"))?;
        let tx = match option(&f[1]) {
            Some(value) => Some(u64::try_from(int(value, AT)?).map_err(|_| Failure::Fault(Fault::Closed))?),
            None => None,
        };
        let tenant = match option(&f[2]) {
            Some(value) => Some(datum(value, AT, 0)?),
            None => None,
        };
        let now = int(&f[3], AT)?;
        let values = arguments(&f[4])?;
        let json = boolean(&f[5], AT)?;
        let (db, local_plan, local_tx) = self.route(plan, tx)?;
        let out = db.run(local_plan, local_tx, tenant, now, &values, json).await?;
        reply(out)
    }

    /// `db.begin/1`: `[entry, writes]`. Answers the transaction number.
    pub async fn begin(&self, items: &[Val]) -> Result<Reply, Error> {
        self.ensure_sweeper();
        let f = parts(items, 2, AT)?;
        let name = text(&f[0], AT)?;
        let writes = boolean(&f[1], AT)?;
        let (index, db) = {
            let state = self.lock();
            let index = state
                .entries
                .iter()
                .position(|entry| entry.name == name)
                .ok_or_else(|| Error::failed("E_INTERNAL", format!("the entry {name:?} is not loaded")))?;
            (index, Arc::clone(&state.entries[index].db))
        };
        db.sweep().await;
        let local = db.begin(writes).await?;
        let mut state = self.lock();
        state.next_tx += 1;
        let id = state.next_tx;
        state.txs.insert(id, (index, local));
        Ok(Reply::Value(Val::Int(i64::try_from(id).unwrap_or(i64::MAX))))
    }

    /// `db.end/1`: `[transaction, commit]`. The transaction is gone after this,
    /// whatever the answer.
    pub async fn end(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, 2, AT)?;
        let id = u64::try_from(int(&f[0], AT)?).map_err(|_| Failure::Fault(Fault::Closed))?;
        let commit = boolean(&f[1], AT)?;
        let (db, local) = {
            let mut state = self.lock();
            let (index, local) = state.txs.remove(&id).ok_or(Failure::Fault(Fault::Closed))?;
            let db = state.entries.get(index).map(|entry| Arc::clone(&entry.db));
            (db.ok_or(Failure::Fault(Fault::Closed))?, local)
        };
        db.end(local, commit).await?;
        Ok(Reply::Nothing)
    }

    /// Starts the sweep timer on the runtime of the module, once. It runs as long as
    /// the instance lives; it holds the instance only weakly.
    fn ensure_sweeper(&self) {
        {
            let mut state = self.lock();
            if state.sweeping {
                return;
            }
            state.sweeping = true;
        }
        let weak = Arc::downgrade(&self.inner);
        tokio::task::spawn_local(async move {
            loop {
                tokio::time::sleep(SWEEP_EVERY).await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                Glue { inner }.sweep_all().await;
            }
        });
    }

    /// Rolls back the idle transactions of every entry, then forgets the numbers
    /// of the transactions that are gone.
    pub async fn sweep_all(&self) {
        let databases: Vec<Arc<Db<B::Driver, TokioPause>>> =
            self.lock().entries.iter().map(|entry| Arc::clone(&entry.db)).collect();
        for db in &databases {
            db.sweep().await;
        }
        let mut guard = self.lock();
        let State { entries, txs, .. } = &mut *guard;
        txs.retain(|_, (index, local)| {
            entries
                .get(*index)
                .is_some_and(|entry| entry.db.is_open(*local))
        });
    }

    /// The database of a plan, and the plan and transaction numbers of that database.
    fn route(&self, plan: u64, tx: Option<u64>) -> Result<Routed<B::Driver>, Error> {
        let state = self.lock();
        let (index, entry) = state
            .entries
            .iter()
            .enumerate()
            .find(|(_, entry)| (entry.first..entry.first + entry.count).contains(&plan))
            .ok_or_else(|| Error::failed("E_INTERNAL", format!("no plan has the number {plan}")))?;
        let local_tx = match tx {
            None => None,
            Some(id) => {
                let (tx_index, local) = *state.txs.get(&id).ok_or(Failure::Fault(Fault::Closed))?;
                if tx_index != index {
                    return Err(Error::failed(
                        "E_INTERNAL",
                        "the transaction belongs to another database than the plan",
                    ));
                }
                Some(local)
            }
        };
        let local_plan = usize::try_from(plan - entry.first).unwrap_or(usize::MAX);
        Ok((Arc::clone(&entry.db), local_plan, local_tx))
    }
}

/// The arguments of a call: a LIST of values, one for each argument.
fn arguments(raw: &Val) -> Result<Vec<Datum>, Error> {
    list(raw, AT)?.iter().map(|value| datum(value, AT, 0)).collect::<Result<Vec<Datum>, crate::error::Error>>().map_err(Into::into)
}

/// The reply of a run: JSON bytes, or a cell.
fn reply(out: Out) -> Result<Reply, Error> {
    Ok(match out {
        Out::Json(bytes) => Reply::Bytes(bytes),
        Out::Cells(value) => Reply::Value(to_val::val(&value).map_err(Failure::Fault)?),
    })
}

impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        Error::failed("E_INTERNAL", error.to_string())
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        let shown = failure.shown();
        match failure {
            Failure::Refused(refusal) => Error::refused(refusal.code, refusal.message),
            Failure::Fault(fault) => {
                let (code, text) = Failure::fault_answer(&fault);
                if shown {
                    Error::refused(code, text)
                } else {
                    Error::failed(code, text)
                }
            }
        }
    }
}
