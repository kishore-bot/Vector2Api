//! The operation behind a page route, as `v2-python/src/page.rs` builds it:
//! the request is checked on the network thread, the query runs on the
//! database thread, and the rows become JSON there.

use std::sync::Arc;

use bytes::Bytes;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use v2_core::error::invalid;
use v2_core::{Call, Error as Refusal, Reply, Response};
use v2_db::{Error, Fixed, Page, Pool};

use crate::manifest::PageSpec;
use crate::shape::{fixed, shape};

/// The engine's page from the manifest.
///
/// # Errors
/// A part that does not fit, for the startup message.
pub fn build(spec: &PageSpec) -> Result<Page, String> {
    let values = spec
        .values
        .iter()
        .map(fixed)
        .collect::<Result<Vec<Fixed>, _>>()?;
    let shown = spec
        .shown
        .iter()
        .map(|field| Ok((field.name.as_str(), shape(&field.shape)?)))
        .collect::<Result<_, String>>()?;
    let cursor = spec
        .cursor
        .iter()
        .map(|(at, ty)| Ok((*at, shape(ty)?)))
        .collect::<Result<_, String>>()?;
    let statements = spec.statements.iter().map(|s| s.as_str().into()).collect();
    Page::new(statements, values, spec.filters, spec.size, shown, cursor)
}

/// Stops the query when the request is dropped, for example because the
/// client has left. The server then gets a cancel request.
struct Aborting<T>(JoinHandle<T>);

impl<T> Drop for Aborting<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// `tenants` are the names of the tenant numbers of fixed tokens, and
/// `name` is the operation for the log.
pub fn operation(
    page: Page,
    pool: Pool,
    runtime: Handle,
    tenants: Arc<[Box<str>]>,
    name: Arc<str>,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    let page = Arc::new(page);
    move |call: Call, _body: Bytes| {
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
        let (page, pool, name) = (page.clone(), pool.clone(), name.clone());
        let task = runtime.spawn(async move {
            match page.run(&pool, prepared).await {
                Ok(body) => Response::json(body),
                Err(error) => answer(&error, &name),
            }
        });
        let task = Aborting(task);
        Reply::Later(Box::pin(async move {
            let mut task = task;
            (&mut task.0)
                .await
                .unwrap_or_else(|_| Refusal::Internal.into())
        }))
    }
}

/// What the client sees: the answer of the Python host to the same error. A
/// 500 has its reason in the log, as for a Python handler.
pub fn answer(error: &Error, name: &str) -> Response {
    let response = v2_db::answer(error);
    if response.status.is_server_error() && !matches!(error, Error::PoolTimeout | Error::Timeout) {
        eprintln!("{name} failed: {error}");
    }
    response
}
