//! The routes with a mark `__vector_door__`: the module of the mark has a step
//! before and after their handler. A mark that nothing answers stops the start,
//! so no marked route ever runs without its step.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_security::RouteRate;

use super::app::App;
use super::doors::{Around, Marked, Opened, around_seats};
use super::modules;
use super::routes::Step;
use crate::errors::stop;

/// The step of each operation, in their order, and the list of the marked ones.
pub(super) fn steps(app_of: &App) -> PyResult<(Vec<Option<Step>>, Vec<Marked>)> {
    let mut steps = Vec::with_capacity(app_of.operations.len());
    let mut marked = Vec::new();
    let mut seats = None;
    for (operation, _) in &app_of.operations {
        let Some(gated) = &operation.door else {
            steps.push(None);
            continue;
        };
        let spec = app_of.modules.as_ref().and_then(|plan| plan.door(&gated.module));
        let Some(spec) = spec else {
            stop!(
                "{} is marked for the module {}, which is not in [modules] use or has no [door] in \
                 its module.toml. Run: vector2 install {}, or remove the mark.",
                operation.name,
                gated.module,
                gated.module
            );
        };
        let set = modules::current()?;
        let target = |service: &str| match set.target_of(&gated.module, service) {
            Ok(target) => Ok(target),
            Err(error) => Err(crate::errors::StartupError::new_err(error.to_string())),
        };
        let rate = spec.rate.and_then(|rate| RouteRate::new(rate.requests, rate.seconds));
        steps.push(Some(Step {
            around: Around {
                services: Box::new(Opened {
                    before: target(&spec.before)?,
                    after: target(&spec.after)?,
                    set: Arc::downgrade(&set),
                }),
                handler: operation.name.clone(),
                path: operation.path.clone(),
                headers: spec.headers.clone(),
                options: gated.options.clone(),
                deadline: app_of.limits.request_deadline,
                seats: Arc::clone(seats.get_or_insert_with(around_seats)),
            },
            max_body: spec.max_body,
            rate,
        }));
        marked.push((gated.module.clone(), operation.name.clone(), gated.options.clone()));
    }
    Ok((steps, marked))
}
