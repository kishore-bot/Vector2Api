//! The tab "App" and the numbers behind it.

use std::path::Path;
use std::time::Instant;

use serde_json::json;
use v2_studio_format::Pulse;

use super::Server;
use crate::project::argv;
use crate::read;
use crate::studio::app_data::AppData;
use crate::studio::app_view::{Details, charts, details, requests};
use crate::studio::html::Html;
use crate::studio::log_data::now_ms;

const NOT_RUNNING: &str = "The app is not running. Press Run.";
const PULSE_OFF: &str = "Pulse records nothing. Add [flavors.dev.pulse] with enabled = true to vector.toml, then \
                         press Restart.";
const PULSE_MISSING: &str = "The numbers need the module pulse. Run vector2 install pulse, add [flavors.dev.pulse] \
                             with enabled = true to vector.toml, then press Restart.";

#[derive(Default)]
pub(super) struct AppTab {
    pub data: AppData,
    /// Since when the app that runs here has served.
    pub since: Option<Instant>,
    pub reload: Option<(String, u64)>,
    /// Pulse said that `[pulse]` is not on.
    pub pulse_off: bool,
    /// What the page holds: details, charts, requests, the state as words.
    pub shown: [String; 4],
    /// What the page shows stays as it is.
    pub paused: bool,
}

/// The names of `[modules] use` of the flavor. No other value of the file is read.
fn modules(root: &Path, flavor: &str) -> Vec<String> {
    let text = std::fs::read_to_string(root.join("vector.toml")).unwrap_or_default();
    let Ok(file) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let of_flavor = file.get("flavors").and_then(|all| all.get(flavor)).and_then(|one| one.get("modules"));
    let used = of_flavor.or_else(|| file.get("modules")).and_then(|modules| modules.get("use"));
    let names = used.and_then(toml::Value::as_array).into_iter().flatten();
    names.filter_map(toml::Value::as_str).map(crate::run::clean::line).take(100).collect()
}

/// The Python of the `.venv`, as the tool that made it wrote it down.
fn python(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(".venv").join("pyvenv.cfg")).ok()?;
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        matches!(key.trim(), "version" | "version_info").then(|| crate::run::clean::line(value.trim()))
    })
}

impl Server {
    /// A line of `vector2 pulse --follow`, also while the tab is closed.
    pub(super) fn keep_pulse(&mut self, line: &str) {
        let Ok(pulse) = read::answer::<Pulse>(line) else {
            return;
        };
        for pid in self.app_tab.data.take(pulse, now_ms()) {
            self.logs.log.mark(format!("App started (pid {pid})"));
        }
    }

    fn details(&self) -> Details {
        let running = self.serving.running();
        let now = now_ms();
        let data = &self.app_tab.data;
        let flavor = argv::flavor(&self.settings.flavor);
        let flavor = self.serving.address().map_or(flavor, |(_, started)| started);
        let root = self.project.as_ref().map(|project| project.root.as_path());
        let workers = data.second.as_ref().filter(|_| running && now.saturating_sub(data.heard_ms) < 5000);
        let note = if !running {
            Some(NOT_RUNNING)
        } else if self.app_tab.pulse_off {
            Some(PULSE_OFF)
        } else {
            self.missing.contains_key("pulse").then_some(PULSE_MISSING)
        };
        Details {
            running,
            url: self.serving.address().map(|(url, _)| url.to_owned()),
            flavor,
            vector2: self.version.clone(),
            python: root.and_then(python),
            up_seconds: self.app_tab.since.filter(|_| running).map(|since| since.elapsed().as_secs()),
            routes: self.explain.as_ref().map(|explain| explain.routes.len()),
            features: self.explain.as_ref().map(|explain| explain.features.len()),
            modules: root.map(|root| modules(root, flavor)).unwrap_or_default(),
            reload: self.app_tab.reload.clone(),
            workers: workers.map(|second| second.per_worker.iter().map(|one| one.pid).collect()).unwrap_or_default(),
            note,
        }
    }

    pub(super) fn app_pause(&mut self) {
        self.app_tab.paused = !self.app_tab.paused;
        self.show_app();
    }

    /// Only a part that changed is put in. Paused: only the state still is.
    pub(super) fn show_app(&mut self) {
        if !self.tabs.is("app") {
            return;
        }
        let mut state = Html::new();
        state.raw(if self.serving.running() { "The app is running." } else { "The app is not running." });
        let parts = [
            ("details", details(&self.details())),
            ("charts", charts(&self.app_tab.data, now_ms())),
            ("requests", requests(&self.app_tab.data)),
            ("appstate", state),
        ];
        for (at, (region, html)) in parts.into_iter().enumerate() {
            let html = html.finish();
            let held = self.app_tab.paused && region != "appstate" && !self.app_tab.shown[at].is_empty();
            if !held && html != self.app_tab.shown[at] {
                self.notify("v2/studio/patch", json!({"region": region, "html": html}));
                self.app_tab.shown[at] = html;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::modules;

    #[test]
    fn only_the_names_of_the_modules_are_read_and_a_flavor_stands_in() {
        let app = tempfile::tempdir().expect("app");
        let text = "[app]\nname = \"a\"\n[modules]\nuse = [\"csv\"]\n[flavors.dev.modules]\nuse = [\"pulse\"]\n";
        std::fs::write(app.path().join("vector.toml"), text).expect("file");
        assert_eq!(modules(app.path(), "dev"), ["pulse"]);
        assert_eq!(modules(app.path(), "release"), ["csv"]);
    }
}
