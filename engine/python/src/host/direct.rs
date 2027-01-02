//! Routes that a module answers without Python. The network thread turns the checked
//! request into cells, the module gives finished JSON.
//!
//! The engine does not know the module. A method says it with an attribute
//! `__vector_direct__ = (method, service, entry, number, needs_tenant, writes)`,
//! and the service takes `[number, NULL, tenant or NULL, time, arguments, true]`.
//! In an app with rules of `only` two more follow: `false`, and `[rule sets, user
//! or NULL, permissions]` of the verified caller, which is never NULL there.
//! A write of an app with audited models sends them too, with no rule sets.
//! A top-level replica read adds a ninth cell, `true`, with a null eighth cell
//! when no rules are sent.

use std::sync::{Arc, Weak};
use std::time::UNIX_EPOCH;

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderValue, StatusCode};
use pyo3::prelude::*;
use pyo3::types::{PyTuple, PyType};
use v2_abi::Cell;
use v2_core::error::{error_response, fault_response};
use v2_core::{Error, Response};
use v2_loader::{CallError, Kind, Set};
use v2_runtime::{Call, Reply};
use v2_schema::json::rename_keys;
use v2_security::Verified;
use super::debug;
use super::forward::{self, Behind, Owners, Step};
use super::modules;
use super::who::verified;
use super::contract::behind;
use super::named;
use crate::bridge::forms::{Input, Keep, Misfit, Place};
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
    replica: bool,
    /// The name of `lock=`: then the call is `db.run_locked/1`, which takes the
    /// name before the items of `db.run/1`.
    lock: Option<Box<str>>,
    /// The keys of the module's JSON that are written otherwise outside.
    renames: Arc<[(Box<str>, Box<str>)]>,
    /// For the `fields` of a refusal of the database. None for a route that only
    /// reads: a request of it pays nothing.
    sent: Option<Arc<[named::Sent]>>,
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

/// Why no route of this kind can be answered without Python, whatever its body
/// is. The server and `explain` ask the same.
pub(crate) fn barred(operation: &Operation) -> Option<&'static str> {
    Some(if operation.cookies().next().is_some() {
        "a CookieSession is opened and sealed around Python"
    } else if operation.rules.is_some() {
        "a rule is asked in Python"
    } else if operation.hooks.is_some() {
        "guards or an around run in Python"
    } else if operation.answer_names.clash {
        "one name of its answer is renamed in one class and not in another"
    } else if operation.out.is_some() {
        "the answer is not JSON"
    } else if operation.once {
        "once=True claims its key in Python's transaction"
    } else if !operation.after.is_empty() {
        "an @on_success method takes its answer"
    } else if operation.session.is_some() || operation.streams {
        "a session or a stream"
    } else {
        return None;
    })
}

pub(crate) const NOT_INPUTS: &str =
    "a parameter is not an input of the database as it is (a whole Caller, a provider, its type or default)";

pub(crate) const CAUGHT: &str = "an @on_error method takes an error that a check of its @db function raises";

/// Whether an `@on_error` method of the route takes one of these error classes,
/// so Python has to raise it. `Exception` leaves a `VectorError`.
pub(crate) fn caught(py: Python<'_>, taken: &[Py<PyAny>], classes: &Bound<'_, PyAny>) -> PyResult<bool> {
    let exception = py.get_type::<pyo3::exceptions::PyException>();
    for class in classes.try_iter()? {
        for above in class?.cast::<PyType>()?.mro() {
            if above.is(&exception) {
                break;
            }
            if taken.iter().any(|one| one.is(&above)) {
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
    let (Some(function), Some(unit)) =
        (handler.getattr_opt("__func__")?, handler.getattr_opt("__self__")?)
    else {
        return Ok(None);
    };
    let mut objects = Objects { contract: false };
    let Ok(end) = forward::follow(&mut objects, unit, function)? else {
        return Ok(None);
    };
    let function = end.function;
    let mark = function.getattr(MARK)?.cast_into::<PyTuple>()?;
    let (service, entry): (String, String) =
        (mark.get_item(1)?.extract()?, mark.get_item(2)?.extract()?);
    let (number, needs_tenant) = (mark.get_item(3)?.extract()?, mark.get_item(4)?.extract()?);
    // An older mark has five items and counts as not writing.
    let writes = mark.len() > 5 && mark.get_item(5)?.is_truthy()?;
    let reads = matches!(operation.method.as_str(), "GET" | "QUERY") && !operation.live();
    let replica = mark.len() > 7 && mark.get_item(7)?.extract::<bool>()?;
    if replica && writes {
        stop!("{} writes through @db(replica=True). Remove replica=True from the write.", operation.name);
    }
    if end.order.is_some() {
        // Python refuses these at the request, as it did before the route could
        // be followed: they do not stop the start.
        let behind = Behind {
            writes,
            tenant: needs_tenant,
            reads,
            public: operation.public,
            contract: objects.contract,
        };
        if behind.python().is_some() {
            return Ok(None);
        }
    } else if writes && reads {
        stop!(
            "{} is a query, but its @db function writes. Make the route a @command, or remove \
             the write.",
            operation.name
        );
    } else if needs_tenant && operation.public {
        stop!(
            "{} is public, so it has no tenant, but it uses a model that belongs to a tenant. \
             Remove public=True, or use a model without tenant.",
            operation.name
        );
    }
    if !operation.caught.is_empty() {
        let plan = function.getattr("__vector_declared__")?.getattr("plan")?;
        let lower = function.py().import("vector2.db.lower")?;
        let checks = lower.call_method1("own_checks", (plan,))?;
        if caught(tools.py, &operation.caught, &checks)? {
            return Ok(None);
        }
    }
    let followed = end.order.is_some();
    let found = inputs(tools, operation)?;
    let Some(inputs) = found.and_then(|inputs| forward::arranged(inputs, end.order)) else {
        return Ok(None);
    };
    // A write in a database with audited models sends the caller too.
    let audited = mark.len() > 6 && mark.get_item(6)?.is_truthy()?;
    let lock = match &operation.lock {
        // Only a plan of a database can hold a lock; Python runs the rest.
        Some(_) if service != "db.run/1" => return Ok(None),
        Some(name) => Some(Box::<str>::from(name.bind(tools.py).to_str()?)),
        None => None,
    };
    // Its own `@db` function is never run, with or without a debugger.
    if followed && debug::through(&operation.name) {
        return Ok(None);
    }
    let set = modules::current()?;
    let target = if lock.is_some() { "db.run_locked/1" } else { service.as_str() };
    Ok(Some(Direct {
        service: modules::target(&set, target, &entry)?,
        set: Arc::downgrade(&set),
        number,
        needs_tenant,
        inputs,
        renames: operation.answer_names.pairs.clone().into(),
        sent: writes.then(|| named::sent(tools.py, operation).into()),
        // A module step may have written before this operation runs.
        replica: replica && reads && operation.door.is_none() && service == "db.run/1" && lock.is_none(),
        lock,
        rules: sets
            .map(|sets| sets.extract::<Vec<i64>>())
            .transpose()?
            .or_else(|| audited.then(Vec::new))
            .map(Vec::into_boxed_slice),
    }))
}

/// The objects that the app has made: what a test put in place of one counts.
struct Objects {
    /// A step went through a contract.
    contract: bool,
}

impl<'py> Owners<'py> for Objects {
    type Owner = Bound<'py, PyAny>;

    fn part(&mut self, owner: &Self::Owner, attribute: &str) -> Step<Self::Owner> {
        let forward = owner.py().import("vector2._forward")?;
        let found = forward.call_method1("part", (owner, attribute))?;
        match found.cast::<PyTuple>() {
            Ok(one) => Ok(Ok(one.get_item(0)?)),
            Err(_) => Ok(Err(forward::text(found)?)),
        }
    }

    fn method(&mut self, owner: Self::Owner, name: &str) -> Step<(Self::Owner, Bound<'py, PyAny>)> {
        // A contract: its method holds the one of the service.
        if let Some(method) = behind(&owner, name)? {
            self.contract = true;
            return method.map_or_else(
                |why| Ok(Err(why.to_owned())),
                |target| {
                    Ok(match (target.getattr_opt("__self__")?, target.getattr_opt("__func__")?) {
                        (Some(service), Some(function)) => Ok((service, function)),
                        _ => Err(format!("the service's {name} is not a plain method")),
                    })
                },
            );
        }
        let forward = owner.py().import("vector2._forward")?;
        let found = forward.call_method1("method", (&owner, name))?;
        Ok(match found.extract::<String>() {
            Ok(why) => Err(why),
            Err(_) => Ok((owner, found)),
        })
    }

    fn database(&self, function: &Bound<'py, PyAny>) -> PyResult<bool> {
        // `None` marks a class that calls modules, without a direct form
        // (`@job`). A decorator on top copies the attributes: it has to run.
        let Some(mark) = function.getattr_opt(MARK)?.filter(|mark| !mark.is_none()) else {
            return Ok(false);
        };
        Ok(mark.cast_into::<PyTuple>()?.get_item(0)?.is(function))
    }
}

impl Direct {
    fn run<const REPLICA: bool>(&self, call: &Call) -> Reply {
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
        // Empty for most routes: then the bytes of the module go out as they are.
        let renames = (!self.renames.is_empty()).then(|| self.renames.clone());
        let answer = match self.start::<REPLICA>(&set, call, tenant, &keep) {
            Ok(answer) => answer,
            // Only a value that is too long for a cell.
            Err(Misfit) => return Reply::Now(fault("module call not started: a value is too long")),
        };
        let sent = self.sent.clone();
        Reply::Later(Box::pin(async move {
            match answer.await {
                Ok(json) => Response::empty(StatusCode::OK)
                    .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
                    .body(match &renames {
                        Some(names) => rename_keys(&json, names).into(),
                        None => json,
                    }),
                Err(error) => refusal_of(&error, sent.as_deref().unwrap_or_default()),
            }
        }))
    }

    /// Starts the call. The module copies what it keeps, so the cells end here.
    fn start<'a, const REPLICA: bool>(
        &'a self,
        set: &Arc<Set>,
        call: &'a Call,
        tenant: Option<&'a str>,
        keep: &'a Keep<'a>,
    ) -> Result<impl Future<Output = Result<Bytes, CallError>> + Send + 'static + use<REPLICA>, Misfit>
    {
        // With what the roles of the app give, as Python would see the caller. Read
        // only where the user or the rules are sent.
        let wanted = self.rules.is_some()
            || self.inputs.iter().any(|input| matches!(input.place, Place::Caller));
        let who = wanted.then(|| verified(call.identity.clone(), call.access.clone())).flatten();
        // As `caller.user_id` gives it, which is empty for a caller without a user.
        let user_id = who.as_ref().map(|who| keep.text(who.user().to_owned()));
        let mut arguments = Vec::with_capacity(self.inputs.len());
        for input in &self.inputs {
            let (path, query, body) = (&call.path, &call.args, call.data.as_ref());
            arguments.push(input.cell(path, query, body, user_id, keep)?);
        }
        let now = v2_loader::test_now().duration_since(UNIX_EPOCH);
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
        let names;
        let sets;
        let rules;
        let len = match &self.rules {
            Some(found) => {
                let user = who.as_ref().map(Verified::user).filter(|user| !user.is_empty());
                names = who.as_ref().into_iter().flat_map(|who| who.permissions())
                    .map(Cell::text).collect::<Result<Vec<_>, _>>()?;
                sets = found.iter().map(|&number| Cell::int(number)).collect::<Vec<_>>();
                rules = [
                    Cell::list(&sets)?,
                    user.map_or(Ok(Cell::NULL), Cell::text)?,
                    Cell::list(&names)?,
                ];
                cells[7] = Cell::list(&rules)?;
                cells.len()
            }
            None => 6,
        };
        // Internal route and stream calls may follow a write. The engine
        // increments depth for both before dispatching the operation.
        if REPLICA && call.depth == 0 {
            let [plan, tx, tenant, now, args, json, lock, rights] = cells;
            let replica = [plan, tx, tenant, now, args, json, lock, rights, Cell::bool(true)];
            return Ok(set.call_bytes(self.service, &Cell::list(&replica)?));
        }
        if let Some(name) = &self.lock {
            let mut named = [Cell::NULL; 9];
            named[0] = Cell::text(name)?;
            named[1..=len].copy_from_slice(&cells[..len]);
            return Ok(set.call_bytes(self.service, &Cell::list(&named[..=len])?));
        }
        Ok(set.call_bytes(self.service, &Cell::list(&cells[..len])?))
    }
}

/// A 500 of a route without Python. The log line and the answer have one id.
fn fault(said: &str) -> Response {
    let (id, response) = fault_response();
    v2_loader::write_log(v2_abi::level::ERROR, &format!("{said}, request {id}"));
    response
}

/// The operation behind a direct route.
pub(super) fn operation(direct: Direct) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    let run = if direct.replica { Direct::run::<true> } else { Direct::run::<false> };
    move |call, _| run(&direct, &call)
}

/// The answer that Python would give for the same error. See `bridge::answers`.
pub(crate) fn refusal(error: &CallError) -> Response {
    refusal_of(error, &[])
}

/// [`refusal`] of a route that knows the names of its inputs.
fn refusal_of(error: &CallError, sent: &[named::Sent]) -> Response {
    if error.kind != Kind::Refused {
        return fault(&format!("module call failed: {error}"));
    }
    // An error class of the app: `409:E_OUT_OF_STOCK:shop.OutOfStock`, checked
    // at the start.
    let own = error.code.split_once(':').and_then(|(status, rest)| {
        let code = rest.split(':').next()?;
        Some((StatusCode::from_bytes(status.as_bytes()).ok()?, code))
    });
    if let Some((status, code)) = own {
        return error_response(status, code, &error.message, &[]);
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
        _ => (StatusCode::UNPROCESSABLE_ENTITY, "E_VALIDATION"),
    };
    error_response(status, code, &error.message, &named::problems(sent, &error.fields))
}
