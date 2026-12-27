//! Routes that a module answers without Python. The network thread turns the checked
//! request into cells, the module gives finished JSON.
//!
//! The engine does not know the module. A method says it with an attribute
//! `__vector_direct__ = (method, service, entry, number, needs_tenant, writes)`,
//! and the service takes `[number, NULL, tenant or NULL, time, arguments, true]`.
//! In an app with rules of `only` two more follow: `false`, and `[rule sets, user
//! or NULL, permissions]` of the verified caller, which is never NULL there.

use std::sync::{Arc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderValue, StatusCode};
use pyo3::prelude::*;
use pyo3::types::{PyTuple, PyType};
use v2_abi::Cell;
use v2_core::error::error_response;
use v2_core::{Error, Response};
use v2_loader::{CallError, Kind, Set};
use v2_runtime::{Call, Reply};
use v2_security::Verified;
use super::modules;
use super::who::verified;
use crate::bridge::forms::{Input, Keep, Misfit};
use crate::declare::{Operation, Tools, inputs};
use crate::errors::stop;

const MARK: &str = "__vector_direct__";
const NO_TENANT: &str = "this request has no tenant, so the database cannot be used for it";

/// The call that stands for a handler.
pub(super) struct Direct {
    /// Weak, so a route never keeps a module open after the stop.
    set: Weak<Set>,
    service: u32,
    number: i64,
    needs_tenant: bool,
    inputs: Vec<Input>,
    /// The rule sets of the route; None in an app without rules with `only`.
    rules: Option<Box<[i64]>>,
}

/// Whether any method of the class calls a module. It reads the class and its
/// bases as the `db` module does, so no property of a foreign class runs.
pub(super) fn calls_modules(class: &Bound<'_, PyAny>) -> PyResult<bool> {
    for one in class.cast::<PyType>()?.mro() {
        // The class itself may say so, as `Send` of a stored event does.
        if one.getattr("__dict__")?.contains(MARK)? {
            return Ok(true);
        }
        for value in one.getattr("__dict__")?.call_method0("values")?.try_iter()? {
            if value?.getattr_opt(MARK)?.is_some() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The direct call of a handler. `None`: Python answers it.
pub(super) fn of(
    tools: &Tools<'_>,
    operation: &Operation,
    handler: &Bound<'_, PyAny>,
    sets: Option<&Bound<'_, PyTuple>>,
) -> PyResult<Option<Direct>> {
    let Some(function) = handler.getattr_opt("__func__")? else {
        return Ok(None);
    };
    // `None` marks a class that calls modules, without a direct form (`@job`).
    let Some(mark) = function.getattr_opt(MARK)?.filter(|mark| !mark.is_none()) else {
        return Ok(None);
    };
    let mark = mark.cast_into::<PyTuple>()?;
    // A decorator on top copies the attributes. It has to run, so Python answers.
    if !mark.get_item(0)?.is(&function) {
        return Ok(None);
    }
    let (service, entry): (String, String) =
        (mark.get_item(1)?.extract()?, mark.get_item(2)?.extract()?);
    let (number, needs_tenant) = (mark.get_item(3)?.extract()?, mark.get_item(4)?.extract()?);
    // An older mark has five items and counts as not writing.
    let writes = mark.len() > 5 && mark.get_item(5)?.is_truthy()?;
    let reads = matches!(operation.method.as_str(), "GET" | "QUERY") && !operation.streams;
    if writes && reads {
        stop!(
            "{} is a query, but its @db function writes. Make the route a @command, or remove \
             the write.",
            operation.name
        );
    }
    if needs_tenant && operation.public {
        stop!(
            "{} is public, so it has no tenant, but it uses a model that belongs to a tenant. \
             Remove public=True, or use a model without tenant.",
            operation.name
        );
    }
    let Some(inputs) = inputs(tools, operation)? else {
        return Ok(None);
    };
    let set = modules::current()?;
    Ok(Some(Direct {
        service: modules::target(&set, &service, &entry)?,
        set: Arc::downgrade(&set),
        number,
        needs_tenant,
        inputs,
        rules: sets.map(|sets| sets.extract::<Vec<i64>>()).transpose()?.map(Vec::into_boxed_slice),
    }))
}

impl Direct {
    fn run(&self, call: &Call) -> Reply {
        let Some(set) = self.set.upgrade() else {
            return Reply::Now(Error::Busy.into());
        };
        // Only the verified caller names the tenant, never the request.
        let tenant = call.identity.as_ref().map(|identity| identity.tenant.as_str());
        if self.needs_tenant && tenant.is_none() {
            let status = StatusCode::FORBIDDEN;
            return Reply::Now(error_response(status, "E_FORBIDDEN", NO_TENANT, &[]));
        }
        let keep = Keep::default();
        let Ok(answer) = self.start(&set, call, tenant, &keep) else {
            return Reply::Now(Error::Internal.into());
        };
        Reply::Later(Box::pin(async move {
            match answer.await {
                Ok(json) => Response::empty(StatusCode::OK)
                    .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
                    .body(json),
                Err(error) => refusal(&error),
            }
        }))
    }

    /// Starts the call. The module copies what it keeps, so the cells end here.
    fn start<'a>(
        &'a self,
        set: &Arc<Set>,
        call: &'a Call,
        tenant: Option<&'a str>,
        keep: &'a Keep<'a>,
    ) -> Result<impl Future<Output = Result<Bytes, CallError>> + Send + 'static + use<>, Misfit>
    {
        let mut arguments = Vec::with_capacity(self.inputs.len());
        for input in &self.inputs {
            arguments.push(input.cell(&call.path, &call.args, call.data.as_ref(), keep)?);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |since| i64::try_from(since.as_micros()).unwrap_or(i64::MAX));
        let mut cells = [
            Cell::int(self.number),
            Cell::NULL,
            tenant.map_or(Ok(Cell::NULL), Cell::text)?,
            Cell::int(now),
            keep.list(arguments)?,
            Cell::bool(true),
            Cell::bool(false),
            Cell::NULL,
        ];
        let Some(sets) = &self.rules else {
            return Ok(set.call_bytes(self.service, &Cell::list(&cells[..6])?));
        };
        // With what the roles of the app give, as Python would see the caller.
        let who = verified(call.identity.clone(), call.access.clone());
        let user = who.as_ref().map(Verified::user).filter(|user| !user.is_empty());
        let names: Vec<&str> = who.as_ref().map_or_else(Vec::new, |who| who.permissions().collect());
        let names = names.into_iter().map(Cell::text).collect::<Result<Vec<_>, _>>()?;
        let sets: Vec<Cell<'_>> = sets.iter().map(|&number| Cell::int(number)).collect();
        let rules = [
            Cell::list(&sets)?,
            user.map_or(Ok(Cell::NULL), Cell::text)?,
            Cell::list(&names)?,
        ];
        cells[7] = Cell::list(&rules)?;
        Ok(set.call_bytes(self.service, &Cell::list(&cells)?))
    }
}

/// The operation behind a direct route.
pub(super) fn operation(direct: Direct) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |call, _| direct.run(&call)
}

/// The answer that Python would give for the same error. See `bridge::answers`.
pub(crate) fn refusal(error: &CallError) -> Response {
    if error.kind != Kind::Refused {
        v2_loader::write_log(
            v2_abi::level::ERROR,
            &format!("module call failed: {error}"),
        );
        return Error::Internal.into();
    }
    let (status, code) = match &*error.code {
        "E_NOT_FOUND" => (StatusCode::NOT_FOUND, "E_NOT_FOUND"),
        "E_CONFLICT" => (StatusCode::CONFLICT, "E_CONFLICT"),
        "E_FORBIDDEN" => (StatusCode::FORBIDDEN, "E_FORBIDDEN"),
        "E_UNAVAILABLE" => (StatusCode::SERVICE_UNAVAILABLE, "E_UNAVAILABLE"),
        "E_TOO_LARGE" => (StatusCode::PAYLOAD_TOO_LARGE, "E_TOO_LARGE"),
        "E_UNAUTHORIZED" => (StatusCode::UNAUTHORIZED, "E_UNAUTHORIZED"),
        "E_RATE_LIMIT" => (StatusCode::TOO_MANY_REQUESTS, "E_RATE_LIMIT"),
        "E_DEADLINE" => (StatusCode::GATEWAY_TIMEOUT, "E_DEADLINE"),
        "E_UNCERTAIN" => (StatusCode::BAD_GATEWAY, "E_UNCERTAIN"),
        _ => (StatusCode::BAD_REQUEST, "E_VALIDATION"),
    };
    error_response(status, code, &error.message, &[])
}
