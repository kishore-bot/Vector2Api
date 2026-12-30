//! Compiles the methods of a unit into operations: what the network thread
//! checks, and where each argument of the handler comes from.

mod access;
mod answer;
mod collect;
mod graph;
mod kinds;
mod operation;
mod parameters;
mod path;
mod single;
mod words;

use http::Method;
use pyo3::prelude::*;
use v2_inject::Request;

use crate::errors::stop;
use super::access::Access;
use super::describe;
use super::guards::Chain;
use super::marks::{OperationMark, UnitMark};
use super::tools::{Tools, type_name};
use super::version::Versioned;

pub(crate) use collect::compile;
pub(in crate::declare) use graph::{Wiring, raise, refuse_provided};
pub(crate) use operation::{Chained, Draft, Gated, Operation, Rules, Source};

use answer::Answered;
use path::placeholders;

/// One method that has a mark, with what its unit and its app say.
struct Handler<'a, 'py> {
    tools: &'a Tools<'py>,
    class: &'a Bound<'py, PyAny>,
    unit: &'a UnitMark<'py>,
    version: Option<&'a Versioned>,
    number: usize,
    /// The feature of the unit.
    feature: Option<u32>,
    name: String,
    place: String,
    function: Bound<'py, PyAny>,
    mark: OperationMark<'py>,
    describe: bool,
    access: &'a Access<'py>,
    chain: &'a Chain<'py>,
    wrapper: Option<&'a Bound<'py, PyAny>>,
}

impl<'py> Handler<'_, 'py> {
    fn compile(self, graph: &mut Wiring<'_, '_, 'py>) -> PyResult<Draft> {
        let Self {
            tools,
            class,
            unit,
            place,
            function,
            mark,
            ..
        } = &self;
        let streams = mark.streams;
        self.check_function()?;
        self.check_mark()?;
        let said = self.access.route(place, mark.public, mark.allow.as_ref())?;
        if unit.max_inflight.is_some_and(|most| most < 1) {
            stop!("max_inflight of {} must be 1 or more", type_name(class));
        }
        let path = self.path()?;
        if !v2_runtime::valid_path(&path) {
            stop!("{place}: the path '{path}' is not valid. A {{name}} fills a whole part of it.");
        }
        let names = placeholders(&path);
        let hints = tools.hints(function, place)?;
        let returned = self.returned(graph, &hints)?;
        let (passes, out) = (returned.passes, returned.out);

        let mut inputs = self.parameters(graph, &hints, &path, &names)?;
        // A read with a body is served with QUERY (RFC 10008). It stays a read.
        let method = match &*mark.method {
            "GET" if inputs.body.is_some() => Method::QUERY,
            method => Method::from_bytes(method.as_bytes()).expect("checked"),
        };
        self.check_shared(&said, &inputs.sources, &method)?;
        let rules = match &said.permission {
            Some(permission) => {
                let body = inputs.taken_body.take();
                self.rules(graph, permission, &path, &inputs.ids, body, &mut inputs.asked)?
            }
            None => None,
        };
        let hooks = self.chained(graph, &mut inputs.asked)?;
        let door = self.door()?;
        if door.is_some() && inputs.sources.iter().any(|one| matches!(one, Source::CookieSession(..))) {
            stop!(
                "{place}: a step of a module around the route may keep its answer and give it again, so the \
                 route takes no CookieSession"
            );
        }
        if let (Some(door), Some(out)) = (&door, &out)
            && (out.file || out.download)
        {
            stop!(
                "{place}: a step of the module {} around the route has to read the whole answer, and a File or a \
                 Download goes out in pieces: it would run and then answer 500. Give back a link to the file, such \
                 as one of Storage, or bytes with -> Annotated[bytes, Media(...)].",
                door.module
            );
        }
        let form = inputs.sources.iter().find_map(|one| match one {
            Source::Form(form) => Some(form.clone()),
            _ => None,
        });
        let lock = self.check_words(&said, form.is_some(), door.as_ref())?;
        let Answered { answers, promise, sent_names, answer_names } =
            self.answered(&names, &hints, out.as_deref(), form.as_deref())?;
        let parameters::Inputs { path_params, query_params, body, sources, asked, params, session, .. } =
            inputs;
        Ok(Draft {
            operation: Operation {
                name: place.clone(),
                method,
                path,
                public: mark.public,
                allow: said.permission,
                fresh: self.fresh()?,
                essential: mark.essential,
                streams,
                passes,
                is_async: tools.is_coroutine(function)?,
                etag: mark.etag,
                client: sources
                    .iter()
                    .any(|source| matches!(source, Source::Client)),
                version: self.version.and_then(|version| version.dates.clone()),
                rate: self.rate()?,
                adaptive: self.adaptive()?,
                unit: self.number,
                function: self.name.clone(),
                gate: unit.max_inflight.map(|most| most as usize),
                path_params: path_params.into_iter().flatten().collect(),
                query_params,
                body,
                sources,
                params,
                page: match self.describe {
                    true => describe::page(tools, unit, class, function, place)?,
                    false => Default::default(),
                },
                about: match self.describe {
                    true => describe::about(tools.py, function)?,
                    false => String::new(),
                },
                output: match streams {
                    _ if !self.describe || mark.session => None,
                    true => tools.edge(|| describe::item(tools, &hints, place)),
                    false => tools.edge(|| describe::output(tools, &hints, place)),
                },
                sent_names,
                answer_names,
                needs: Request::default(),
                rules,
                hooks,
                share: mark.share,
                once: mark.once,
                lock,
                session,
                door,
                answers,
                promise,
                out,
                unnamed: None,
                caught: Vec::new(),
                after: Vec::new(),
            },
            asked,
        })
    }
}
