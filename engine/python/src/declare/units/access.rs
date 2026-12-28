//! Who may enter a route: its rules, guards, arounds, door and `fresh=`.

use pyo3::prelude::*;
use pyo3::types::{PyList, PyTuple};
use v2_inject::{From, NodeId};
use v2_loader::Owned;

use crate::errors::stop;
use super::{Chained, Gated, Handler, Rules, Wiring, raise};
use super::super::marks::DOOR;
use super::super::tools::{module_of, type_name};
use super::super::work_mark::read_mark;

impl<'py> Handler<'_, 'py> {
    pub(super) fn asks_rules(&self, permission: Option<&str>) -> PyResult<bool> {
        Ok(match permission {
            Some(name) => !self.access.rules_of(name)?.is_empty(),
            None => false,
        })
    }

    /// An `allow=` of a step, such as `@paid`, is checked by its module. It gives the
    /// route no rows of `only`, so it must be the one of the route.
    pub(super) fn check_door_rows(&self, door: Option<&Gated>, route: Option<&str>) -> PyResult<()> {
        let Some(door) = door else { return Ok(()) };
        for (name, value) in &door.options {
            if let ("allow", Owned::Text(permission)) = (name.as_str(), value)
                && route != Some(permission.as_str())
                && self.access.filters(permission)?
            {
                stop!(
                    "{}: {permission:?} has a rule with only, which counts only for allow= of the route. \
                     Put allow= with it on @query or @command too.",
                    self.place
                );
            }
        }
        Ok(())
    }

    /// The mark of a module with a step around the handler.
    pub(super) fn door(&self) -> PyResult<Option<Gated>> {
        let plain = self.function.getattr_opt("__func__")?;
        let plain = plain.as_ref().unwrap_or(&self.function);
        let Some(mark) = plain.getattr_opt(DOOR)? else { return Ok(None) };
        let (module, options) = read_mark(self.tools, &mark, &self.place, DOOR)?;
        if self.mark.streams || self.mark.session || self.mark.etag {
            stop!(
                "{}: a route with a step of the module {module} cannot be a stream or a session or \
                 have etag=True. Remove one of them.",
                self.place
            );
        }
        let plain = |value: &Owned| {
            matches!(value, Owned::Null | Owned::Bool(_) | Owned::Int(_) | Owned::Text(_))
        };
        if options.iter().any(|(_, value)| !plain(value)) {
            stop!("{}: an option of {module} around a route is None, a bool, int or str", self.place);
        }
        Ok(Some(Gated { module, options }))
    }

    /// The rules of the permission: their objects are asked of the graph, and
    /// Python works out once what each one needs.
    pub(super) fn rules(
        &self,
        graph: &mut Wiring<'_, '_, 'py>,
        permission: &str,
        // The whole path of the route: it says which model `{id}` is about.
        address: &str,
        ids: &[(String, Bound<'py, PyAny>, usize)],
        body: Option<(Bound<'py, PyAny>, usize)>,
        asked: &mut Vec<NodeId>,
    ) -> PyResult<Option<Rules>> {
        let rules = self.access.rules_of(permission)?;
        let fresh = self.access.fresh(permission)?;
        if rules.is_empty() && !fresh {
            return Ok(None);
        }
        let py = self.tools.py;
        for class in &rules {
            let name = type_name(class);
            let want = graph.world().want(&name, class, &self.place)?;
            let node = graph.ask(&want, &self.place, &module_of(self.class), self.feature);
            asked.push(node.map_err(|error| raise(graph, error))?);
        }
        let given = ids.iter().map(|(name, hint, _)| (name, hint));
        let given = PyList::new(py, given.collect::<Vec<_>>())?;
        let count = rules.len();
        let classes = PyTuple::new(py, rules)?;
        let planned = py.import("vector2.roles._plan")?.call_method1(
            "route",
            (
                &self.place,
                permission,
                classes,
                given,
                body.as_ref().map(|(hint, _)| hint),
                address,
                fresh,
            ),
        )?;
        let (spec, keys): (Py<PyAny>, Vec<usize>) = planned.extract()?;
        let keys = keys.iter().map(|&at| ids[at].2).collect();
        let check = py.import("vector2.roles._guard")?.getattr("check")?;
        Ok(Some(Rules {
            spec,
            check: check.unbind(),
            keys,
            body: body.map(|(_, at)| at),
            rules: vec![From::Caller; count],
            fresh,
        }))
    }

    /// Asks the graph for the objects of the guards and arounds. `Draft::finish`
    /// says where each one comes from.
    pub(super) fn chained(
        &self,
        graph: &mut Wiring<'_, '_, 'py>,
        asked: &mut Vec<NodeId>,
    ) -> PyResult<Option<Chained>> {
        if self.chain.is_empty() {
            return Ok(None);
        }
        for class in self.chain.guards.iter().chain(&self.chain.arounds) {
            let name = type_name(class);
            let want = graph.world().want(&name, class, &self.place)?;
            let node = graph.ask(&want, &self.place, &module_of(self.class), self.feature);
            asked.push(node.map_err(|error| raise(graph, error))?);
        }
        Ok(Some(Chained {
            guards: vec![From::Caller; self.chain.guards.len()],
            arounds: vec![From::Caller; self.chain.arounds.len()],
        }))
    }


    pub(super) fn fresh(&self) -> PyResult<Option<u32>> {
        let (mark, place) = (&self.mark, &self.place);
        let Some(text) = &mark.fresh else { return Ok(None) };
        if mark.public {
            stop!("{place}: use either public=True or fresh, because a login needs a caller");
        }
        match v2_config::login_age(text) {
            Some(seconds) => Ok(Some(seconds)),
            None => stop!("{place}: fresh is a time such as \"5m\" or \"1h\" (s, m, h or d, at most 30d)"),
        }
    }
}
