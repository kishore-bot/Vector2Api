//! The state of a database module: what was loaded, the plan numbers and the open
//! transactions. One instance holds all entries; plan and transaction numbers are
//! unique over all of them, so a number alone says which database it belongs to.
//! `db.load/1` is in `glue_load`.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use v2_sdk::{Error, Host, Reply, Val};

use crate::backend::Backend;
use crate::cache::Shared;
use crate::cells::{boolean, datum, fields, ids, int, list, option, parts, text};
use crate::datum::Datum;
use crate::db::Db;
use crate::driver::{Driver, Fault};
use crate::failure::{Failure, Mark};
use crate::person::Person;
use crate::fixed::DdlStep;
use crate::glue_first::CHOSEN;
use crate::reply::Out;
use crate::retry::Pause;
use crate::rules::{Caller, Rights};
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
    /// Held over one whole `db.load/1`, so an entry gets one driver only. No
    /// request takes it.
    pub(crate) loading: Mutex<()>,
    /// The server of `[cache]`, from `db.cache/1`.
    pub(crate) shared: OnceLock<Arc<Shared>>,
}

pub(crate) struct State<D: Driver> {
    /// In the order of the loads, so `first` rises.
    pub(crate) loads: Vec<Load<D>>,
    /// Drivers that only answer `db.alive/1`: entries with no load.
    pub(crate) probes: Vec<(String, Arc<D>)>,
    /// Transaction number -> (a load of its entry, the number in that database).
    pub(crate) txs: HashMap<u64, (usize, u64)>,
    pub(crate) next_tx: u64,
    /// How many plan numbers are handed out so far.
    pub(crate) plans: u64,
    /// The entries whose catalog has entered its startup security check.
    pub(crate) sealed: BTreeSet<String>,
    /// The sweep timer is running on the runtime of the module.
    sweeping: bool,
}

/// The plans of one owner on one entry.
pub(crate) struct Load<D: Driver> {
    pub(crate) entry: String,
    /// `""` for the app, else the name of the module.
    pub(crate) owner: String,
    /// The first plan number of this load; its plans follow in order.
    pub(crate) first: u64,
    pub(crate) count: u64,
    pub(crate) db: Arc<Db<D, TokioPause>>,
    /// From `db.fixed/1`, not from `db.load/1`: one module may have both.
    pub(crate) fixed: bool,
    /// The schema steps of fixed SQL.
    pub(crate) ddl: Vec<DdlStep>,
    /// The tables that a rule of `only` is on: no fixed SQL of the entry may name one.
    pub(crate) ruled: Vec<Arc<str>>,
    /// The texts of fixed SQL, to look for those tables in.
    pub(crate) texts: Vec<String>,
    /// The texts that say they have no tenant, with their numbers.
    pub(crate) unbound: Vec<(usize, String)>,
    /// The personal data of the app's models, ready to be shown and erased.
    pub(crate) person: Option<Arc<Person<D>>>,
}

/// What a call needs from its database: the database, its plan and transaction numbers.
type Routed<D> = (Arc<Db<D, TokioPause>>, usize, Option<u64>);

impl<B: Backend> Glue<B> {
    #[must_use]
    pub fn new(settings: B::Settings, host: Host) -> Self {
        let state = State {
            loads: Vec::new(),
            probes: Vec::new(),
            txs: HashMap::new(),
            next_tx: 0,
            plans: 0,
            sealed: BTreeSet::new(),
            sweeping: false,
        };
        Self {
            inner: Arc::new(Inner {
                settings: Arc::new(settings),
                host,
                state: Mutex::new(state),
                loading: Mutex::new(()),
                shared: OnceLock::new(),
            }),
        }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State<B::Driver>> {
        // A panic in another call leaves the maps whole, so the data is still good.
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `db.run/1`: `[plan, transaction or NULL, tenant or NULL, now, arguments, json]`,
    /// as a seventh value `true` for the finer codes of `Failure::fine_code`, and as
    /// an eighth NULL or `[rule sets, user or NULL, permissions]`. A plan that a rule
    /// of `only` touches is refused without the eighth. A true ninth value allows a replica.
    pub async fn run(&self, items: &[Val]) -> Result<Reply, Error> {
        self.run_with(items, None, |_| {}).await
    }

    pub(crate) async fn run_with(
        &self, items: &[Val], lock: Option<&str>, start: impl FnOnce(crate::driver::ReplicaWatch),
    ) -> Result<Reply, Error> {
        let f = parts(items, items.len().clamp(6, 9), AT)?;
        let fine = match f.get(6) {
            Some(value) => boolean(value, AT)?,
            None => false,
        };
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
        let rights = match f.get(7) {
            Some(value) => rights(value)?,
            None => Rights::Absent,
        };
        let replica = f.get(8).map(|raw| boolean(raw, AT)).transpose()?.unwrap_or(false);
        let values = arguments(&f[4])?;
        let json = boolean(&f[5], AT)?;
        let (db, local_plan, local_tx) = self.route(plan, tx)?;
        if replica && local_tx.is_none() && let Some(watch) = db.driver.replica_watch() {
            start(watch);
        }
        let lock = lock.map(|name| crate::glue_lock::key_of(name, tenant.as_ref().unwrap_or(&Datum::Null)));
        let out = db.run_routed(local_plan, local_tx, tenant, now, &values, json, &rights, replica, lock).await;
        reply(out.map_err(|failure| answer_of(failure, fine))?)
    }

    /// `db.begin/1`: `[entry, writes]`, and as a third value the transaction that
    /// a caller of this handler holds. Answers the transaction number, or NULL
    /// when the database has one writer and that transaction holds it.
    pub async fn begin(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, if items.len() == 3 { 3 } else { 2 }, AT)?;
        let name = text(&f[0], AT)?;
        let writes = boolean(&f[1], AT)?;
        let parent = match f.get(2).and_then(option) {
            Some(value) => Some(u64::try_from(int(value, AT)?).map_err(|_| Failure::Fault(Fault::Closed))?),
            None => None,
        };
        self.begin_as(name, writes, parent, None).await
    }

    /// Whether the transaction with this number is open on the only writer of `db`.
    pub(crate) fn holds_the_writer(&self, id: u64, db: &Db<B::Driver, TokioPause>) -> bool {
        let state = self.lock();
        state.txs.get(&id).is_some_and(|(home, local)| {
            state.loads.get(*home).is_some_and(|home| home.db.same_database(db) && db.one_writer() && db.is_open(*local))
        })
    }

    /// `db.end/1`: `[transaction, commit]`, and as a third value `true` for the
    /// finer codes. The transaction is gone after this, whatever the answer.
    pub async fn end(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, if items.len() == 3 { 3 } else { 2 }, AT)?;
        let id = u64::try_from(int(&f[0], AT)?).map_err(|_| Failure::Fault(Fault::Closed))?;
        let commit = boolean(&f[1], AT)?;
        let fine = match f.get(2) {
            Some(value) => boolean(value, AT)?,
            None => false,
        };
        // A rollback of a number that the caller chose may find nothing: its begin
        // never happened, or a cancelled statement closed the transaction.
        let gone = !commit && id >= CHOSEN;
        let found = {
            let mut state = self.lock();
            let found = state.txs.remove(&id);
            found.and_then(|(index, local)| state.loads.get(index).map(|load| (Arc::clone(&load.db), local)))
        };
        let Some((db, local)) = found else {
            return if gone { Ok(Reply::Nothing) } else { Err(Failure::Fault(Fault::Closed).into()) };
        };
        match db.end(local, commit).await {
            Ok(()) => {}
            Err(Failure::Fault(Fault::Closed)) if gone => {}
            Err(failure) => return Err(answer_of(failure, fine)),
        }
        Ok(Reply::Nothing)
    }

    /// Starts the sweep timer on the runtime of the module, once. It runs as long as
    /// the instance lives; it holds the instance only weakly.
    pub(crate) fn ensure_sweeper(&self) {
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
        // Each database once: its owners share the transactions.
        let databases: Vec<Arc<Db<B::Driver, TokioPause>>> = {
            let state = self.lock();
            let mut seen: Vec<Arc<Db<B::Driver, TokioPause>>> = Vec::new();
            for load in &state.loads {
                if !seen.iter().any(|db| db.same_database(&load.db)) {
                    seen.push(Arc::clone(&load.db));
                }
            }
            seen
        };
        for db in &databases {
            db.sweep().await;
        }
        let mut guard = self.lock();
        let State { loads, txs, .. } = &mut *guard;
        txs.retain(|_, (index, local)| loads.get(*index).is_some_and(|load| load.db.is_open(*local)));
    }

    /// The database of a plan, and the plan and transaction numbers of that database.
    fn route(&self, plan: u64, tx: Option<u64>) -> Result<Routed<B::Driver>, Error> {
        let state = self.lock();
        // `first` rises with each load, so the owner of a number is found by halving.
        let index = state.loads.partition_point(|load| load.first <= plan);
        let load = index
            .checked_sub(1)
            .and_then(|index| state.loads.get(index))
            .filter(|load| plan - load.first < load.count)
            .ok_or_else(|| Error::failed("E_INTERNAL", format!("no plan has the number {plan}")))?;
        let local_tx = match tx {
            None => None,
            Some(id) => {
                let (home, local) = *state.txs.get(&id).ok_or(Failure::Fault(Fault::Closed))?;
                if !state.loads.get(home).is_some_and(|home| home.db.same_database(&load.db)) {
                    return Err(Error::failed(
                        "E_INTERNAL",
                        "the transaction belongs to another database than the plan",
                    ));
                }
                Some(local)
            }
        };
        let local_plan = usize::try_from(plan - load.first).unwrap_or(usize::MAX);
        Ok((Arc::clone(&load.db), local_plan, local_tx))
    }
}

/// The item of the rules: NULL, or `[rule sets, user or NULL, permissions]`.
fn rights(raw: &Val) -> Result<Rights, Error> {
    let Some(raw) = option(raw) else {
        return Ok(Rights::Unruled);
    };
    let f = fields(raw, 3, AT)?;
    let user = match option(&f[1]) {
        Some(value) => Datum::Text(Arc::from(text(value, AT)?)),
        None => Datum::Null,
    };
    let permissions = list(&f[2], AT)?
        .iter()
        .map(|item| text(item, AT).map(|word| Datum::Text(Arc::from(word))))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Rights::Caller(Caller { sets: ids(&f[0], AT)?, user, permissions: Datum::List(permissions.into()) }))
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

/// The error that a caller gets. With `fine`, a fault that has a finer code
/// carries that one; the text and the status are the same.
fn answer_of(failure: Failure, fine: bool) -> Error {
    if let Failure::Marked(inner, marks) = failure {
        return marked(answer_of(*inner, fine), marks);
    }
    let finer = match &failure {
        Failure::Fault(fault) if fine => Failure::fine_code(fault),
        _ => None,
    };
    let error = Error::from(failure);
    match finer {
        Some(code) => error.recoded(code),
        None => error,
    }
}

/// The error with the fields it names, for the engine.
fn marked(error: Error, marks: Vec<Mark>) -> Error {
    error.with_fields(marks.into_iter().map(|mark| (mark.field.into(), mark.rule.into())).collect())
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
            Failure::Marked(inner, marks) => marked(Error::from(*inner), marks),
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

#[cfg(test)]
mod code_tests {
    use super::*;

    #[test]
    fn only_a_caller_that_asks_gets_the_finer_code() {
        let in_use = || Failure::Fault(Fault::InUse { rule: "r".into() });
        for (failure, plain, fine) in [
            (in_use(), "E_CONFLICT", "E_IN_USE"),
            (Failure::Fault(Fault::TooSlow), "E_UNAVAILABLE", "E_TOO_SLOW"),
            (Failure::Fault(Fault::Taken { rule: "r".into() }), "E_CONFLICT", "E_CONFLICT"),
            (Failure::Fault(Fault::Contended("x".into())), "E_UNAVAILABLE", "E_UNAVAILABLE"),
        ] {
            let (web, module) = (answer_of(failure.clone(), false), answer_of(failure, true));
            assert_eq!((web.code(), module.code()), (plain, fine));
            assert_eq!((web.message(), web.status()), (module.message(), module.status()));
        }
    }
}
