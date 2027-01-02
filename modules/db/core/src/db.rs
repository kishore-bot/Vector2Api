//! The database of one module: its driver, its catalog, its plans, and its open
//! transactions. Startup checks and compiles everything; requests only run.

use std::sync::Arc;
use std::time::Duration;

use crate::failure::Failure;
use crate::flush::Flusher;
use crate::lock::Turns;
use crate::audit::Audit;
use crate::cache::{self, Cache};
use crate::check_catalog;
use crate::driver::{Driver, Fault};
use crate::error::{Error, Res};
use crate::model::Catalog;
use crate::plan::Plan;
use crate::ready::{self, Ready};
use crate::retry::Pause;
use crate::rules::Rules;
use crate::seal::Keys;
use crate::tx::{Open, Sessions};

/// The limits of one database module. Each one is a number, never unbounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Open transactions at once. A begin above this is refused.
    pub max_open: usize,
    /// A transaction that nobody used for this long is rolled back.
    pub idle: Duration,
    /// The longest one statement may take in the database.
    pub statement: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_open: 64,
            idle: Duration::from_secs(30),
            statement: Duration::from_secs(30),
        }
    }
}

/// Where the database text of a fault goes: the log of the host.
pub type Sink = std::sync::Arc<dyn Fn(v2_sdk::Level, &str) + Send + Sync>;

/// The plans of one owner (the app, or one module) on one database. The driver with
/// its pool and the open transactions are shared by all owners of the database.
pub struct Db<D: Driver, P: Pause> {
    pub(crate) driver: Arc<D>,
    /// The log of the host. None in tests.
    pub(crate) log: Option<Sink>,
    pub(crate) outage: Arc<crate::outage::Outage>,
    pub(crate) pause: P,
    pub(crate) catalog: Catalog,
    /// Index = the plan number that `db.load/1` gave.
    pub(crate) plans: Vec<Ready<D>>,
    pub(crate) sessions: Arc<Sessions<Open<D::Tx>>>,
    /// The lines of `lock=`, shared by all owners of the database.
    pub(crate) turns: Arc<Turns>,
    /// The flushes of the log that `lock=` with an early lock waits for.
    pub(crate) flusher: Arc<Flusher>,
    /// The answers of `@cached` and the numbers of the tables.
    pub(crate) cache: Arc<Cache>,
    /// The mask of each rule set of `only`; its number is its place.
    pub(crate) rule_sets: Vec<u64>,
    pub(crate) statement: Duration,
    /// The keys of the encrypted fields. None when the entry has no key.
    pub(crate) keys: Option<Arc<Keys>>,
    /// The name of the entry, "" for `[db]`.
    pub(crate) entry: Arc<str>,
    /// Plans over tables of the app. Only they have a policy of row security: many
    /// modules work for all tenants. It follows from the names of the tables.
    pub(crate) own: bool,
}

impl<D: Driver, P: Pause> Db<D, P> {
    /// Checks the catalog, then checks, compiles and prepares every plan. Any
    /// error names the function and the place, and the database does not start.
    pub fn new(driver: D, pause: P, catalog: Catalog, plans: &[Plan], limits: Limits) -> Res<Self> {
        Self::new_ruled(driver, pause, catalog, plans, &Rules::default(), limits)
    }

    /// [`Db::new`] with the rules of `only`.
    ///
    /// # Errors
    /// As [`Db::new`], and when a plan cannot carry a rule.
    pub fn new_ruled(driver: D, pause: P, catalog: Catalog, plans: &[Plan], rules: &Rules, limits: Limits) -> Res<Self> {
        Self::new_audited(driver, pause, catalog, plans, rules, None, limits)
    }

    /// [`Db::new_ruled`] for the plans of the app when it has audited models.
    pub(crate) fn new_audited(
        driver: D,
        pause: P,
        catalog: Catalog,
        plans: &[Plan],
        rules: &Rules,
        audit: Option<&Audit>,
        limits: Limits,
    ) -> Res<Self> {
        let driver = Arc::new(driver);
        let cache = Cache::new(cache::DEFAULT_BYTES, limits.statement);
        let compiled = compiled(&*driver, &catalog, plans, rules, audit, &cache)?;
        let own = crate::owners::of_app(&catalog);
        Ok(Self {
            cache,
            driver,
            log: None,
            outage: Default::default(),
            pause,
            catalog,
            plans: compiled,
            sessions: Arc::new(Sessions::new(limits.max_open, limits.idle)),
            turns: Arc::default(),
            flusher: Arc::default(),
            rule_sets: rules.sets.clone(),
            statement: limits.statement,
            keys: None,
            entry: "".into(),
            own,
        })
    }

    /// The plans of another owner on the same database: the same driver, pool and
    /// transactions, so a transaction of the entry can be used by both.
    ///
    /// # Errors
    /// As [`Db::new`].
    pub fn join(&self, catalog: Catalog, plans: &[Plan]) -> Res<Self>
    where
        P: Clone,
    {
        self.join_ruled(catalog, plans, &Rules::default())
    }

    /// [`Db::join`] with the rules of `only`.
    ///
    /// # Errors
    /// As [`Db::new_ruled`].
    pub fn join_ruled(&self, catalog: Catalog, plans: &[Plan], rules: &Rules) -> Res<Self>
    where
        P: Clone,
    {
        self.join_audited(catalog, plans, rules, None)
    }

    /// [`Db::join_ruled`] for the plans of the app when it has audited models.
    pub(crate) fn join_audited(&self, catalog: Catalog, plans: &[Plan], rules: &Rules, audit: Option<&Audit>) -> Res<Self>
    where
        P: Clone,
    {
        let compiled = compiled(&*self.driver, &catalog, plans, rules, audit, &self.cache)?;
        let own = crate::owners::of_app(&catalog);
        Ok(Self {
            cache: Arc::clone(&self.cache),
            driver: Arc::clone(&self.driver),
            log: self.log.clone(),
            outage: Arc::clone(&self.outage),
            pause: self.pause.clone(),
            catalog,
            plans: compiled,
            sessions: Arc::clone(&self.sessions),
            turns: Arc::clone(&self.turns),
            flusher: Arc::clone(&self.flusher),
            rule_sets: rules.sets.clone(),
            statement: self.statement,
            keys: self.keys.clone(),
            entry: Arc::clone(&self.entry),
            own,
        })
    }

    /// The statements of `db.fixed/1`, numbered after the plans.
    ///
    /// # Errors
    /// A text is refused, or this database runs no fixed SQL.
    pub(crate) fn add_fixed(&mut self, owner: &str, statements: &[crate::fixed::Statement]) -> Res<()> {
        let mut ready = crate::fixed::ready(&*self.driver, owner, statements)?;
        note_tables(&self.cache, &Catalog::default(), &mut ready);
        self.plans.extend(ready);
        Ok(())
    }

    /// The driver, for a look whether the database answers.
    pub(crate) fn driver(&self) -> Arc<D> {
        Arc::clone(&self.driver)
    }

    /// Whether both serve the same database, so one transaction works with both.
    #[must_use]
    pub fn same_database(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.driver, &other.driver)
    }

    /// Flushes that `lock=` has started, one for all who waited.
    #[must_use]
    pub fn flushes(&self) -> u64 {
        self.flusher.count()
    }

    /// Waits until what this process committed before now is on the disk. `number`
    /// is what [`Driver::early`] said: each caller compares it for itself.
    pub(crate) async fn flushed(&self, number: u64) -> Result<(), Failure> {
        let done = self.flusher.covered(async || self.driver.flush().await).await;
        let done = done.and_then(|flushed| {
            if flushed == number {
                Ok(())
            } else {
                Err(Fault::Unavailable("the commit is not confirmed on disk: the server may have started again".into()))
            }
        });
        done.map_err(|fault| self.log_fault(fault))
    }

    /// Whether only one transaction at a time can write.
    #[must_use]
    pub fn one_writer(&self) -> bool {
        self.driver.one_writer()
    }

    /// The keys of the entry, for its encrypted fields.
    pub fn set_keys(&mut self, mut keys: Keys) {
        keys.entry = Arc::clone(&self.entry);
        self.keys = Some(Arc::new(keys));
    }

    /// Refuses a database with encrypted fields, or a sealed cursor, and no key.
    ///
    /// # Errors
    /// The text says which secret to set.
    pub(crate) fn has_keys(&self) -> Result<(), String> {
        let sealed = self.catalog.models.iter().find(|model| model.fields.iter().any(|field| field.encrypted));
        match sealed {
            Some(model) if self.keys.is_none() => Err(format!(
                "{} has Encrypted() fields: store a key with `vector2 secrets set db.encryption_key` (db.NAME.encryption_key for another entry)",
                model.name
            )),
            _ => self.cursors_have_keys(),
        }
    }

    /// A page whose cursor would show a field that its answer leaves out needs a key.
    fn cursors_have_keys(&self) -> Result<(), String> {
        if self.keys.is_some() {
            return Ok(());
        }
        let found = self.hidden_pages().find(|(_, hidden)| hidden.route.is_none());
        let Some((name, hidden)) = found else { return Ok(()) };
        let field = &hidden.field;
        Err(format!(
            "{name} sorts by \"{field}\", but the answer leaves it out, so the cursor would show it.\n\
             Add {field} to the answer, sort by another field, or set {}.",
            self.key_setting()
        ))
    }

    /// Without a key: what to warn about at the start, where a route may leave a
    /// sorted field out of its page.
    pub(crate) fn unsealed_guesses(&self) -> Vec<String> {
        if self.keys.is_some() {
            return Vec::new();
        }
        let guesses = self.hidden_pages().filter_map(|(name, hidden)| {
            let (class, field) = (hidden.route.as_ref()?, &hidden.field);
            Some(format!(
                "vector2: {name} sorts by \"{field}\", and a route promises {class}, which leaves it out, so the \
                 cursor may show it. Read the page with into={class}, or set {}.",
                self.key_setting()
            ))
        });
        guesses.collect()
    }

    fn hidden_pages(&self) -> impl Iterator<Item = (&str, &crate::program::Hidden)> {
        self.plans.iter().flat_map(|ready| {
            let first = ready.variants.made().next();
            let pages = first.map(|variant| variant.program.reply.hidden()).unwrap_or_default();
            pages.into_iter().map(|hidden| (&*ready.name, hidden))
        })
    }

    fn key_setting(&self) -> String {
        let dot = if self.entry.is_empty() { "" } else { "." };
        format!("db.{}{dot}encryption_key", self.entry)
    }

    /// `[db] cache_bytes`: the room for the answers of `@cached`. Call it before
    /// another owner joins and before the first run.
    pub fn set_cache_bytes(&mut self, bytes: usize) {
        self.cache = Cache::new(bytes, self.statement);
        note_tables(&self.cache, &self.catalog, &mut self.plans);
    }

    /// Sends the database text of every fault to this sink.
    pub fn set_log(&mut self, sink: Sink) {
        self.log = Some(sink);
    }

    /// How many plans the database has; their numbers are `0..plan_count()`.
    #[must_use]
    pub fn plan_count(&self) -> usize {
        self.plans.len()
    }

    /// The catalog that this database was opened with.
    #[must_use]
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Whether the transaction with this number is still open.
    pub fn is_open(&self, id: u64) -> bool {
        self.sessions.is_open(id)
    }

    /// How many transactions are open, or being opened.
    #[must_use]
    pub fn open_transactions(&self) -> usize {
        self.sessions.count()
    }
}

/// Checks the catalog, then checks, compiles and prepares every plan.
fn compiled<D: Driver>(
    driver: &D,
    catalog: &Catalog,
    plans: &[Plan],
    rules: &Rules,
    audit: Option<&Audit>,
    cache: &Cache,
) -> Res<Vec<Ready<D>>> {
    check_catalog::check(catalog)?;
    driver.joined(catalog).map_err(|why| Error::new("database", why))?;
    if let Some(all) = &rules.referring {
        driver.referring(all);
    }
    rules.check(catalog)?;
    let mut room = ready::MAX_PROGRAMS;
    let built = plans.iter().map(|plan| ready::build(driver, catalog, plan, rules, audit, &mut room));
    let mut built = built.collect::<Res<Vec<_>>>()?;
    note_tables(cache, catalog, &mut built);
    Ok(built)
}

fn note_tables<D: Driver>(cache: &Cache, catalog: &Catalog, plans: &mut [Ready<D>]) {
    for ready in plans {
        ready.tables = cache.tables_of(catalog, ready.variants.made().map(|variant| &variant.program));
    }
}
