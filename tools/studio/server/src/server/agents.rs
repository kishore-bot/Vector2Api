//! The tab "Agents", live: while it is chosen, the files of the runs are read
//! twice a second and put in when they changed. Otherwise nothing runs.

use std::sync::mpsc::{self, TrySendError};
use std::thread;
use std::time::Duration;

use serde_json::json;

use super::{Event, Server};
use crate::project::argv;
use crate::studio::agents;

const EVERY: Duration = Duration::from_millis(500);

#[derive(Default)]
pub struct AgentsTab {
    /// Dropping it ends the ticks.
    ticking: Option<mpsc::Sender<()>>,
    /// The run whose steps are shown.
    open: Option<String>,
    /// What the page holds.
    shown: String,
}

impl Server {
    /// The page chose a tab, or was closed.
    pub(super) fn chose_tab(&mut self, name: &str) {
        self.agents.ticking = None;
        self.agents.shown.clear();
        if name != "agents" {
            return;
        }
        let (stop, stopped) = mpsc::channel::<()>();
        let events = self.events.clone();
        thread::spawn(move || {
            while matches!(stopped.recv_timeout(EVERY), Err(mpsc::RecvTimeoutError::Timeout)) {
                // A full queue only skips one look.
                if matches!(events.try_send(Event::AgentsTick), Err(TrySendError::Disconnected(_))) {
                    return;
                }
            }
        });
        self.agents.ticking = Some(stop);
        self.show_agents();
    }

    /// A click on a run opens it, a second click closes it.
    pub(super) fn open_run(&mut self, run: String) {
        self.agents.open = (self.agents.open.as_ref() != Some(&run)).then_some(run);
        self.show_agents();
    }

    pub(super) fn show_agents(&mut self) {
        if self.agents.ticking.is_none() {
            return;
        }
        let dev = argv::flavor(&self.settings.flavor) == "dev";
        let found = self.project.as_ref().map(|project| v2_agent_journal::read(&project.root, dev));
        let html = agents::view(&found.unwrap_or_default(), self.agents.open.as_deref(), dev).finish();
        if html != self.agents.shown {
            self.notify("v2/studio/patch", json!({"region": "agents", "html": html}));
            self.agents.shown = html;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex, mpsc};

    use serde_json::json;
    use v2_agent_journal::Journal;

    use super::Server;
    use crate::project::Project;

    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("sink").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_page_gets_the_runs_while_the_tab_is_chosen() {
        let app = tempfile::tempdir().expect("app");
        let journal = Journal::new(app.path(), false);
        journal.run("r1", "Help.ask");
        journal.flush().expect("write");
        let written = Arc::new(Mutex::new(Vec::new()));
        let (events, _waiting) = mpsc::sync_channel(8);
        let mut server = Server::new(Box::new(Sink(written.clone())), events);
        server.project = Some(Project::at(app.path().to_owned()));
        let said = || String::from_utf8_lossy(&written.lock().expect("sink")).into_owned();
        server.show_agents();
        assert!(said().is_empty(), "no tab is chosen");
        server.studio_event(&json!({"type": "tab", "name": "agents"}));
        assert!(said().contains("\"region\":\"agents\"") && said().contains("Help.ask"));
        let length = said().len();
        server.show_agents();
        assert_eq!(said().len(), length, "nothing changed, nothing is sent");
        server.studio_event(&json!({"type": "agent_open", "run": "r1"}));
        assert!(said()[length..].contains("aria-label=\\\"Steps"));
        server.studio_event(&json!({"type": "tab", "name": "routes"}));
        let length = said().len();
        journal.run("r2", "Help.ask");
        journal.flush().expect("write");
        server.show_agents();
        assert_eq!(said().len(), length);
    }
}
