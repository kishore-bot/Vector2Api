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
use crate::studio::answer::notice;

/// The old version ends before the new one opens its port. Who left longer ago
/// left on purpose, and a save does not bring the debugger back.
const SAME_SAVE: Duration = Duration::from_secs(10);
/// How long a call may take while somebody looks at values, in seconds.
pub(super) const LOOK: u32 = 3600;
/// How long "Debug again" waits for the debugger before it forgets the call: a
/// call that may change data is never sent much later than it was asked for.
const AGAIN: Duration = Duration::from_secs(60);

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
    /// The app has said that the debugger is there, so the breakpoints are set.
    connected: bool,
    /// "Debug again": the route whose call the page sends once more, and until when.
    again: Option<(String, Instant)>,
}

impl Debugging {
    /// A line of the app. Gives the port when the editor should attach.
    fn heard(&mut self, line: &str, now: Instant) -> Option<u16> {
        if line.starts_with("debugger  connected") {
            self.connected = true;
        }
        let rest = line.strip_prefix("debugger  waiting on 127.0.0.1:")?;
        let port = rest.split(|letter: char| !letter.is_ascii_digit()).next()?.parse().ok()?;
        self.port = Some(port);
        // A new process: nobody is at its port yet.
        self.connected = false;
        let meant = self.attached || self.left.is_none_or(|left| now.duration_since(left) < SAME_SAVE);
        meant.then_some(port)
    }

    fn ended(&mut self, session: Option<u64>, now: Instant) {
        if session == Some(self.session) {
            self.attached = false;
            self.connected = false;
            self.again = None;
            self.left = Some(now);
        }
    }

    /// The app has ended.
    pub fn stopped(&mut self) {
        self.on = false;
        self.port = None;
        self.connected = false;
    }

    /// The call to send now, once. `ready`: the app answers.
    fn take_again(&mut self, ready: bool, now: Instant) -> Option<String> {
        if !(ready && self.connected && self.attached) {
            return None;
        }
        self.again.take().filter(|(_, until)| now < *until).map(|(route, _)| route)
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
    /// "Debug" in the route of the answer, and the same call once more when the
    /// debugger is there. The page holds the call: its token stays in the editor.
    pub(super) fn debug_again(&mut self, route: &str) {
        // A process that starts now says when the debugger is there. One that has
        // a port already said it, or never will again.
        let fresh = self.debugging.port.is_none();
        let live = self.debugging.connected && self.debugging.attached;
        let stops = self.debug(route);
        if argv::flavor(&self.settings.flavor) != "dev" {
            return;
        }
        // Without a breakpoint the call would run through: the developer sends it.
        let said = match stops && (fresh || live) {
            true => {
                self.debugging.again = Some((route.to_owned(), Instant::now() + AGAIN));
                "Waiting for the debugger. The same call is sent when it is there, within a minute. Else press Send."
            }
            false => "Press Send to send the call again.",
        };
        // In place of the answer, so the button is not clicked twice.
        self.patch("answer", notice(said));
        self.send_again();
    }

    pub(super) fn send_again(&mut self) {
        let ready = self.serving.address().is_some();
        if let Some(route) = self.debugging.take_again(ready, Instant::now()) {
            self.notify("v2/studio/patch", json!({"again": route}));
        }
    }

    pub(super) fn forget_again(&mut self) {
        self.debugging.again = None;
    }

    /// `id`: the route to stop in. Empty: only the debugger. True: a breakpoint
    /// is set in the route.
    pub(super) fn debug(&mut self, id: &str) -> bool {
        self.forget_again();
        if argv::flavor(&self.settings.flavor) != "dev" {
            self.show("The debugger works with the flavor dev only: whoever reaches its port can run any code.");
            return false;
        }
        let stops = !id.is_empty() && self.stop_in(id);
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
        stops
    }

    /// A breakpoint on the first line of the route, and its form in Vector Studio.
    /// The developer sends it, or asks with "Debug again": a call may change data.
    fn stop_in(&mut self, id: &str) -> bool {
        let found = self.route(id).and_then(|route| {
            let mut at = route.at.clone();
            let name = short(&route.handler).to_owned();
            let file = inside(&self.project.as_ref()?.root, &at.file)?;
            let text = self.documents.of_file(&file)?;
            at.line = first_line(&text, line_of(&text, &name, &at)?)? + 1;
            at.column = 1;
            self.location(&at)
        });
        let stops = found.is_some();
        if let Some(location) = found {
            self.effect(json!({"kind": "breakpoint", "location": location}));
        }
        self.command("vector2.call", &json!(id));
        stops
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
        self.forget_again();
        self.debugging.wanted = false;
    }

    pub(super) fn debugger_line(&mut self, line: &str) {
        if let Some(port) = self.debugging.heard(line, Instant::now()) {
            self.attach(port);
        }
        self.send_again();
    }

    pub(super) fn debugger_left(&mut self, session: Option<u64>) {
        self.debugging.ended(session, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::path::Path;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    use super::{AGAIN, Debugging, Server, beside};
    use crate::features::sample;
    use crate::project::{Project, Vector2};
    use crate::run::live::Told;
    use crate::run::tool::Done;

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

    /// Keeps what the server writes to the editor.
    #[derive(Clone, Default)]
    struct Written(Arc<Mutex<Vec<u8>>>);

    impl Write for Written {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("written").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Written {
        fn all(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("written")).into_owned()
        }

        fn sends(&self) -> usize {
            self.all().matches("\"again\":\"POST /orders\"").count()
        }
    }

    /// A server that waits to send the call again, and what it writes.
    fn waiting(until: Instant) -> (Server, Written) {
        let written = Written::default();
        let (events, kept) = mpsc::sync_channel(64);
        std::mem::forget(kept);
        let mut server = Server::new(Box::new(written.clone()), events);
        server.debugging.again = Some(("POST /orders".into(), until));
        (server, written)
    }

    fn line(server: &mut Server, text: &str) {
        server.app_told(0, Told::Line { line: text.to_owned(), error: false });
    }

    const READY: &str = "ready  https://localhost:8443 in 0.50 s";
    const CONNECTED: &str = "debugger  connected";

    #[test]
    fn the_call_is_sent_once_when_the_debugger_and_the_app_are_there() {
        for order in [[CONNECTED, READY], [READY, CONNECTED]] {
            let (mut server, written) = waiting(Instant::now() + AGAIN);
            line(&mut server, LINE);
            line(&mut server, order[0]);
            assert_eq!(written.sends(), 0, "{order:?}");
            line(&mut server, order[1]);
            assert_eq!(written.sends(), 1, "{order:?}");
            // A save: a new process, and the debugger again.
            line(&mut server, LINE);
            line(&mut server, CONNECTED);
            assert_eq!(written.sends(), 1, "never twice");
        }
    }

    #[test]
    fn a_call_that_is_given_up_is_not_sent() {
        let events: [fn(&mut Server); 4] = [
            |server| server.studio_event(&serde_json::json!({"type": "select", "route": "x"})),
            |server| server.without_debugger(),
            |server| server.stop_app(false),
            |server| {
                let session = server.debugging.session;
                server.debugger_left(Some(session));
            },
        ];
        for (number, give_up) in events.into_iter().enumerate() {
            let (mut server, written) = waiting(Instant::now() + AGAIN);
            line(&mut server, LINE);
            give_up(&mut server);
            line(&mut server, READY);
            line(&mut server, LINE);
            line(&mut server, CONNECTED);
            assert_eq!(written.sends(), 0, "{number}");
        }
        let (mut server, written) = waiting(Instant::now());
        for text in [LINE, CONNECTED, READY] {
            line(&mut server, text);
        }
        assert_eq!(written.sends(), 0, "too late");
    }

    /// A server with the sample app, its debugger attached and connected.
    fn attached() -> (Server, Written) {
        // A folder for each call: tests run side by side and write the same file.
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let number = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("v2-studio-again-{}-{number}", std::process::id()));
        std::fs::create_dir_all(root.join("features/orders")).expect("folder");
        let unit = "class Orders:\n    pass\n\n    async def place(self):\n        return 1\n";
        std::fs::write(root.join("features/orders/unit.py"), unit).expect("unit");
        let (mut server, written) = waiting(Instant::now());
        server.debugging.again = None;
        for text in [LINE, CONNECTED, READY] {
            line(&mut server, text);
        }
        server.project = Some(Project { root, vector2: Vector2::Missing });
        server.explain = Some(sample::explain());
        (server, written)
    }

    fn click(server: &mut Server) {
        server.studio_event(&serde_json::json!({"type": "debug_again", "route": "POST /orders"}));
    }

    #[test]
    fn debug_again_sends_at_once_only_to_a_debugger_that_is_there() {
        let (mut server, written) = attached();
        click(&mut server);
        assert_eq!(written.sends(), 1, "{}", written.all());
        assert!(written.all().contains("\"breakpoint\""));

        let (mut server, written) = attached();
        let session = server.debugging.session;
        server.debugger_left(Some(session));
        click(&mut server);
        line(&mut server, READY);
        assert_eq!(written.sends(), 0, "the port is open, no line will come");
        assert!(written.all().contains("Press Send to send the call again."));

        let (mut server, written) = attached();
        server.settings.flavor = "uat".into();
        click(&mut server);
        assert_eq!(written.sends(), 0);
        assert!(!written.all().contains("Press Send"));
    }

    #[test]
    fn debug_again_says_that_it_waits_for_an_app_that_starts() {
        let (mut server, written) = attached();
        server.debugging.stopped();
        click(&mut server);
        assert_eq!(written.sends(), 0);
        assert!(written.all().contains("Waiting for the debugger."), "{}", written.all());
        line(&mut server, LINE);
        line(&mut server, CONNECTED);
        assert_eq!(written.sends(), 1);
    }

    #[test]
    fn the_button_is_for_the_route_of_the_answer() {
        let out = r#"{"format":1,"status":500,"way":[{"step":"handler","ok":false}]}"#;
        let done = Done { out: out.into(), ..Done::default() };
        let button = "data-route=\\\"POST /orders\\\"";
        let (mut server, written) = attached();
        server.selected = Some("another".into());
        server.called(&done, None, "POST /orders");
        assert!(written.all().contains(button), "{}", written.all());
        let (mut server, written) = attached();
        server.settings.flavor = "release".into();
        server.called(&done, None, "POST /orders");
        assert!(!written.all().contains("debug_again"), "{}", written.all());
    }

    #[test]
    fn the_folder_of_the_package_is_handed_over() {
        assert_eq!(beside(Path::new("/ext/bundled/libs/debugpy")), Path::new("/ext/bundled/libs"));
        assert_eq!(beside(Path::new("/ext/bundled/libs")), Path::new("/ext/bundled/libs"));
    }
}
