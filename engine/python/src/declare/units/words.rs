//! The words of `@query` and `@command`, and which of them do not go together.

use std::time::Duration;

use http::Method;
use pyo3::prelude::*;
use pyo3::types::PyString;
use v2_security::{AdaptiveLimit, RouteRate};

use crate::errors::stop;
use crate::flows::passed_type;
use super::{Gated, Handler, Source};
use super::super::access::Said;

const COMMANDS: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];

impl<'py> Handler<'_, 'py> {
    pub(super) fn check_function(&self) -> PyResult<()> {
        let (tools, function, place) = (self.tools, &self.function, &self.place);
        if !tools.is_function(function)? {
            stop!("{place}: @query, @command, @stream or @session must be the top decorator of a method");
        }
        if tools.is_generator(function)? {
            stop!("{place}: a handler cannot yield. Use @stream and async def.");
        }
        let yields = tools.is_async_generator(function)?;
        if self.mark.session && (yields || !tools.is_coroutine(function)?) {
            stop!("{place}: a @session is an `async def` without yield. Send with the session.");
        }
        if yields && !self.mark.streams {
            stop!("{place}: a handler returns one value, it cannot yield. Use @stream.");
        }
        if self.mark.streams && !yields && !self.returns_flow()? {
            stop!(
                "{place}: a @stream is an `async def` with `yield`, or a method that returns \
                 Flow[T]"
            );
        }
        Ok(())
    }

    pub(super) fn returns_flow(&self) -> PyResult<bool> {
        let hints = self.tools.hints(&self.function, &self.place)?;
        Ok(match hints.get_item("return")? {
            Some(hint) => passed_type(self.tools, &hint)?.is_some(),
            None => false,
        })
    }

    pub(super) fn check_mark(&self) -> PyResult<()> {
        let (mark, place) = (&self.mark, &self.place);
        if mark.method != "GET" && !COMMANDS.contains(&&*mark.method) {
            stop!(
                "{place}: a command uses one of {}, not '{}'",
                COMMANDS.join(", "),
                mark.method
            );
        }
        Ok(())
    }

    /// `share=True` gives one answer to many, and `etag=True` needs a GET.
    pub(super) fn check_shared(&self, said: &Said, sources: &[Source], method: &Method) -> PyResult<()> {
        let (place, mark) = (&self.place, &self.mark);
        if mark.share {
            let client = sources.iter().any(|source| matches!(source, Source::Client));
            let asked_again = said.permission.as_ref().map(|name| self.access.fresh(name)).transpose()?;
            if client
                || asked_again == Some(true)
                || self.asks_rules(said.permission.as_deref())?
            {
                stop!(
                    "{place}: share=True gives one answer to many requests, so it cannot have a \
                     rule with allow or take the ClientAddress. Remove share=True."
                );
            }
            if !self.chain.is_empty() {
                stop!(
                    "{place}: share=True computes once for many requests, so its guards and \
                     arounds would run for one of them only. Remove share=True, or the guards= \
                     and around= of App, of the feature and of the unit."
                );
            }
        }
        if mark.etag && method != Method::GET {
            stop!("{place}: etag=True needs a GET route, and this one is {method}");
        }
        Ok(())
    }

    /// The words that a step of a module, a form, `once=` and `lock=` do not go with.
    pub(super) fn check_words(&self, said: &Said, form: bool, door: Option<&Gated>) -> PyResult<Option<Py<PyString>>> {
        let (place, mark) = (&self.place, &self.mark);
        let (streams, raw) = (mark.streams, mark.raw);
        if let (true, Some(door)) = (form, door) {
            stop!("{place}: a route with a step of the module {} cannot take a form.", door.module);
        }
        if mark.once && (mark.public || door.is_some() || streams || mark.session) {
            stop!(
                "{place}: once=True keeps one key for each caller, inside the transaction of a command. \
                 A public route has no caller to own the key, and a step of a module around the \
                 route (such as @paid) or a stream is not inside that transaction. Remove once=True."
            );
        }
        if let (true, Some(door)) = (raw, door) {
            stop!("{place}: a route with a step of the module {} cannot be @raw.", door.module);
        }
        self.check_door_rows(door, said.permission.as_deref())?;
        let command = mark.method != "GET" && !streams && !mark.session;
        let lock = super::super::lock::of(&mark.lock, self.unit.lock.as_ref(), command, place)?;
        Ok(lock)
    }

    pub(super) fn rate(&self) -> PyResult<Option<RouteRate>> {
        let Some(rate) = &self.mark.rate else {
            return Ok(None);
        };
        let read = || {
            let seconds = match &*rate.getattr("per").ok()?.extract::<String>().ok()? {
                "second" => 1,
                "minute" => 60,
                "hour" => 3600,
                _ => return None,
            };
            RouteRate::new(rate.getattr("requests").ok()?.extract().ok()?, seconds)
        };
        match read() {
            Some(rate) => Ok(Some(rate)),
            None => stop!(
                "{}: rate needs a Rate with 1 or more requests per 'second', 'minute' or 'hour'",
                self.place
            ),
        }
    }

    pub(super) fn adaptive(&self) -> PyResult<Option<AdaptiveLimit>> {
        let Some(limit) = &self.mark.adaptive else {
            return Ok(None);
        };
        let read = || {
            let target: u32 = limit.getattr("target_ms").ok()?.extract().ok()?;
            AdaptiveLimit::new(
                limit.getattr("minimum").ok()?.extract().ok()?,
                limit.getattr("maximum").ok()?.extract().ok()?,
                Duration::from_millis(target.into()),
            )
        };
        match read() {
            Some(limit) => Ok(Some(limit)),
            None => stop!(
                "{}: adaptive needs an AdaptiveLimit with 1 <= minimum <= maximum <= 65535 and a \
                 target_ms of 1 or more",
                self.place
            ),
        }
    }
}
