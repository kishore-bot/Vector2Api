//! Which tab of the page is open. A tab that shows live data is looked at twice
//! a second while it is open; otherwise nothing runs and nothing is sent.

use std::sync::mpsc::{self, TrySendError};
use std::thread;
use std::time::Duration;

use super::{Event, Server};

const EVERY: Duration = Duration::from_millis(500);
const LIVE: [&str; 4] = ["agents", "app", "inspect", "logs"];

#[derive(Default)]
pub struct Tabs {
    /// Dropping it ends the ticks.
    _ticking: Option<mpsc::Sender<()>>,
    open: &'static str,
}

impl Tabs {
    pub fn is(&self, name: &str) -> bool {
        self.open == name
    }
}

impl Server {
    /// The page chose a tab, or was closed. It holds nothing of a tab that is
    /// opened again, so everything is sent anew.
    pub(super) fn chose_tab(&mut self, name: &str) {
        self.tabs._ticking = None;
        self.tabs.open = LIVE.iter().find(|one| **one == name).copied().unwrap_or("");
        self.agents.shown.clear();
        self.app_tab.shown = Default::default();
        self.logs.sent = None;
        self.inspect.shown = Default::default();
        if self.tabs.open.is_empty() {
            return;
        }
        let (stop, stopped) = mpsc::channel::<()>();
        let events = self.events.clone();
        thread::spawn(move || {
            while matches!(stopped.recv_timeout(EVERY), Err(mpsc::RecvTimeoutError::Timeout)) {
                // A full queue only skips one look.
                if matches!(events.try_send(Event::Tick), Err(TrySendError::Disconnected(_))) {
                    return;
                }
            }
        });
        self.tabs._ticking = Some(stop);
        self.tick();
    }

    pub(super) fn tick(&mut self) {
        match self.tabs.open {
            "agents" => self.show_agents(),
            "app" => self.show_app(),
            "logs" => self.show_logs(),
            "inspect" => self.show_inspect(),
            _ => {}
        }
    }
}
