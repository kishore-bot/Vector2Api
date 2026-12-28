//! What can be refused only when all of the app is known.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_config::{Config, LimitSettings};

use crate::declare::Operation;
use crate::errors::stop;
use crate::flows::Events;
use super::super::doors::check_web;
use super::super::make::Maker;
use super::super::modules;
use super::super::remote::Part;
use super::super::work::Runnable;

/// The app as far as these checks need it.
pub(super) struct App<'a> {
    pub(super) modules: Option<&'a modules::Plan>,
    pub(super) compiled: &'a [(Arc<Operation>, Arc<[Maker]>)],
    pub(super) works: &'a [Runnable],
    pub(super) flows: Option<&'a Arc<Events>>,
    pub(super) limits: &'a LimitSettings,
    pub(super) has_callers: bool,
}

pub(super) fn refuse(app: &App<'_>, part: Option<&mut Part>, config: &mut Config) -> PyResult<()> {
    let App { modules, compiled, works, flows, limits, has_callers } = *app;
    if let Some(plan) = modules {
        let paths: Vec<_> = compiled
            .iter()
            .map(|(one, _)| (&one.method, one.path.as_str(), one.name.as_str()))
            .collect();
        check_web(plan.web_routes(), &paths, !has_callers)?;
        for route in plan.web_routes() {
            let most = route.session.as_ref().and_then(|session| session.max_message);
            if most.is_some_and(|most| most > limits.max_body_bytes) {
                stop!(
                    "the session {} of {} has max_message over [limits] max_body_bytes. Lower it, or raise the limit.",
                    route.path,
                    route.module
                );
            }
        }
    }
    let stored = modules.is_some_and(|plan| plan.gives("storage.open/1"));
    let downloads = compiled.iter().find(|(operation, _)| operation.out.as_ref().is_some_and(|out| out.download));
    if let Some((operation, _)) = downloads
        && !stored
    {
        stop!(
            "{} returns a Download, which needs a storage module. Add one to [modules] use, such as \"local\".",
            operation.name
        );
    }
    let closed = compiled.iter().find(|(operation, _)| !operation.public);
    if let Some((closed, _)) = closed
        && !has_callers
    {
        stop!(
            "{} needs a known caller, but the app has no tokens and no module that says who calls. \
                 Pass tokens in dev, use such a module, or set public=True on it.",
            closed.name
        );
    }
    if let Some(part) = part {
        part.events = flows.is_some();
        // A stored event stays in the database of its service. Only a broker
        // brings it to another one.
        let (sends, reads) = flows.as_ref().map_or((false, false), |flows| flows.stored());
        let listens = works.iter().any(|one| one.method.info.module == "events");
        let missing = match (modules, sends || reads || listens) {
            (Some(plan), true) => plan.broker_missing(config, sends, reads || listens),
            _ => None,
        };
        if let Some(missing) = missing {
            stop!(
                "stored events (@event(durable=True)) of a split app go through a broker: add {missing}. \
                 See the page of brokers"
            );
        }
    }
    Ok(())
}
