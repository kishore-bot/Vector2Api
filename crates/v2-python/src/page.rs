//! Routes for pages, which the engine answers alone: the request is checked
//! on the network thread, the query runs on the database thread, and the rows
//! become JSON there. Python is not involved.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use v2_core::error::invalid;
use v2_core::pulse::{EventKind, SpanKind};
use v2_core::{Call, Error as Refusal, Reply, Response};
use v2_db::row::{Changed, Failed, Kind, Parts, Reference, Row, Source, Statement};
use v2_db::{Error, Explain, Fixed, Page, Pool, QueryObserver};

use crate::database::{Database, param};
use crate::inbox::{Inbox, Message};
use crate::pulse::Trace;
use crate::schema::compile;

/// `vector2.data.page.PagePlan`.
#[derive(FromPyObject)]
pub(crate) struct PageSpec<'py> {
    #[pyo3(default)]
    replica: bool,
    statements: Vec<String>,
    values: Vec<Bound<'py, PyAny>>,
    tenant_at: Vec<usize>,
    filters: usize,
    size: i64,
    /// `vector2.core.types.FieldShape`
    shown: Vec<Bound<'py, PyAny>>,
    cursor: Vec<(usize, Bound<'py, PyAny>)>,
}

impl PageSpec<'_> {
    fn build(self) -> PyResult<Page> {
        let fixed = self
            .values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                if self.tenant_at.contains(&i) {
                    Ok(Fixed::Tenant)
                } else {
                    param(value).map(Fixed::Value)
                }
            })
            .collect::<PyResult<_>>()?;
        let names = self
            .shown
            .iter()
            .map(|field| field.getattr("name")?.extract::<String>())
            .collect::<PyResult<Vec<_>>>()?;
        let shown = names
            .iter()
            .zip(&self.shown)
            .map(|(name, field)| Ok((name.as_str(), compile(&field.getattr("shape")?)?.0)))
            .collect::<PyResult<_>>()?;
        let cursor = self
            .cursor
            .iter()
            .map(|(at, shape)| Ok((*at, compile(shape)?.0)))
            .collect::<PyResult<_>>()?;
        let statements = self.statements.into_iter().map(Into::into).collect();
        Page::new(statements, fixed, self.filters, self.size, shown, cursor)
            .map_err(PyValueError::new_err)
    }
}

/// `vector2.data.row.RowPlan`.
#[derive(FromPyObject)]
pub(crate) struct RowSpec<'py> {
    kind: String,
    statement: String,
    /// `("key",)`, `("tenant",)`, `("fixed", value)`, `("field", i)`,
    /// `("sent", i)`, `("query", i)` or `("uuid",)`.
    params: Vec<Bound<'py, PyTuple>>,
    /// `vector2.core.types.FieldShape`
    shown: Vec<Bound<'py, PyAny>>,
    missing: String,
    tenant: bool,
    defaults: Vec<Bound<'py, PyAny>>,
    version_at: Option<usize>,
    exists: Option<String>,
    exists_params: Vec<Bound<'py, PyTuple>>,
    refs: Vec<(usize, String, String)>,
    rules: Vec<(String, u16, String)>,
    taken: String,
    stale: String,
    in_use: String,
    timeout: f64,
}

fn source(source: &Bound<'_, PyTuple>) -> PyResult<Source> {
    let tag: String = source.get_item(0)?.extract()?;
    let at = || source.get_item(1)?.extract::<usize>();
    match (tag.as_str(), source.len()) {
        ("key", 1) => Ok(Source::Key),
        ("tenant", 1) => Ok(Source::Tenant),
        ("uuid", 1) => Ok(Source::Uuid),
        ("field", 2) => at().map(Source::Field),
        ("sent", 2) => at().map(Source::Sent),
        ("query", 2) => at().map(Source::Query),
        ("fixed", 2) => param(&source.get_item(1)?).map(Source::Fixed),
        _ => Err(PyValueError::new_err(format!("bad row source {tag}"))),
    }
}

impl RowSpec<'_> {
    fn build(self) -> PyResult<Row> {
        let names = self
            .shown
            .iter()
            .map(|field| field.getattr("name")?.extract::<String>())
            .collect::<PyResult<Vec<_>>>()?;
        let shown = names
            .iter()
            .zip(&self.shown)
            .map(|(name, field)| Ok((name.as_str(), compile(&field.getattr("shape")?)?.0)))
            .collect::<PyResult<_>>()?;
        let statement = |sql: String, params: &[Bound<'_, PyTuple>]| {
            Ok::<_, PyErr>(Statement {
                sql,
                params: params.iter().map(source).collect::<PyResult<_>>()?,
            })
        };
        let refs = self
            .refs
            .into_iter()
            .map(|(field, sql, missing)| Reference {
                field,
                sql,
                missing,
            })
            .collect();
        let limit = Duration::try_from_secs_f64(self.timeout)
            .map_err(|_| PyValueError::new_err("the transaction timeout must be 0 or more"))?;
        Row::new(Parts {
            kind: Kind::named(&self.kind).map_err(PyValueError::new_err)?,
            statement: statement(self.statement, &self.params)?,
            shown,
            missing: self.missing,
            tenant: self.tenant,
            defaults: self.defaults.iter().map(param).collect::<PyResult<_>>()?,
            version_at: self.version_at,
            exists: match self.exists {
                Some(sql) => Some(statement(sql, &self.exists_params)?),
                None => None,
            },
            refs,
            explain: Explain::new(self.rules, self.taken).map_err(PyValueError::new_err)?,
            stale: self.stale,
            in_use: self.in_use,
            limit,
        })
        .map_err(PyValueError::new_err)
    }
}

/// The operation behind a row route: the one of `vector2-server` too. After
/// a write, Python clears what it keeps of the table (`Message::Changed`).
pub(crate) fn row_operation(
    spec: RowSpec<'_>,
    database: Option<&Database>,
    tenants: Arc<[Box<str>]>,
    inbox: Arc<Inbox>,
    handler: usize,
    observe: Option<QueryObserver>,
) -> PyResult<impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static> {
    let row = spec.build()?;
    let Some(database) = database else {
        return Err(PyValueError::new_err("a row route needs the database"));
    };
    let changed: Option<Changed> = row.kind().writes().then(|| {
        let inbox = inbox.clone();
        Arc::new(move || inbox.push(Message::Changed(handler))) as Changed
    });
    let failed: Failed =
        Arc::new(move |error| inbox.push(Message::Failed(handler, error.to_string())));
    Ok(v2_db::row::operation(
        row,
        database.pool.clone().observing(observe),
        database.runtime.clone(),
        tenants,
        failed,
        changed,
    ))
}

/// Stops the query when the request is dropped, for example because the
/// client has left. The server then gets a cancel request.
struct Aborting<T>(JoinHandle<T>);

impl<T> Drop for Aborting<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn retry_on_primary(error: &Error) -> bool {
    match error {
        Error::Refused { code, .. } => code == "40001",
        Error::Connect(_) | Error::Lost | Error::PoolTimeout => true,
        _ => false,
    }
}

/// The operation behind a page route. `tenants` are the names of the tenant
/// numbers, and `handler` is the number for the log.
pub(crate) fn operation(
    spec: PageSpec<'_>,
    database: Option<&Database>,
    tenants: Arc<[Box<str>]>,
    inbox: Arc<Inbox>,
    handler: usize,
    observe: Option<QueryObserver>,
) -> PyResult<impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static> {
    let replica = spec.replica;
    let page = Arc::new(spec.build()?);
    let Some(database) = database else {
        return Err(PyValueError::new_err("a page needs the database"));
    };
    let pool: Pool = database.pool.clone().observing(observe.clone());
    let runtime: Handle = database.runtime.clone();
    let replicas = replica.then(|| database.replicas.clone());
    Ok(move |call: Call, _body: Bytes| {
        let tenant = v2_db::row::tenant_of(&call, &tenants);
        let prepared = match page.prepare(tenant, &call.args) {
            Ok(prepared) => prepared,
            Err(problem) => return Reply::Now(invalid(&[problem])),
        };
        let (page, pool, inbox) = (page.clone(), pool.clone(), inbox.clone());
        let selected = replicas
            .as_ref()
            .and_then(|healthy| healthy.pick())
            .map(|(reader, worker)| (reader.observing(observe.clone()), worker));
        let trace = call.trace.map(|trace| Trace::new(trace, call.endpoint));
        let task = runtime.spawn(async move {
            let _span = trace.as_ref().map(|trace| trace.step(SpanKind::Database));
            if let Some((reader, worker)) = selected {
                // Each connection driver must stay on its own pool's runtime.
                // Dropping the primary task also aborts this replica statement.
                let (query, args) = (page.clone(), prepared.clone());
                let mut read =
                    Aborting(worker.spawn(async move { query.run(&reader, args).await }));
                match (&mut read.0).await {
                    Ok(Ok(body)) => return Response::json(body),
                    Ok(Err(error)) if !retry_on_primary(&error) => {
                        return answer(&error, &inbox, handler);
                    }
                    Err(join) if join.is_panic() => return Refusal::Internal.into(),
                    _ => {}
                }
                if let Some(trace) = &trace {
                    trace.note(EventKind::Retry);
                }
            }
            match page.run(&pool, prepared).await {
                Ok(body) => Response::json(body),
                Err(error) => answer(&error, &inbox, handler),
            }
        });
        let task = Aborting(task);
        Reply::Later(Box::pin(async move {
            let mut task = task;
            (&mut task.0)
                .await
                .unwrap_or_else(|_| Refusal::Internal.into())
        }))
    })
}

/// What the client sees: the answer of a Python handler to the same error. A
/// 500 has its reason in the log.
pub(crate) fn answer(error: &Error, inbox: &Inbox, handler: usize) -> Response {
    let response = v2_db::answer(error);
    if response.status.is_server_error() && !matches!(error, Error::PoolTimeout | Error::Timeout) {
        inbox.push(Message::Failed(handler, error.to_string()));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recovery_conflicts_and_unavailable_replicas_retry() {
        let refused = |code: &str| Error::Refused {
            code: code.into(),
            message: String::new(),
            constraint: None,
        };
        assert!(retry_on_primary(&refused("40001")));
        assert!(retry_on_primary(&Error::Lost));
        assert!(retry_on_primary(&Error::PoolTimeout));
        assert!(retry_on_primary(&Error::Connect(String::new())));
        assert!(!retry_on_primary(&refused("42501")));
        assert!(!retry_on_primary(&Error::Timeout));
    }
}
