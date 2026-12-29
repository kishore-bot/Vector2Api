//! The part "Requests" of the tab "Inspect": the range, the chosen request and
//! the pause. The requests are those that the tab "App" keeps.

use v2_studio_format::RequestLine;

use crate::server::Server;
use crate::studio::inspect::requests::{Range, list, one};

#[derive(Default)]
pub(in crate::server) struct State {
    range: Range,
    /// A copy, so it stays when newer requests push it out.
    chosen: Option<(u64, RequestLine)>,
    pub(super) paused: bool,
}

impl Server {
    /// `None`: the region stays as it is.
    pub(super) fn inspect_requests(&self) -> [(&'static str, Option<String>); 2] {
        let state = &self.inspect.requests;
        let chosen = state.chosen.as_ref();
        let held = state.paused && self.inspect.shown.regions.contains_key("inspectlist");
        let listed = (!held).then(|| list(&self.app_tab.data, state.range, chosen.map(|one| one.0)).finish());
        // Only the exact id: a line of another request is never shown.
        let id = chosen.and_then(|one| one.1.request_id.as_deref());
        let lines = self.logs.log.after(0).filter(|line| id.is_some() && line.request_id.as_deref() == id);
        let detail = one(chosen.map(|one| &one.1), lines).finish();
        [("inspectlist", listed), ("inspectone", Some(detail))]
    }

    pub(in crate::server) fn inspect_range(&mut self, word: &str) {
        if let Some(range) = Range::read(word) {
            self.inspect.requests.range = range;
            self.inspect.shown.regions.remove("inspectlist");
            self.show_inspect();
        }
    }

    pub(in crate::server) fn inspect_request(&mut self, number: u64) {
        let kept = self.app_tab.data.requests.iter().find(|one| one.0 == number);
        if let Some(kept) = kept.cloned() {
            self.inspect.requests.chosen = Some(kept);
            // The list marks the chosen one, also while it is paused.
            self.inspect.shown.regions.remove("inspectlist");
            self.show_inspect();
        }
    }

    pub(in crate::server) fn inspect_pause(&mut self) {
        self.inspect.requests.paused = !self.inspect.requests.paused;
        self.show_inspect();
    }
}
