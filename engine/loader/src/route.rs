//! From the number of a service to its module, its instance and its `Core`.

use v2_abi::{Cell, NOT_FOUND};

use crate::answer::{CallError, Kind};
use crate::host::{Core, Owner};
use crate::instance::{Started, start_on};
use crate::registry::{FLOW_BASE, Provider, Registry, Target};
use crate::waiter::{Pending, SendPtr};

/// The place of a service, its module, the instance and its `Core`.
pub(crate) fn route(
    registry: &Registry,
    target: u32,
) -> Option<(&Provider, &Core, *mut std::ffi::c_void, &Target)> {
    // The number of a flow service is past the end, so it finds nothing here.
    at(registry, registry.targets.get(target as usize)?)
}

/// Like [`route`], for a number of either kind: what the flows need.
pub(crate) fn route_flow(
    registry: &Registry,
    target: u32,
) -> Option<(&Provider, &Core, *mut std::ffi::c_void, &Target)> {
    at(registry, registry.target(target)?)
}

fn at<'a>(
    registry: &'a Registry,
    target: &'a Target,
) -> Option<(&'a Provider, &'a Core, *mut std::ffi::c_void, &'a Target)> {
    let provider = &registry.providers[target.provider];
    let instance = provider.instance.get()?.0;
    let core = provider.core.get()?.0;
    // SAFETY: the core lives until the set closes, and a set is only used while open.
    let core = unsafe { &*core.cast::<Core>() };
    Some((provider, core, instance, target))
}

/// The error of a call to a number that is no service of one value.
pub(crate) fn unknown(service: u32) -> CallError {
    let flow = (FLOW_BASE..crate::doors::BASE).contains(&service);
    let message = if flow {
        "this service gives a flow. Read it as a flow; it cannot be called for one value".into()
    } else {
        format!("no open module gives the service number {service}")
    };
    CallError {
        kind: Kind::Failed,
        code: "unknown".into(),
        message,
        fields: Vec::new(),
    }
}

/// Starts a service for another module. Its answer goes to `owner`, with `ticket`.
///
/// # Errors
/// The target is not open, or it is busy.
pub(crate) fn route_forward(
    registry: &Registry,
    target: u32,
    owner: Owner,
    ticket: u64,
    args: *const Cell<'_>,
    asker: &Core,
) -> Result<Started, CallError> {
    let Some((provider, core, instance, target)) = route(registry, target) else {
        return Err(unknown(NOT_FOUND));
    };
    // SAFETY: the asker promises the arguments are valid for this call.
    let args = unsafe { args.as_ref() }.ok_or_else(|| CallError {
        kind: Kind::Failed,
        code: "args".into(),
        message: "a module asked with no arguments".into(),
        fields: Vec::new(),
    })?;
    let pending = Pending::Forward {
        to: owner.instance,
        done: owner.done,
        ticket,
        asker: SendPtr(std::ptr::from_ref(asker).cast_mut().cast()),
    };
    start_on(
        core,
        provider.module,
        instance,
        target.service,
        args,
        pending,
    )
}
