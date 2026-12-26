//! The asks of an instance that are open: where each went, so a cancel finds it.

use std::collections::HashMap;
use std::sync::{Arc, MutexGuard, PoisonError};

use super::Core;
use crate::doors::Switch;

/// An ask that this instance made and that is still open: the module it went to,
/// and the ticket there. `ticket` is None until the target has taken the ask.
pub(super) struct Link {
    target: u32,
    ticket: Option<u64>,
    /// Set for an engine service: its cancel, armed by the service when it starts.
    switch: Option<Arc<Switch>>,
}

impl Core {
    fn links(&self) -> MutexGuard<'_, HashMap<u64, Link>> {
        self.links.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records an ask before it starts, so its answer always finds the record.
    pub(crate) fn link_begin(&self, ticket: u64, target: u32, switch: Option<Arc<Switch>>) {
        self.links().insert(ticket, Link { target, ticket: None, switch });
    }

    /// The switch of an engine service ask that is still open.
    pub(super) fn link_switch(&self, ticket: u64) -> Option<Arc<Switch>> {
        self.links().get(&ticket)?.switch.clone()
    }

    /// Records the ticket of the target, when the ask waits there.
    pub(crate) fn link_set(&self, ticket: u64, target_ticket: u64) {
        if let Some(link) = self.links().get_mut(&ticket) {
            link.ticket = Some(target_ticket);
        }
    }

    /// The ask has ended: nothing to cancel any more.
    pub(crate) fn link_end(&self, ticket: u64) {
        self.links().remove(&ticket);
    }

    /// The target and its ticket of an open ask, copied out.
    pub(super) fn link_of(&self, ticket: u64) -> Option<(u32, u64)> {
        let links = self.links();
        let link = links.get(&ticket)?;
        Some((link.target, link.ticket?))
    }
}
