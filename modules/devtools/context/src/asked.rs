//! Which tool a coding agent asked for, when, how long and whether it worked, for
//! Vector Studio. No argument and no answer is kept.

use std::path::Path;

use v2_agent_journal::{Coding, now_ms};

pub struct Asked(Option<Coding>);

impl Asked {
    /// The app is the nearest folder with a `vector.toml`, up to the project.
    /// Without one, nothing is kept.
    pub fn new(from: &Path, root: &Path) -> Self {
        let app = from
            .ancestors()
            .take_while(|folder| folder.starts_with(root))
            .find(|folder| folder.join("vector.toml").is_file());
        Self(app.map(Coding::new))
    }

    /// Nothing is kept: tests of the protocol.
    #[cfg(test)]
    pub fn off() -> Self {
        Self(None)
    }

    pub fn start(&self) -> u64 {
        now_ms()
    }

    /// `tool` is a name of our list, never the words of the client.
    pub fn done(&self, tool: &str, started: u64, ok: bool) {
        // A folder that cannot be written must not stop the agent, and standard
        // output belongs to the protocol.
        if let Some(coding) = &self.0
            && let Err(error) = coding.asked(tool, started, ok)
        {
            eprintln!("warning: the call is not shown in Vector Studio: {error}");
        }
    }
}
