//! The parameters that are not a value of the request: the session, what is
//! injected, the caller, the request and the form.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_inject::From;

use crate::errors::stop;
use crate::values::{Caller, ClientAddress, LastEventId, is_class};
use super::{Handler, Source, Wiring, raise, refuse_provided};
use super::graph::language_type;
use super::parameters::Inputs;
use super::super::tools::{Parameter, module_of};

impl<'py> Handler<'_, 'py> {
    /// True when the parameter is one of these and is taken.
    pub(super) fn special(
        &self,
        graph: &mut Wiring<'_, '_, 'py>,
        parameter: &Parameter<'py>,
        hint: &Bound<'py, PyAny>,
        here: &str,
        names: &[String],
        into: &mut Inputs<'py>,
    ) -> PyResult<bool> {
        let (tools, class, place, mark) = (self.tools, self.class, &self.place, &self.mark);
        let raw = mark.raw;
        // `type Who = Caller` is a Caller too, never a value that a client sends.
        let hint = &tools.opened(hint)?;
        if tools.is_session(hint)? {
            if !mark.session {
                stop!("{here}: only a @session takes a Session. Mark the method @session.");
            }
            if into.session.is_some() {
                stop!("{here}: there is one session. Remove the second Session.");
            }
            // Messages of a session keep the Python names.
            into.session = Some(Arc::new(tools.session_shape(hint, here)?));
            into.sources.push(Source::Session);
            return Ok(true);
        }
        if super::super::cookie_session::is_cookie_session(tools, hint)? {
            self.cookie(parameter, hint, here, into)?;
            return Ok(true);
        }
        if let Some(wanted) = tools.injected(hint)? {
            let mut want = graph.world().want(&parameter.name, &wanted, here)?;
            want.optional = parameter.default.is_some();
            let node = graph.ask(&want, here, &module_of(class), self.feature);
            into.asked.push(node.map_err(|error| raise(graph, error))?);
            into.sources.push(Source::Injected(From::Caller));
            return Ok(true);
        }
        refuse_provided(tools, graph, hint, &parameter.name, here)?;
        if super::super::raw::is_request(hint)? {
            if !raw {
                stop!("{here}: only a @raw route takes the Request. Mark the method @raw, or take typed values.");
            }
            if into.sources.iter().any(|one| matches!(one, Source::Request)) {
                stop!("{here}: there is one request. Remove the second Request.");
            }
            into.sources.push(Source::Request);
            return Ok(true);
        }
        if is_class::<Caller>(hint) {
            if mark.public {
                stop!("{here}: a public handler has no caller");
            }
            into.sources.push(Source::Caller);
            return Ok(true);
        }
        if is_class::<LastEventId>(hint) {
            into.sources.push(Source::LastEventId);
            return Ok(true);
        }
        if is_class::<ClientAddress>(hint) {
            into.sources.push(Source::Client);
            return Ok(true);
        }
        if language_type(hint)? {
            if raw {
                stop!("{here}: a @raw route takes no Language. Read Accept-Language from the Request.");
            }
            if mark.share {
                stop!("{place}: a Language can differ between requests. Remove share=True.");
            }
            if mark.once {
                stop!("{place}: once=True can replay an answer in another language. Remove once=True.");
            }
            into.sources.push(Source::Language(hint.clone().unbind()));
            return Ok(true);
        }
        if raw && !names.contains(&parameter.name) && !is_class::<LastEventId>(hint) {
            stop!(
                "{here}: a @raw route takes the Request, the Caller, the values of its path and what is \
                 injected. Read the query, the headers and the body from the Request."
            );
        }
        Ok(false)
    }

    /// A `CookieSession[T]` parameter.
    fn cookie(
        &self,
        parameter: &Parameter<'py>,
        hint: &Bound<'py, PyAny>,
        here: &str,
        into: &mut Inputs<'py>,
    ) -> PyResult<()> {
        let mark = &self.mark;
        if mark.session || mark.streams {
            stop!("{here}: a @stream and a @session have no answer that could set a cookie. Use @command.");
        }
        if mark.once {
            stop!("{here}: once=True keeps the answer, and a repeat would send an old session again. Remove once=True.");
        }
        if mark.share || mark.etag {
            stop!("{here}: an answer with a CookieSession is of one browser. Remove share=True and etag=True.");
        }
        if parameter.default.is_some() {
            stop!("{here}: a CookieSession takes no default. Read its .data, which is None without a session.");
        }
        let shape = self.tools.cookie_shape(hint, here)?;
        let mut at = 0;
        for source in &into.sources {
            if let Source::CookieSession(_, one) = source {
                if one.name == shape.name {
                    stop!("{here}: take one CookieSession of each class");
                }
                at += 1;
            }
        }
        into.sources.push(Source::CookieSession(at, shape));
        Ok(())
    }

    /// True when the parameter is a form class.
    pub(super) fn form(&self, hint: &Bound<'py, PyAny>, here: &str, into: &mut Inputs<'py>) -> PyResult<bool> {
        let (tools, mark) = (self.tools, &self.mark);
        let streams = mark.streams;
        if let Some(form) = tools.edge(|| super::super::form_in::read(tools, hint, here))? {
            if mark.session || streams || mark.share || mark.once {
                stop!("{here} is a form, which goes with a @command without once= and share= only.");
            }
            if mark.method == "GET" {
                stop!("{here} is a form, which is sent with a @command, not a @query.");
            }
            if into.body.is_some() || into.sources.iter().any(|one| matches!(one, Source::Form(_))) {
                stop!("{here}: there is only one body. Put both parts into one form class.");
            }
            into.sources.push(Source::Form(Arc::new(form)));
            return Ok(true);
        }
        Ok(false)
    }
}
