//! The tab "Inspect": what it holds. It sends nothing while it is closed.

pub mod database;
pub mod jobs;
mod requests;
pub mod slow;

use std::collections::BTreeMap;

use super::Server;
use crate::project::argv;
use crate::studio::inspect::ONLY_DEV;

/// The part that is chosen.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Part {
    #[default]
    Requests,
    Database,
    Jobs,
    Slow,
}

impl Part {
    /// Its name in the page.
    fn name(self) -> &'static str {
        match self {
            Self::Requests => "requests",
            Self::Database => "database",
            Self::Jobs => "jobs",
            Self::Slow => "slow",
        }
    }
}

/// What the page holds. Empty: nothing is known, so everything is sent.
#[derive(Default)]
pub(super) struct Shown {
    /// The page was told which part it shows.
    part: bool,
    regions: BTreeMap<&'static str, String>,
}

#[derive(Default)]
pub(super) struct InspectTab {
    pub requests: requests::State,
    pub database: database::State,
    pub jobs: jobs::State,
    pub slow: slow::State,
    part: Part,
    pub shown: Shown,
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
        let part = self.inspect.part;
        if !std::mem::replace(&mut self.inspect.shown.part, true) {
            self.notify("v2/studio/patch", serde_json::json!({"view": part.name()}));
            match part {
                Part::Database => self.inspect.database.open(),
                Part::Jobs => self.inspect.jobs.open(),
                Part::Requests | Part::Slow => {}
            }
        }
        if !self.is_dev() {
            // Nothing that was read from the database stays for another flavor.
            self.inspect.database.forget();
            let region = match part {
                Part::Requests => {
                    self.put("inspectone", Some(String::new()));
                    "inspectlist"
                }
                Part::Database => "inspectdb",
                Part::Jobs => "inspectjobs",
                Part::Slow => "inspectslow",
            };
            return self.put(region, Some(only_dev()));
        }
        match part {
            Part::Requests => {
                for (region, html) in self.inspect_requests() {
                    self.put(region, html);
                }
            }
            Part::Database => {
                let html = self.inspect_database();
                self.put("inspectdb", Some(html));
            }
            Part::Jobs => {
                let html = self.inspect_jobs();
                self.put("inspectjobs", Some(html));
            }
            Part::Slow => {
                let html = self.inspect_slow();
                self.put("inspectslow", Some(html));
            }
        }
    }

    /// Sends a region when it is not what the page holds. `None`: it stays.
    fn put(&mut self, region: &'static str, html: Option<String>) {
        let Some(html) = html.filter(|html| self.inspect.shown.regions.get(region) != Some(html)) else {
            return;
        };
        self.notify("v2/studio/patch", serde_json::json!({"region": region, "html": html}));
        self.inspect.shown.regions.insert(region, html);
    }

    pub(super) fn inspect_part(&mut self, part: &str) {
        let all = [Part::Requests, Part::Database, Part::Jobs, Part::Slow];
        self.inspect.part = all.into_iter().find(|one| one.name() == part).unwrap_or_default();
        self.inspect.shown = Default::default();
        self.show_inspect();
    }
}

fn only_dev() -> String {
    let mut note = crate::studio::html::Html::new();
    note.raw("<p class=\"notice\">").raw(ONLY_DEV).raw("</p>");
    note.finish()
}
