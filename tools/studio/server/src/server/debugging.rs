//! The debugger: starts the app with `vector2 dev --debug`, and tells the editor to
//! attach each time a version opens its port, so also after a save.

use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;

use super::Server;
use crate::features::body::first_line;
use crate::features::names::{line_of, short};
use crate::project::argv;
use crate::project::files::inside;
use crate::run::tool::Spec;

/// The old version ends before the new one opens its port. Who left longer ago
/// left on purpose, and a save does not bring the debugger back.
const SAME_SAVE: Duration = Duration::from_secs(10);
/// How long a call may take while somebody looks at values, in seconds.
pub(super) const LOOK: u32 = 3600;

#[derive(Default)]
pub struct Debugging {
    /// The debugpy that the editor has, for an app without its own.
    pub package: Option<PathBuf>,
    /// The next start is one with a port.
    wanted: bool,
    /// The app that runs was started with a port.
    pub on: bool,
    /// The port that the app has opened.
    port: Option<u16>,
    /// Counts the sessions, so the late end of an old one is not of the new one.
    session: u64,
    attached: bool,
    left: Option<Instant>,
}

impl Debugging {
    /// A line of the app. Gives the port when the editor should attach.
    fn heard(&mut self, line: &str, now: Instant) -> Option<u16> {
        let rest = line.strip_prefix("debugger  waiting on 127.0.0.1:")?;
        let port = rest.split(|letter: char| !letter.is_ascii_digit()).next()?.parse().ok()?;
        self.port = Some(port);
        let meant = self.attached || self.left.is_none_or(|left| now.duration_since(left) < SAME_SAVE);
        meant.then_some(port)
    }

    fn ended(&mut self, session: Option<u64>, now: Instant) {
        if session == Some(self.session) {
            self.attached = false;
            self.left = Some(now);
        }
    }

    /// The app has ended.
    pub fn stopped(&mut self) {
        self.on = false;
        self.port = None;
    }
}

/// The folder that `import debugpy` needs in the path. The editor names the
/// package itself.
fn beside(package: &Path) -> &Path {
    match package.file_name().is_some_and(|name| name == "debugpy") {
        true => package.parent().unwrap_or(package),
        false => package,
    }
}

impl Server {
    /// `id`: the route to stop in. Empty: only the debugger.
    pub(super) fn debug(&mut self, id: &str) {
        if argv::flavor(&self.settings.flavor) != "dev" {
            return self.show("The debugger works with the flavor dev only: whoever reaches its port can run any code.");
        }
        if !id.is_empty() {
            self.stop_in(id);
        }
        match self.debugging.port {
            Some(_) if self.debugging.attached => {}
            Some(port) => self.attach(port),
            None => {
                self.debugging.wanted = true;
                self.debugging.left = None;
                // Without a port it has to start again.
                if self.serving.running() { self.stop_app(true) } else { self.run_app() }
            }
        }
    }

    /// A breakpoint on the first line of the route, and its form in Vector Studio.
    /// The developer sends it: a call may change data.
    fn stop_in(&mut self, id: &str) {
        let found = self.route(id).and_then(|route| {
            let mut at = route.at.clone();
            let name = short(&route.handler).to_owned();
            let file = inside(&self.project.as_ref()?.root, &at.file)?;
            let text = self.documents.of_file(&file)?;
            at.line = first_line(&text, line_of(&text, &name, &at)?)? + 1;
            at.column = 1;
            self.location(&at)
        });
        if let Some(location) = found {
            self.effect(json!({"kind": "breakpoint", "location": location}));
        }
        self.command("vector2.call", &json!(id));
    }

    fn attach(&mut self, port: u16) {
        self.debugging.session += 1;
        self.debugging.attached = true;
        self.effect(json!({"kind": "debug", "port": port, "session": self.debugging.session}));
    }

    /// Adds `--debug` to the start of the app, when that was asked for.
    pub(super) fn with_debugger(&mut self, spec: &mut Spec) {
        self.debugging.stopped();
        if !self.debugging.wanted || spec.args.first().is_none_or(|word| word != "dev") {
            return;
        }
        // A free one: another window may debug another app.
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|one| one.local_addr());
        let Ok(address) = free else { return };
        self.debugging.on = true;
        spec.args.push(format!("--debug={}", address.port()));
        if let Some(package) = &self.debugging.package {
            spec.env.push(("VECTOR2_DEBUGPY", beside(package).display().to_string()));
        }
    }

    /// "Run" starts the app without a debugger; a restart keeps it.
    pub(super) fn without_debugger(&mut self) {
        self.debugging.wanted = false;
    }

    pub(super) fn debugger_line(&mut self, line: &str) {
        if let Some(port) = self.debugging.heard(line, Instant::now()) {
            self.attach(port);
        }
    }

    pub(super) fn debugger_left(&mut self, session: Option<u64>) {
        self.debugging.ended(session, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::{Debugging, beside};

    const LINE: &str = "debugger  waiting on 127.0.0.1:5700 (this computer only)";

    #[test]
    fn it_attaches_again_after_a_save_and_not_after_the_developer_left() {
        let (mut state, now) = (Debugging { session: 1, ..Debugging::default() }, Instant::now());
        assert_eq!(state.heard("debugger  connected", now), None);
        assert_eq!(state.heard(LINE, now), Some(5700));
        state.attached = true;
        // The new version may say it before the editor saw the end of the old one.
        assert_eq!(state.heard(LINE, now), Some(5700));
        state.session = 2;
        state.ended(Some(1), now);
        assert!(state.attached, "the end of an old session");
        state.ended(Some(2), now);
        assert_eq!(state.heard(LINE, now + Duration::from_secs(2)), Some(5700));
        assert_eq!(state.heard(LINE, now + Duration::from_secs(60)), None);
    }

    #[test]
    fn the_folder_of_the_package_is_handed_over() {
        assert_eq!(beside(Path::new("/ext/bundled/libs/debugpy")), Path::new("/ext/bundled/libs"));
        assert_eq!(beside(Path::new("/ext/bundled/libs")), Path::new("/ext/bundled/libs"));
    }
}
