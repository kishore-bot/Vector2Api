//! What the modules run: the work, the `@on_error` methods and the rules they ask.

use std::path::Path;
use std::sync::Arc;

use pyo3::prelude::*;
use v2_inject::{From, Plan};

use crate::declare::{
    Access, Collected, Operation, PyWorld, Takes, WorkArg, WorkDraft, forgotten, module_of,
};
use crate::errors::stop;
use super::super::make::{Maker, makers};
use super::super::reach::Reach;
use super::super::remote::Part;
use super::super::work::Runnable;

pub(super) struct Work {
    pub(super) works: Vec<Runnable>,
    pub(super) takes: Vec<Takes>,
    pub(super) faults: Vec<Runnable>,
    /// The `Access` of the app, and whether it has rules for rows.
    pub(super) access_object: Option<Py<PyAny>>,
    pub(super) row_rules: bool,
}

/// What the start made, for the methods that are run.
pub(super) struct Made<'a, 'py> {
    pub(super) world: &'a PyWorld<'a, 'py>,
    pub(super) plan: &'a Plan,
    /// The step of the start that makes each unit.
    pub(super) places: &'a [usize],
}

pub(super) fn works<'py>(
    py: Python<'py>,
    made: &Made<'_, 'py>,
    collected: Collected,
    access: &Access<'py>,
    part: Option<&Part>,
    compiled: &mut Vec<(Arc<Operation>, Arc<[Maker]>)>,
    (unit_features, folder): (&[Option<u32>], &Path),
) -> PyResult<Work> {
    let Made { world, plan, places } = *made;
    let alone = part.is_none();
    // After the routes and the work: every rule must be asked by one of them.
    let Collected { works: drafts_of_work, faults: drafts_of_faults } = collected;
    for draft in &drafts_of_work {
        if let Some(allow) = draft.allow() {
            access.work(allow.bind(py))?;
        }
    }
    // In a service, another one may be the one that asks a rule.
    if alone {
        access.finish()?;
    }
    let (access_object, row_rules) = access.row_rules()?;
    let runnable = |draft: WorkDraft| -> PyResult<Runnable> {
        let method = draft.finish(plan, |unit| places[unit]);
        let this = match method.this {
            From::App(step) => Some(step as usize),
            _ => None,
        };
        let calls = Reach::of(world, &plan.start, this, &method.needs)?.contract;
        let makers = makers(world, &method.needs.steps, None)?;
        Ok(Runnable {
            method: Arc::new(method),
            makers,
            calls,
            sets: None,
            carry: None,
            late: Default::default(),
        })
    };
    let works = drafts_of_work.into_iter().map(runnable).collect::<PyResult<Vec<_>>>()?;
    let mut takes = Vec::with_capacity(drafts_of_faults.len());
    let mut faults = Vec::with_capacity(drafts_of_faults.len());
    for (taken, draft) in drafts_of_faults {
        let made = runnable(draft)?;
        // The engine answers without a caller too, so nothing may depend on one.
        if made.method.info.needs_caller {
            let takes_it = made.method.args.iter().any(|one| matches!(one.from, WorkArg::Injected(From::Caller)));
            let needed = made.method.needs.steps.iter().any(|step| {
                let parts = step.arguments.iter().chain(&step.attributes);
                parts.into_iter().any(|(_, from)| *from == From::Caller)
            });
            if takes_it || needed {
                stop!(
                    "{} needs a caller through what it injects. An error can happen without \
                     one: take caller: Caller | None instead.",
                    made.method.info.name
                );
            }
        }
        takes.push(taken);
        faults.push(made);
    }
    // Said on each route: a `check` of its `@db` function may raise what one takes.
    for (operation, _) in compiled {
        let feature = unit_features[operation.unit];
        let scope = takes.iter().filter(|one| one.feature.is_none() || one.feature == feature);
        let caught = scope.flat_map(|one| one.classes.iter().map(|class| class.clone_ref(py))).collect();
        if let Some(operation) = Arc::get_mut(operation) {
            operation.caught = caught;
        }
    }
    // A method that nobody reaches is said, not silently left out.
    let taken: Vec<&str> = faults.iter().map(|one| one.method.info.name.as_str()).collect();
    forgotten(py, folder, &taken, &|class| {
        let feature = world.features.of(class, &module_of(class));
        part.zip(feature).is_some_and(|(part, at)| !part.has(&world.features.list[at as usize].get().name))
    })?;
    Ok(Work { works, takes, faults, access_object, row_rules })
}

/// The `@on_success` methods.
pub(super) fn afters(
    py: Python<'_>,
    made: &Made<'_, '_>,
    drafts_of_after: Vec<crate::declare::After>,
    units: &[(v2_inject::Provider, Bound<'_, PyAny>)],
) -> PyResult<Vec<Runnable>> {
    let Made { world, plan, places } = *made;
    let afters = drafts_of_after
        .into_iter()
        .map(|crate::declare::After { draft, public, .. }| {
            let method = draft.finish(plan, |unit| places[unit]);
            if public && method.info.needs_caller {
                let takes_it = method.args.iter().any(|one| matches!(one.from, WorkArg::Caller));
                let why = if takes_it { "takes caller: Caller" } else { "injects what needs a caller" };
                stop!(
                    "{} {why}, but it hears of a public route, which has none. Take caller: \
                     Caller | None instead.",
                    method.info.name
                );
            }
            let this = match method.this {
                From::App(step) => Some(step as usize),
                _ => None,
            };
            let calls = Reach::of(world, &plan.start, this, &method.needs)?.contract;
            let makers = makers(world, &method.needs.steps, None)?;
            Ok(Runnable { method: Arc::new(method), makers, calls, sets: None, carry: None, late: Default::default() })
        })
        .collect::<PyResult<Vec<Runnable>>>()?;
    let taken: Vec<&str> = afters.iter().map(|one| one.method.info.name.as_str()).collect();
    crate::declare::forgotten_after(py, &units.iter().map(|(_, class)| module_of(class)).collect::<Vec<_>>(), &taken)?;
    Ok(afters)
}
