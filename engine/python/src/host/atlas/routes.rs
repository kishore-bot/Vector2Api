//! The routes of the app: who may enter, what goes in and out, what stands
//! around the handler, and what it reaches.

use pyo3::prelude::*;
use v2_schema::Slot;
use v2_studio_format::{Explain, In, OpenRead, Param, Place, Route, Way};

use super::Made;
use super::events;
use super::nodes::{Graph, place};
use super::schema::schema;
use super::walk::{Reached, Root, Walk};
use crate::declare::{Operation, Source};

/// The unit of an operation: its node.
fn unit_node(made: &Made<'_, '_, '_>, operation: &Operation) -> Option<usize> {
    let (unit, _) = made.units.get(operation.unit)?;
    made.start.iter().position(|step| step.provider.source == unit.source)
}

/// The function of the handler, without its wrappers.
fn function<'py>(class: &Bound<'py, PyAny>, name: &str) -> PyResult<Bound<'py, PyAny>> {
    let member = class.getattr(name)?;
    class.py().import("inspect")?.call_method1("unwrap", (member,))
}

/// Where the handler is written. A handler that a module makes, such as that of
/// `@agent`, is shown at its class.
fn handler_place(made: &Made<'_, '_, '_>, class: &Bound<'_, PyAny>, name: &str) -> Place {
    let own = function(class, name).ok().and_then(|function| place(made, &function));
    own.or_else(|| place(made, class)).unwrap_or_default()
}

/// What each parameter of the handler holds that the graph gives.
fn given(
    class: &Bound<'_, PyAny>,
    operation: &Operation,
    graph: &Graph<'_>,
    request: usize,
) -> PyResult<Vec<(String, usize)>> {
    let function = function(class, &operation.function)?;
    let inspect = class.py().import("inspect")?;
    let parameters = inspect.call_method1("signature", (function,))?.getattr("parameters")?;
    let mut names = Vec::new();
    for name in parameters.try_iter()?.skip(1) {
        names.push(name?.extract::<String>()?);
    }
    let held = names.into_iter().zip(&operation.sources).filter_map(|(name, source)| match source {
        Source::Injected(from) => Some((name, graph.behind(*from, request)?)),
        _ => None,
    });
    Ok(held.collect())
}

/// Records every `@db` function that sees all rows of a model with a rule.
pub(super) fn open_reads(entry: &str, allow: Option<&str>, at: &Place, reached: &Reached, explain: &mut Explain) {
    for (through, db) in &reached.functions {
        for ruled in &db.ruled {
            if allow.is_some_and(|allow| ruled.permissions.iter().any(|one| one == allow)) {
                continue;
            }
            explain.open_reads.push(OpenRead {
                entry: entry.to_owned(),
                model: ruled.model.clone(),
                table: ruled.table.clone(),
                permissions: ruled.permissions.clone(),
                through: through.clone(),
                at: Some(at.clone()),
            });
        }
    }
}

fn notes(operation: &Operation, graph: &Graph<'_>) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(hooks) = &operation.hooks {
        let names = |places: &[v2_inject::From]| {
            let ids = places.iter().filter_map(|from| graph.behind(*from, 0));
            ids.map(|at| graph.nodes[at].id.clone()).collect::<Vec<_>>().join(", ")
        };
        if !hooks.guards.is_empty() {
            notes.push(format!("guards, in order: {}", names(&hooks.guards)));
        }
        if !hooks.arounds.is_empty() {
            notes.push(format!("around, outermost first: {}", names(&hooks.arounds)));
        }
    }
    if let Some(rules) = &operation.rules {
        notes.push(match rules.fresh {
            true => "a rule is asked, and the permission in the database".into(),
            false => "a rule is asked".into(),
        });
    }
    if let Some(rate) = &operation.rate {
        notes.push(format!("rate: {} in {} s for each caller", rate.requests, rate.seconds));
    }
    if let Some(most) = operation.gate {
        notes.push(format!("at most {most} at once in the unit"));
    }
    if let Some(door) = &operation.door {
        notes.push(format!("a step of the module {} before and after", door.module));
    }
    if operation.out.as_ref().is_some_and(|out| out.raw) {
        notes.push("raw: the request as it came, and bytes out".into());
    } else if let Some(out) = &operation.out {
        let mut kinds = out.content();
        if out.redirect {
            kinds.push("a redirect".into());
        }
        if out.reply {
            kinds.push("JSON with headers or cookies of a Reply".into());
        }
        notes.push(format!("also answers {}", kinds.join(", ")));
    }
    for (set, note) in [
        (operation.essential, "essential: not shed under load"),
        (operation.etag, "etag"),
        (operation.share, "equal reads are computed once (share=True)"),
        (operation.version.is_some(), "a dated version"),
    ] {
        if set {
            notes.push(note.into());
        }
    }
    notes
}

/// Who may enter a route, in plain words.
fn who(operation: &Operation) -> String {
    let mut who = match (&operation.allow, operation.public) {
        (Some(permission), _) => format!("a caller with the permission {permission}"),
        (None, true) => "everybody (public=True)".into(),
        (None, false) => "a signed-in caller".into(),
    };
    if let Some(door) = &operation.door {
        who.push_str(&format!(", after the step of the module {}", door.module));
    }
    who
}

pub(super) fn routes<'py>(
    made: &Made<'_, '_, 'py>,
    graph: &mut Graph<'py>,
    walk: &mut Walk<'_, '_, '_, 'py>,
    explain: &mut Explain,
) -> PyResult<()> {
    for (operation, _) in made.operations {
        let Some(unit) = unit_node(made, operation) else {
            continue;
        };
        let Some(class) = graph.nodes[unit].class.clone() else {
            continue;
        };
        let request = graph.request(made, &operation.needs.steps);
        let feature = graph.nodes[unit].feature.clone();
        let handler = super::nodes::id(feature.as_deref(), &operation.name);
        let at = handler_place(made, &class, &operation.function);
        let mut roots = vec![Root {
            node: unit,
            method: operation.function.clone(),
            given: given(&class, operation, graph, request)?,
        }];
        if let Some(hooks) = &operation.hooks {
            for (places, method) in [(&hooks.guards, "allow"), (&hooks.arounds, "around")] {
                for node in places.iter().filter_map(|from| graph.behind(*from, request)) {
                    roots.push(Root { node, method: method.into(), given: Vec::new() });
                }
            }
        }
        for (_, to) in &roots[0].given {
            if let Some((event, false)) = &graph.nodes[*to].event {
                events::uses(explain, event, &handler, false);
            }
        }
        for from in operation.sources.iter().filter_map(|source| match source {
            Source::Injected(from) => Some(*from),
            _ => None,
        }) {
            graph.parameter(from, request, &handler);
        }
        let reached = walk.follow(graph, roots)?;
        for event in &reached.events {
            events::uses(explain, event, &handler, true);
        }
        open_reads(&handler, operation.allow.as_deref(), &at, &reached, explain);
        let input = operation.params.iter().map(|param| Param {
            // What the client writes: a header and a cookie have names of their own.
            name: match &param.slot {
                Slot::Header(wire) | Slot::Cookie(wire) => wire.to_string(),
                _ => param.name.clone(),
            },
            place: match param.slot {
                Slot::Path(_) => In::Path,
                Slot::Query | Slot::Filter(_) => In::Query,
                Slot::Body => In::Body,
                Slot::Header(_) => In::Header,
                Slot::Cookie(_) => In::Cookie,
            },
            schema: schema(&param.ty),
            required: param.required,
        });
        let kind = match (operation.session.is_some(), operation.streams) {
            (true, _) => "session",
            (false, true) => "stream",
            (false, false) => "route",
        };
        explain.ways.push(Way {
            kind: kind.into(),
            name: format!("{} {}", operation.method.as_str(), operation.path),
            handler: Some(handler.clone()),
            public: operation.public,
            permission: operation.allow.clone(),
            sender: None,
            who: who(operation),
            at: Some(at.clone()),
        });
        let sent: Vec<String> = reached.events.iter().map(|name| events::id_of(explain, name.clone())).collect();
        explain.routes.push(Route {
            method: operation.method.as_str().to_owned(),
            path: operation.path.clone(),
            handler,
            feature,
            public: operation.public,
            permission: operation.allow.clone(),
            at,
            input: input.collect(),
            output: operation.output.as_ref().map(schema),
            tables: reached.tables(),
            events: sent,
            notes: {
                let mut all = vec![super::speed::note(made, graph, walk.data, operation, unit)?];
                all.extend(notes(operation, graph));
                all
            },
            status: operation.answers.as_ref().map(|said| said.success.status.as_u16()).filter(|&status| status != 200),
            errors: operation.answers.iter().flat_map(|said| &said.errors).map(raised).collect(),
        });
    }
    Ok(())
}

fn raised(one: &crate::declare::Raised) -> v2_studio_format::Raised {
    v2_studio_format::Raised {
        name: one.name.clone(),
        status: one.status,
        code: one.code.clone(),
        text: one.text.clone(),
    }
}
