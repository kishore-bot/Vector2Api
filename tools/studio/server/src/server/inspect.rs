//! The tab "Inspect": what it holds. It sends nothing while it is closed.

mod requests;

use super::Server;
use crate::project::argv;
use crate::studio::inspect::ONLY_DEV;

#[derive(Default)]
pub(super) struct InspectTab {
    pub requests: requests::State,
    /// What the page holds, one for each region. `None`: it is not known.
    pub shown: [Option<String>; 2],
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
        let parts = if self.is_dev() {
            self.inspect_requests()
        } else {
            let mut note = crate::studio::html::Html::new();
            note.raw("<p class=\"notice\">").raw(ONLY_DEV).raw("</p>");
            [("inspectlist", Some(note.finish())), ("inspectone", Some(String::new()))]
        };
        for (at, (region, html)) in parts.into_iter().enumerate() {
            let Some(html) = html.filter(|html| self.inspect.shown[at].as_ref() != Some(html)) else {
                continue;
            };
            self.notify("v2/studio/patch", serde_json::json!({"region": region, "html": html}));
            self.inspect.shown[at] = Some(html);
        }
    }
}
