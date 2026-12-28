//! The tab "Inspect": what it holds. It sends nothing while it is closed.

pub mod jobs;
mod requests;

use super::Server;
use crate::project::argv;
use crate::studio::inspect::ONLY_DEV;

#[derive(Default)]
pub(super) struct InspectTab {
    pub requests: requests::State,
    pub jobs: jobs::State,
    /// The part "Jobs" is chosen, not "Requests".
    on_jobs: bool,
    /// What the page holds, one for each region. `None`: it is not known.
    pub shown: [Option<String>; 3],
}

impl Server {
    /// The flavor that the app runs with, or would run with.
    fn is_dev(&self) -> bool {
        let chosen = argv::flavor(&self.settings.flavor);
        self.serving.address().map_or(chosen, |(_, started)| started) == "dev"
    }

    pub(super) fn show_inspect(&mut self) {
        if !self.tabs.is("inspect") {
            return;
        }
        // The page holds nothing yet: say which part it shows, and read the jobs anew.
        if self.inspect.shown[2].is_none() {
            let view = if self.inspect.on_jobs { "jobs" } else { "requests" };
            self.notify("v2/studio/patch", serde_json::json!({"view": view}));
            self.inspect.jobs.open();
        }
        let dev = self.is_dev();
        let [listed, one] = match (dev, self.inspect.on_jobs) {
            (true, false) => self.inspect_requests(),
            (true, true) => [("inspectlist", None), ("inspectone", None)],
            (false, _) => [("inspectlist", Some(only_dev())), ("inspectone", Some(String::new()))],
        };
        let jobs = match (dev, self.inspect.on_jobs) {
            (true, true) => self.inspect_jobs(),
            (true, false) => String::new(),
            (false, _) => only_dev(),
        };
        for (at, (region, html)) in [listed, one, ("inspectjobs", Some(jobs))].into_iter().enumerate() {
            let Some(html) = html.filter(|html| self.inspect.shown[at].as_ref() != Some(html)) else {
                continue;
            };
            self.notify("v2/studio/patch", serde_json::json!({"region": region, "html": html}));
            self.inspect.shown[at] = Some(html);
        }
    }

    pub(super) fn inspect_part(&mut self, part: &str) {
        self.inspect.on_jobs = part == "jobs";
        self.inspect.shown = Default::default();
        self.show_inspect();
    }
}

fn only_dev() -> String {
    let mut note = crate::studio::html::Html::new();
    note.raw("<p class=\"notice\">").raw(ONLY_DEV).raw("</p>");
    note.finish()
}
