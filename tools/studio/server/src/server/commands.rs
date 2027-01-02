//! The commands of the editor: lenses, tree and command palette.

use serde_json::{Value, json};
use v2_studio_format::{Place, Route};

use super::Server;
use crate::features::curl::curl;
use crate::features::hover;
use crate::features::names::route_id;
use crate::project::argv;

const SETUP: &str = concat!(
    "uv venv --python 3.15; uv pip install \"vector2api==",
    env!("CARGO_PKG_VERSION"),
    "\""
);

impl Server {
    pub(super) fn route(&self, id: &str) -> Option<&Route> {
        self.explain
            .as_ref()?
            .routes
            .iter()
            .find(|route| route_id(route) == id)
    }

    /// Where a call goes and with which flavor: the running app, else the
    /// settings. Both from the same place, so a `release` app is asked about.
    pub(super) fn destination(&self) -> (String, &'static str) {
        let set = (
            self.settings.url.as_str(),
            argv::flavor(&self.settings.flavor),
        );
        let (url, flavor) = self.serving.address().unwrap_or(set);
        (url.to_string(), flavor)
    }

    pub(super) fn effect(&mut self, effect: Value) {
        self.notify("v2/effect", effect);
    }

    pub(super) fn command(&mut self, command: &str, argument: &Value) {
        let id = argument.as_str().unwrap_or_default();
        match command {
            "vector2.run" => {
                self.without_debugger();
                self.run_app();
            }
            "vector2.debug" => {
                self.debug(id);
            }
            "vector2.stop" => self.stop_app(false),
            "vector2.restart" => self.stop_app(true),
            "vector2.check" => {
                self.run_check();
                if let Some(text) = self.missing.get("check").cloned() {
                    self.show(&text);
                }
            }
            "vector2.refresh" => self.reload(),
            "vector2.format" => self.format_project(),
            "vector2.suggestion.show" => self.show_suggestion(id, None),
            "vector2.suggestion.fix" => self.apply(id, None),
            "vector2.suggestion.ignore" => self.ask_reason(id),
            // Typed into a terminal and not run: the developer reads it first.
            "vector2.setup" => {
                if let Some(folder) = self.project.as_ref().map(|p| p.root.display().to_string()) {
                    self.effect(json!({"kind": "terminal", "folder": folder, "text": SETUP}));
                }
            }
            "vector2.explain" => {
                if let Some(text) = self.route(id).map(hover::plain) {
                    self.effect(json!({"kind": "explain", "text": text}));
                }
            }
            "vector2.curl" => self.copy_curl(id),
            "vector2.call" => {
                self.selected = Some(id.to_string());
                self.effect(json!({"kind": "studio"}));
                self.notify("v2/studio/patch", json!({"tab": "routes"}));
                self.refresh_studio();
            }
            "vector2.goto" => {
                let at: Option<Place> = serde_json::from_value(argument.clone()).ok();
                if let Some(at) = at {
                    self.go(&at);
                }
            }
            _ => {}
        }
    }

    pub(super) fn go(&mut self, at: &Place) {
        if let Some(location) = self.location(at) {
            self.effect(json!({"kind": "goto", "location": location}));
        }
    }

    pub(super) fn copy_curl(&mut self, id: &str) {
        let Some(route) = self.route(id) else {
            return;
        };
        let (url, flavor) = self.destination();
        let certificate = self.project.as_ref().and_then(|project| {
            // The certificate `vector2` makes for development.
            let file = project.root.join(".vector").join("cert.pem");
            (flavor == "dev" && file.is_file()).then(|| file.display().to_string())
        });
        let text = curl(route, &url, certificate.as_deref(), cfg!(windows));
        self.effect(json!({
            "kind": "clipboard",
            "text": text,
            "message": "Copied. The token is read from VECTOR_TOKEN. curl needs HTTP/3, or http_tcp = true in [server].",
        }));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn setup_installs_the_version_of_the_extension_from_pypi() {
        let wanted = format!("uv pip install \"vector2api=={}\"", env!("CARGO_PKG_VERSION"));
        assert!(super::SETUP.ends_with(&wanted), "{}", super::SETUP);
    }
}
