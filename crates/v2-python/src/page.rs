//! Routes for pages, which the engine answers alone: the request is checked
//! on the network thread, the query runs on the database thread, and the rows
//! become JSON there. Python is not involved.

use std::sync::Arc;

use bytes::Bytes;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use v2_core::error::invalid;
use v2_core::pulse::{EventKind, SpanKind};
use v2_core::{Call, Error as Refusal, Reply, Response};
use v2_db::row::{Failed, Kind, Parts, Row, Source};
use v2_db::{Error, Fixed, Page, Pool};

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
    /// `("key",)`, `("tenant",)` or `("fixed", value)`.
    params: Vec<Bound<'py, PyTuple>>,
    /// `vector2.core.types.FieldShape`
    shown: Vec<Bound<'py, PyAny>>,
    missing: String,
    tenant: bool,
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
        let params = self
            .params
            .iter()
            .map(|source| {
                let tag: String = source.get_item(0)?.extract()?;
                match (tag.as_str(), source.len()) {
                    ("key", 1) => Ok(Source::Key),
                    ("tenant", 1) => Ok(Source::Tenant),
                    ("fixed", 2) => param(&source.get_item(1)?).map(Source::Fixed),
                    _ => Err(PyValueError::new_err(format!("bad row source {tag}"))),
                }
            })
            .collect::<PyResult<_>>()?;
        Row::new(Parts {
            kind: Kind::named(&self.kind).map_err(PyValueError::new_err)?,
            statement: self.statement,
            params,
            shown,
            missing: self.missing,
            tenant: self.tenant,
        })
        .map_err(PyValueError::new_err)
    }
}

/// The operation behind a row route: the one of `vector2-server` too.
pub(crate) fn row_operation(
    spec: RowSpec<'_>,
    database: Option<&Database>,
    tenants: Arc<[Box<str>]>,
    inbox: Arc<Inbox>,
    handler: usize,
) -> PyResult<impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static> {
    let row = spec.build()?;
    let Some(database) = database else {
        return Err(PyValueError::new_err("a row route needs the database"));
    };
    let failed: Failed =
        Arc::new(move |error| inbox.push(Message::Failed(handler, error.to_string())));
    Ok(v2_db::row::operation(
        row,
        database.pool.clone(),
        database.runtime.clone(),
        tenants,
        failed,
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
) -> PyResult<impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static> {
    let replica = spec.replica;
    let page = Arc::new(spec.build()?);
    let Some(database) = database else {
        return Err(PyValueError::new_err("a page needs the database"));
    };
    let (pool, runtime): (Pool, Handle) = (database.pool.clone(), database.runtime.clone());
    let replicas = replica.then(|| database.replicas.clone());
    Ok(move |call: Call, _body: Bytes| {
        let tenant = match &call.identity {
            Some(identity) => Some(identity.tenant.as_str()),
            None => call
                .caller
                .and_then(|caller| tenants.get(caller.tenant as usize))
                .map(|name| &**name),
        };
        let prepared = match page.prepare(tenant, &call.args) {
            Ok(prepared) => prepared,
            Err(problem) => return Reply::Now(invalid(&[problem])),
        };
        let (page, pool, inbox) = (page.clone(), pool.clone(), inbox.clone());
        let selected = replicas.as_ref().and_then(|healthy| healthy.pick());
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
