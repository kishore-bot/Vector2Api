//! What one method becomes: the operation, and the places of what it needs.

use std::sync::Arc;

use http::Method;
use pyo3::prelude::*;
use v2_inject::{From, NodeId, Plan, Request};
use v2_loader::Owned;
use v2_router::Param;
use v2_runtime::Version;
use v2_schema::{Named, Type};
use v2_security::{AdaptiveLimit, RouteRate};

use crate::bridge::promise::Promise;
use crate::errors::stop;
use super::super::answers::Answers;
use super::super::argument::Argument;
use super::super::build::Builder;
use super::super::cookie_session::CookieShape;
use super::super::form_in::FormBody;
use super::super::naming::Renames;
use super::super::out::Out;
use super::super::session::SessionShape;

/// Where an argument of a handler comes from.
pub(crate) enum Source {
    Caller,
    Client,
    /// The `Last-Event-ID` header.
    LastEventId,
    /// The optional languages module supplies the negotiated tag.
    Language(Py<PyAny>),
    Path(usize, Argument),
    Query(usize, Argument),
    Body(Builder),
    /// A body that holds a class with `__post_init__`.
    CheckedBody(Builder),
    /// The `Session` of a `@session`.
    Session,
    Injected(From),
    /// The object of a form class.
    Form(Arc<FormBody>),
    /// The `Request` of a `@raw` route.
    Request,
    /// A `CookieSession`, and its place among those of the route.
    CookieSession(usize, Arc<CookieShape>),
}

/// One handler, ready to be served.
pub(crate) struct Operation {
    /// `Orders.get`
    pub name: String,
    pub method: Method,
    pub path: String,
    pub public: bool,
    pub allow: Option<String>,
    /// `fresh=`, in seconds.
    pub fresh: Option<u32>,
    pub essential: bool,
    pub streams: bool,
    /// A `@stream` that returns a `Flow` instead of yielding.
    pub passes: bool,
    pub is_async: bool,
    pub etag: bool,
    pub client: bool,
    /// Set for a dated version of `@versioned`.
    pub version: Option<Version>,
    pub rate: Option<RouteRate>,
    pub adaptive: Option<AdaptiveLimit>,
    /// The number of the unit, and the name of the method.
    pub unit: usize,
    pub function: String,
    /// How many requests the unit takes at once.
    pub gate: Option<usize>,
    pub path_params: Vec<Param>,
    pub query_params: Vec<Param>,
    pub body: Option<Type>,
    pub sources: Vec<Source>,
    /// What a client sends, by the names of the parameters.
    pub params: Vec<Named>,
    /// The names that are others outside, of what goes in and of the answer.
    pub sent_names: Renames,
    pub answer_names: Renames,
    /// The docstring and the type of the answer. Empty without modules in use.
    pub about: String,
    /// The group on the API page and what is sent to other servers.
    pub page: serde_json::Map<String, serde_json::Value>,
    pub output: Option<Type>,
    /// What is made for each request.
    pub needs: Request,
    /// The rules that are asked before the handler.
    pub rules: Option<Rules>,
    /// `guards=` and `around=`, outermost first.
    pub hooks: Option<Chained>,
    /// `@query(share=True)`.
    pub share: bool,
    /// `@command(once=True)`: a request with an `Idempotency-Key` runs once.
    pub once: bool,
    /// `lock=`: the name of the lock that the transaction of the command holds.
    pub lock: Option<Py<pyo3::types::PyString>>,
    /// Set for a `@session`.
    pub session: Option<Arc<SessionShape>>,
    /// The module with a step before and after the handler, and its options.
    pub door: Option<Gated>,
    /// `success=`, `answer=` and `errors=`; None without any of them.
    pub answers: Option<Arc<Answers>>,
    /// In dev: the own error classes that were raised without being named in
    /// `errors=`, so each is said once. None in other flavors.
    pub unnamed: Option<std::sync::Mutex<Vec<usize>>>,
    /// The error classes that the `@on_error` methods of this route take.
    pub caught: Vec<Py<PyAny>>,
    /// The `@on_success` methods that hear of this route.
    pub after: Vec<usize>,
    /// The type of the answer, or of one item of a stream: only its fields go out.
    pub promise: Option<Arc<Promise>>,
    /// Set when the route may answer something that is not JSON.
    pub out: Option<Arc<Out>>,
}

/// What `__vector_door__` says.
pub(crate) struct Gated {
    pub module: String,
    pub options: Vec<(String, Owned)>,
}

/// The rules of one route, as `vector2.roles._guard` asks them.
pub(crate) struct Rules {
    /// Made once by `vector2.roles._plan`.
    pub spec: Py<PyAny>,
    /// `vector2.roles._guard.check`.
    pub check: Py<PyAny>,
    /// The places in `sources` of the ids that load a row, and of the body.
    pub keys: Vec<usize>,
    pub body: Option<usize>,
    /// The rule objects, in the order of the spec.
    pub rules: Vec<From>,
    /// The permission is asked in the database, so the request needs its asker.
    pub fresh: bool,
}

/// Where the objects of the guards and arounds of one route come from.
pub(crate) struct Chained {
    pub guards: Vec<From>,
    pub arounds: Vec<From>,
}

impl Operation {
    pub fn takes_language(&self) -> bool {
        self.sources.iter().any(|source| matches!(source, Source::Language(_)))
    }

    /// The classes of its `CookieSession` parameters, in their order.
    pub fn cookies(&self) -> impl Iterator<Item = &Arc<CookieShape>> {
        self.sources.iter().filter_map(|source| match source {
            Source::CookieSession(_, shape) => Some(shape),
            _ => None,
        })
    }

    /// A stream or a session: it lasts as long as its client, so it has no
    /// deadline, no answer to share and no transaction around it.
    pub fn live(&self) -> bool {
        self.streams || self.session.is_some()
    }
}

/// An operation whose needs have no place in the plan yet.
pub(crate) struct Draft {
    pub(in crate::declare) operation: Operation,
    pub(super) asked: Vec<NodeId>,
}

impl Draft {
    pub fn finish(self, plan: &Plan) -> PyResult<Operation> {
        let mut operation = self.operation;
        operation.needs = plan.request(&self.asked);
        let mut values = operation.needs.values.iter();
        for source in &mut operation.sources {
            if let Source::Injected(from) = source {
                *from = *values.next().expect("one for each that was asked");
            }
        }
        // Asked after the parameters: the rules, then the guards and arounds.
        let mut fill = |places: &mut Vec<From>| {
            for place in places {
                *place = *values.next().expect("one for each that was asked");
            }
        };
        if let Some(rules) = &mut operation.rules {
            fill(&mut rules.rules);
        }
        if let Some(hooks) = &mut operation.hooks {
            fill(&mut hooks.guards);
            fill(&mut hooks.arounds);
            let once = |from: &From| matches!(from, From::App(_));
            if !hooks.guards.iter().chain(&hooks.arounds).all(once) {
                stop!(
                    "{}: a guard or an around is made once for the app, so it cannot ask for what \
                     is made per request. It gets the caller in its Call.",
                    operation.name
                );
            }
        }
        let steps = &operation.needs.steps;
        let caller = |(_, from): &(String, From)| *from == From::Caller;
        let needs_caller = operation.needs.values.contains(&From::Caller)
            || steps.iter().any(|step| {
                step.arguments.iter().any(caller) || step.attributes.iter().any(caller)
            });
        if needs_caller && operation.public {
            stop!(
                "{}: a public handler has no caller, but a provider needs it",
                operation.name
            );
        }
        Ok(operation)
    }
}
