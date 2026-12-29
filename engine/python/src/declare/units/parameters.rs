//! The parameters of a handler: where each argument comes from.

use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::PyDict;
use v2_inject::NodeId;
use v2_router::Param;
use v2_schema::{Named, Slot, Type};

use crate::errors::stop;
use super::{Handler, Source, Wiring};
use super::single::{named, single, unique};
use super::super::session::SessionShape;
use super::super::shape::Shape;
use super::super::tools::Parameter;

/// What the parameters gave, in their order.
#[derive(Default)]
pub(super) struct Inputs<'py> {
    pub(super) path_params: Vec<Option<Param>>,
    pub(super) query_params: Vec<Param>,
    pub(super) body: Option<Type>,
    pub(super) sources: Vec<Source>,
    pub(super) asked: Vec<NodeId>,
    pub(super) params: Vec<Named>,
    /// For the rules: the name, type and place of the ids, and of the body.
    pub(super) ids: Vec<(String, Bound<'py, PyAny>, usize)>,
    pub(super) taken_body: Option<(Bound<'py, PyAny>, usize)>,
    pub(super) session: Option<Arc<SessionShape>>,
}

impl<'py> Handler<'_, 'py> {
    /// Reads every parameter after `self`, then checks them together.
    pub(super) fn parameters(
        &self,
        graph: &mut Wiring<'_, '_, 'py>,
        hints: &Bound<'py, PyDict>,
        path: &str,
        names: &[String],
    ) -> PyResult<Inputs<'py>> {
        let (tools, function, place, mark) = (self.tools, &self.function, &self.place, &self.mark);
        let mut into = Inputs { path_params: vec![None; names.len()], ..Inputs::default() };
        for parameter in tools.parameters(function)?.into_iter().skip(1) {
            let here = format!("{place}({})", parameter.name);
            if parameter.kind != Parameter::PLAIN {
                stop!("{here}: use plain parameters, without *, ** or /");
            }
            let Some(hint) = hints.get_item(&parameter.name)? else {
                stop!("{here} needs a type, such as {}: int", parameter.name);
            };
            if self.special(graph, &parameter, &hint, &here, names, &mut into)?
                || self.form(&hint, &here, &mut into)?
            {
                continue;
            }
            self.value(&parameter, hint, &here, names, &mut into)?;
        }
        if mark.session && into.session.is_none() {
            stop!("{place}: a @session takes `session: Session[In, Out]`. Add it.");
        }
        unique(&into.params, &into.query_params, place)?;
        for (at, name) in names.iter().enumerate() {
            if names[..at].contains(name) {
                stop!("{place}: {path} uses the same name twice");
            }
            if into.path_params[at].is_none() {
                stop!("{place}: {path} has {{{name}}}, but no such parameter");
            }
        }
        Ok(into)
    }

    /// A value of the request: of the path, the query, a header, a cookie or the body.
    fn value(
        &self,
        parameter: &Parameter<'py>,
        hint: Bound<'py, PyAny>,
        here: &str,
        names: &[String],
        into: &mut Inputs<'py>,
    ) -> PyResult<()> {
        let tools = self.tools;
        let at = names.iter().position(|name| *name == parameter.name);
        if let Some(marked) = tools.placed(&hint, here)? {
            if at.is_some() {
                stop!("{here} is part of the path, so it takes no Header(), Cookie() or Query()");
            }
            let placed = tools.edge(|| super::super::placed::compile(tools, parameter, &hint, marked, here))?;
            into.params.extend(placed.params);
            into.sources.push(Source::Query(into.query_params.len(), placed.argument));
            into.query_params.push(placed.param);
            return Ok(());
        }
        let shape = tools.edge(|| tools.shape(&hint, here))?;
        if shape.is_body() && at.is_none() {
            return self.body(parameter, hint, here, shape, into);
        }
        let outside = match at {
            Some(_) => parameter.name.clone(),
            None => tools.edge(|| tools.outside(&parameter.name, Some(&hint), here))?,
        };
        let (param, argument) = single(parameter, &outside, shape, here)?;
        match at {
            Some(_) if argument.default.is_some() => {
                stop!("{here} is part of the path and cannot have a default")
            }
            Some(at) => {
                into.params.push(named(&parameter.name, Slot::Path(at), param.ty().clone(), true));
                into.path_params[at] = Some(param);
                into.ids.push((parameter.name.clone(), hint.clone(), into.sources.len()));
                into.sources.push(Source::Path(at, argument));
            }
            None => {
                let required = argument.default.is_none();
                into.params.push(named(&outside, Slot::Query, param.ty().clone(), required));
                into.sources.push(Source::Query(into.query_params.len(), argument));
                into.query_params.push(param);
            }
        }
        Ok(())
    }

    fn body(
        &self,
        parameter: &Parameter<'py>,
        hint: Bound<'py, PyAny>,
        here: &str,
        shape: Shape,
        into: &mut Inputs<'py>,
    ) -> PyResult<()> {
        let (streams, mark) = (self.mark.streams, &self.mark);
        if mark.session {
            stop!("{here}: a session has no body. Take it as a message of the Session.");
        }
        if streams {
            stop!(
                "{here} comes from the request body, but a stream has none. Use @query or \
                 @command."
            );
        }
        if into.body.is_some() || into.sources.iter().any(|one| matches!(one, Source::Form(_))) {
            stop!("{here}: there is only one body. Put both parts into one dataclass.");
        }
        if shape.nullable || parameter.default.is_some() {
            stop!(
                "{here} is the body. It is always required, so it needs no default. For a \
                 list or filters in the query, write Annotated[..., Query()]."
            );
        }
        let (ty, builder) = shape.checked();
        into.params.push(named(&parameter.name, Slot::Body, ty.clone(), true));
        into.body = Some(ty);
        into.taken_body = Some((hint.clone(), into.sources.len()));
        into.sources.push(match builder.has_checks() {
            true => Source::CheckedBody(builder),
            false => Source::Body(builder),
        });
        Ok(())
    }
}
