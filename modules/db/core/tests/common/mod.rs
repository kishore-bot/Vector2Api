//! Shared test parts: a fake in-memory driver that records every statement it is
//! given, a small block-on for the async calls, and a sample catalog with a
//! tenant model, a second tenant model and a model without a tenant.

#![allow(dead_code)]

use std::future::Future;
use std::pin::pin;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::driver::{Begin, Driver, Fault, Rows};
use v2_db::failure::Failure;
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, OnDelete, Reference};
use v2_db::op::{Filter, Op};
use v2_db::plan::{Answer, Plan, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;

/// The state of the fake. Clones of [`Fake`] share it, so a test keeps a handle.
#[derive(Default)]
pub struct Inner {
    pub log: Mutex<Vec<Op>>,
    /// The values that came with each statement, in the order of `log`.
    pub values: Mutex<Vec<Vec<Datum>>>,
    /// What every cell of an answer holds; a 1 when None.
    pub cell: Mutex<Option<Datum>>,
    /// A whole row, in place of `cell` in every column.
    pub row: Mutex<Option<Vec<Datum>>>,
    pub begins: AtomicUsize,
    pub commits: AtomicUsize,
    pub rollbacks: AtomicUsize,
    /// How many statements still fail with `Contended`.
    pub contended: AtomicUsize,
    /// The next statement fails with this fault, once.
    pub fail_with: Mutex<Option<Fault>>,
    /// The next update fails with this fault, once; other statements pass.
    pub fail_update: Mutex<Option<Fault>>,
    /// Rows that each read returns.
    pub read_rows: AtomicUsize,
    /// Each `begin` waits once before it answers, so a test can cancel it.
    pub hold_begin: AtomicBool,
    /// Each statement waits once before it answers, so a test can cancel it.
    pub hold_run: AtomicBool,
    /// Each statement without a transaction waits once before it answers.
    pub hold_once: AtomicBool,
    /// Each commit waits once before it answers.
    pub hold_commit: AtomicBool,
    /// Set: no rollback ends, as on a lost connection.
    pub lost_rollbacks: AtomicBool,
    /// The next commit fails with this fault, once.
    pub fail_commit: Mutex<Option<Fault>>,
    /// Set: several reads are taken as one statement, of this many parts.
    pub join: AtomicBool,
    pub parts: AtomicUsize,
    /// How many joined statements ran.
    pub joined: AtomicUsize,
    /// Set: the fake locks and reads in one statement, as PostgreSQL does.
    pub one_lock: AtomicBool,
    /// Set: `lock=` frees its lock early, so its ends wait for a flush.
    pub early: AtomicBool,
    pub flushes: AtomicUsize,
    /// How often the server started again.
    pub lives: AtomicUsize,
    /// Set: the server starts again at each end, before the flush.
    pub crashes: AtomicBool,
    /// The next flush fails with this fault, once.
    pub fail_flush: Mutex<Option<Fault>>,
    /// Each flush waits once before it answers.
    pub hold_flush: AtomicBool,
    /// How many statements went in each trip, in order.
    pub sent: Mutex<Vec<usize>>,
}

/// Records every statement it is given; answers each read with the set number of rows.
#[derive(Clone, Default)]
pub struct Fake(pub Arc<Inner>);

impl Fake {
    pub fn locks_while_reading(&self) {
        self.0.one_lock.store(true, Ordering::SeqCst);
    }

    fn crash(&self) {
        if self.0.crashes.load(Ordering::SeqCst) {
            self.0.lives.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn trip(&self, statements: usize) {
        if let Ok(mut sent) = self.0.sent.lock() {
            sent.push(statements);
        }
    }

    /// The statements of each trip.
    pub fn trips(&self) -> Vec<Vec<Op>> {
        let mut statements = self.statements().into_iter();
        let sent = self.0.sent.lock().map(|sent| sent.clone()).unwrap_or_default();
        sent.into_iter().map(|count| statements.by_ref().take(count).collect()).collect()
    }

    pub fn reads(&self, rows: usize) {
        self.0.read_rows.store(rows, Ordering::SeqCst);
    }

    pub fn contended(&self, times: usize) {
        self.0.contended.store(times, Ordering::SeqCst);
    }

    pub fn fail_next(&self, fault: Fault) {
        if let Ok(mut slot) = self.0.fail_with.lock() {
            *slot = Some(fault);
        }
    }

    pub fn fail_next_update(&self, fault: Fault) {
        if let Ok(mut slot) = self.0.fail_update.lock() {
            *slot = Some(fault);
        }
    }

    pub fn hold_begins(&self) {
        self.0.hold_begin.store(true, Ordering::SeqCst);
    }

    pub fn hold_statements(&self) {
        self.0.hold_run.store(true, Ordering::SeqCst);
    }

    pub fn statements(&self) -> Vec<Op> {
        self.0.log.lock().map(|log| log.clone()).unwrap_or_default()
    }

    pub fn values(&self) -> Vec<Vec<Datum>> {
        self.0.values.lock().map(|values| values.clone()).unwrap_or_default()
    }

    pub fn cells(&self, cell: Datum) {
        if let Ok(mut slot) = self.0.cell.lock() {
            *slot = Some(cell);
        }
    }

    fn record(&self, values: &[Datum]) {
        if let Ok(mut log) = self.0.values.lock() {
            log.push(values.to_vec());
        }
    }

    pub fn begins(&self) -> usize {
        self.0.begins.load(Ordering::SeqCst)
    }

    pub fn commits(&self) -> usize {
        self.0.commits.load(Ordering::SeqCst)
    }

    pub fn rollbacks(&self) -> usize {
        self.0.rollbacks.load(Ordering::SeqCst)
    }

    fn statement(&self, op: &Prepared) -> Result<FakeRows, Fault> {
        if let Ok(mut log) = self.0.log.lock() {
            log.push(op.0.clone());
        }
        let left = self.0.contended.load(Ordering::SeqCst);
        if left > 0 {
            self.0.contended.store(left - 1, Ordering::SeqCst);
            return Err(Fault::Contended("the fake is busy".into()));
        }
        if let Ok(mut fail) = self.0.fail_with.lock()
            && let Some(fault) = fail.take()
        {
            return Err(fault);
        }
        if matches!(op.0, Op::Update { .. })
            && let Ok(mut fail) = self.0.fail_update.lock()
            && let Some(fault) = fail.take()
        {
            return Err(fault);
        }
        let count = self.0.read_rows.load(Ordering::SeqCst);
        let cell = self.0.cell.lock().ok().and_then(|cell| cell.clone()).unwrap_or(Datum::Int(1));
        let row = self.0.row.lock().ok().and_then(|row| row.clone()).unwrap_or_else(|| vec![cell; 4]);
        Ok(FakeRows {
            rows: (0..count).map(|_| row.clone()).collect(),
        })
    }
}

pub struct Prepared(pub Op);

pub struct FakeRows {
    pub rows: Vec<Vec<Datum>>,
}

impl Rows for FakeRows {
    fn count(&self) -> u64 {
        self.rows.len() as u64
    }

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, row: usize, column: usize) -> Result<Datum, Fault> {
        self.rows
            .get(row)
            .and_then(|found| found.get(column))
            .cloned()
            .ok_or_else(|| Fault::Broken("no such value in the fake".into()))
    }

    fn write_json(&self, row: usize, column: usize, out: &mut Vec<u8>) -> Result<(), Fault> {
        let value = self.get(row, column)?;
        v2_db::json::datum(&value, out)
    }
}

impl Driver for Fake {
    type Prepared = Prepared;
    type Rows = FakeRows;
    type Tx = ();

    fn statement(&self) -> Duration {
        Duration::from_secs(30)
    }

    async fn alive(&self) -> Result<(), Fault> {
        Ok(())
    }

    fn locks_while_reading(&self) -> bool {
        self.0.one_lock.load(Ordering::SeqCst)
    }

    fn prepare(&self, _catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
        Ok(Prepared(op.clone()))
    }

    fn prepare_together(&self, _catalog: &Catalog, ops: &[Op]) -> Option<Prepared> {
        if !self.0.join.load(Ordering::SeqCst) {
            return None;
        }
        self.0.parts.store(ops.len(), Ordering::SeqCst);
        ops.first().map(|op| Prepared(op.clone()))
    }

    fn split_together(&self, _op: &Prepared, rows: FakeRows) -> Result<Vec<FakeRows>, Fault> {
        self.0.joined.fetch_add(1, Ordering::SeqCst);
        let parts = self.0.parts.load(Ordering::SeqCst);
        Ok((0..parts).map(|_| FakeRows { rows: rows.rows.clone() }).collect())
    }

    async fn run_together(&self, _begin: Begin, op: &Prepared, values: &[Datum]) -> Result<Vec<FakeRows>, Fault> {
        self.record(values);
        self.0.joined.fetch_add(1, Ordering::SeqCst);
        self.trip(self.0.parts.load(Ordering::SeqCst));
        (0..self.0.parts.load(Ordering::SeqCst)).map(|_| self.statement(op)).collect()
    }

    async fn once(&self, _begin: Begin, op: &Prepared, values: &[Datum]) -> Result<FakeRows, Fault> {
        self.record(values);
        self.trip(1);
        if self.0.hold_once.load(Ordering::SeqCst) {
            YieldOnce(false).await;
        }
        self.statement(op)
    }

    async fn begin(&self, _begin: Begin) -> Result<(), Fault> {
        self.0.begins.fetch_add(1, Ordering::SeqCst);
        if self.0.hold_begin.load(Ordering::SeqCst) {
            YieldOnce(false).await;
        }
        Ok(())
    }

    async fn run(&self, _tx: &mut (), op: &Prepared, values: &[Datum]) -> Result<FakeRows, Fault> {
        self.record(values);
        self.trip(1);
        if self.0.hold_run.load(Ordering::SeqCst) {
            YieldOnce(false).await;
        }
        self.statement(op)
    }

    async fn run_all(&self, _tx: &mut (), ops: &[(&Prepared, &[Datum])]) -> Result<Vec<FakeRows>, (usize, Fault)> {
        self.trip(ops.len());
        let mut out = Vec::with_capacity(ops.len());
        for (place, (op, values)) in ops.iter().enumerate() {
            self.record(values);
            out.push(self.statement(op).map_err(|fault| (place, fault))?);
        }
        Ok(out)
    }

    async fn begin_locked(&self, begin: Begin, _key: i64) -> Result<(), Fault> {
        self.begin(begin).await
    }

    fn early(&self, _tx: &()) -> Option<u64> {
        self.0.early.load(Ordering::SeqCst).then(|| self.0.lives.load(Ordering::SeqCst) as u64)
    }

    async fn flush(&self) -> Result<u64, Fault> {
        self.0.flushes.fetch_add(1, Ordering::SeqCst);
        if self.0.hold_flush.load(Ordering::SeqCst) {
            YieldOnce(false).await;
        }
        match self.0.fail_flush.lock().ok().and_then(|mut fail| fail.take()) {
            Some(fault) => Err(fault),
            None => Ok(self.0.lives.load(Ordering::SeqCst) as u64),
        }
    }

    async fn commit(&self, _tx: ()) -> Result<(), Fault> {
        self.0.commits.fetch_add(1, Ordering::SeqCst);
        self.crash();
        if self.0.hold_commit.load(Ordering::SeqCst) {
            YieldOnce(false).await;
        }
        match self.0.fail_commit.lock().ok().and_then(|mut fail| fail.take()) {
            Some(fault) => Err(fault),
            None => Ok(()),
        }
    }

    async fn rollback(&self, _tx: ()) -> Result<(), Fault> {
        self.0.rollbacks.fetch_add(1, Ordering::SeqCst);
        self.crash();
        while self.0.lost_rollbacks.load(Ordering::SeqCst) {
            YieldOnce(false).await;
        }
        Ok(())
    }
}

/// Runs a future to its end. The fake never waits, so a plain poll loop is enough.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut cx = Context::from_waker(Waker::noop());
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

/// Waits once: the first poll is pending and wakes at once, the second is ready.
pub struct YieldOnce(pub bool);

impl Future for YieldOnce {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

/// One poll with a no-op waker. A test uses it to stop a call in the middle, then drops it.
pub fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    let mut cx = Context::from_waker(Waker::noop());
    future.poll(&mut cx)
}

pub fn field(name: &str, kind: Kind) -> Field {
    Field {
        name: name.into(),
        kind,
        nullable: false,
        made: None,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    }
}

/// The sample catalog.
///
/// - model 0 `Task` (tenant field 1, deleted field 7, version field 6):
///   0 id, 1 tenant_id, 2 title, 3 position (nullable), 4 secret (encrypted),
///   5 project_id (refers to Project), 6 version, 7 deleted_at, 8 due_at (nullable).
/// - model 1 `Project` (tenant field 1): 0 id, 1 tenant_id, 2 name.
/// - model 2 `Note` (no tenant): 0 id, 1 text, 2 amount.
pub fn catalog() -> Catalog {
    let id = Field {
        made: Some(Made::Key),
        ..field("id", Kind::Int)
    };
    let task = Model {
        name: "Task".into(),
        table: "tasks".into(),
        fields: vec![
            id.clone(),
            field("tenant_id", Kind::Int),
            field("title", Kind::Text),
            Field {
                nullable: true,
                ..field("position", Kind::Int)
            },
            field("secret", Kind::Text),
            Field {
                refers: Some(Reference {
                    model: ModelId(1),
                    on_delete: OnDelete::Restrict,
                }),
                ..field("project_id", Kind::Int)
            },
            field("version", Kind::Int),
            Field {
                nullable: true,
                ..field("deleted_at", Kind::Time)
            },
            Field {
                nullable: true,
                ..field("due_at", Kind::Time)
            },
        ],
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: Some(FieldId(7)),
        version: Some(FieldId(6)),
        unique: Vec::new(),
        index: Vec::new(),
    };
    let project = Model {
        name: "Project".into(),
        table: "projects".into(),
        fields: vec![id.clone(), field("tenant_id", Kind::Int), field("name", Kind::Text)],
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    };
    let note = Model {
        name: "Note".into(),
        table: "notes".into(),
        fields: vec![id, field("text", Kind::Text), field("amount", Kind::Decimal)],
        key: FieldId(0),
        tenant: None,
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    };
    Catalog {
        models: vec![task, project, note],
    }
}

/// The test catalog, with `secret` encrypted.
pub fn encrypted_catalog() -> Catalog {
    let mut cat = catalog();
    cat.models[0].fields[4].encrypted = true;
    cat
}

pub fn arg(arg: u16) -> Value {
    Value::Arg {
        arg,
        path: Vec::new(),
    }
}

pub fn plan(name: &str, steps: Vec<Step>, answer: Answer) -> Plan {
    Plan {
        name: name.into(),
        steps,
        answer,
    }
}

/// A plan that answers with nothing.
pub fn quiet(name: &str, steps: Vec<Step>) -> Plan {
    plan(name, steps, Answer::Nothing)
}

pub fn open(fake: Fake, plans: &[Plan]) -> Result<Db<Fake, NoPause>, v2_db::error::Error> {
    Db::new(fake, NoPause, catalog(), plans, Limits::default())
}

/// A run with the time fixed, the answer as JSON.
pub fn run(
    db: &Db<Fake, NoPause>,
    plan: usize,
    tenant: Option<i64>,
    args: &[Datum],
) -> Result<Out, Failure> {
    block_on(db.run(plan, None, tenant.map(Datum::Int), 1_000, args, true))
}

/// True when the filter holds `field = <some slot>` for this field, on the top
/// level or inside a list of conditions.
pub fn has_equal(filter: &Filter, wanted: FieldId) -> bool {
    match filter {
        Filter::Compare { field, sign, .. } => *field == wanted && *sign == v2_db::plan::Sign::Equal,
        Filter::All(items) | Filter::Any(items) => items.iter().any(|item| has_equal(item, wanted)),
        Filter::Not(inner) => has_equal(inner, wanted),
        _ => false,
    }
}

/// True when the filter holds the deleted rule: `field is empty`.
pub fn has_not_deleted(filter: &Filter, wanted: FieldId) -> bool {
    match filter {
        Filter::Null { field, empty: true } => *field == wanted,
        Filter::All(items) => items.iter().any(|item| has_not_deleted(item, wanted)),
        _ => false,
    }
}

pub fn step_row(step: u16) -> Value {
    Value::Row {
        step: StepId(step),
        field: FieldId(0),
    }
}
