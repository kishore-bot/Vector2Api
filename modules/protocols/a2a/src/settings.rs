//! `[a2a]` of vector.toml, checked. Every refusal says what to change.

use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::params::{Sent, Wanted};
use crate::remote::settings::{MOST_REMOTES, Server, server};
use crate::wire::{Fault, unsupported};

const PLACE: &str = "a2a";
const KEYS: [&str; 12] = [
    "url", "name", "description", "version", "agents", "routes", "writes", "permission", "running", "streams",
    "follow", "resume",
];
/// The most agents and routes together.
pub(crate) const MOST_SKILLS: usize = 32;

#[derive(Debug)]
pub struct Config {
    /// The address of `/a2a` as other agents reach it.
    pub(crate) url: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) version: String,
    pub(crate) agents: Vec<String>,
    pub(crate) reads: Vec<String>,
    pub(crate) writes: Vec<String>,
    /// Who may use the door at all. None: every signed-in caller.
    pub(crate) permission: Option<String>,
    /// Calls that may run at once for one user, in one worker.
    pub(crate) running: u32,
    /// Streams that may be open at once for one user, in one worker.
    pub(crate) streams: u32,
    /// The longest a `SubscribeToTask` stream follows a task, in seconds.
    pub(crate) follow: u64,
    /// A message with a `taskId` may take a task on. Off at first: going on checks the
    /// permission of the agent, but not the `guards=` and `rate=` of its route.
    pub(crate) resume: bool,
    /// The remote agents of the tables with `kind = "a2a"`.
    pub(crate) remotes: Vec<Server>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            url: String::new(),
            name: String::new(),
            description: String::new(),
            version: "1".to_owned(),
            agents: Vec::new(),
            reads: Vec::new(),
            writes: Vec::new(),
            permission: None,
            running: 4,
            streams: 4,
            follow: 300,
            resume: false,
            remotes: Vec::new(),
        }
    }
}

fn refuse(message: impl std::fmt::Display) -> Error {
    Error::refused("bad_settings", format!("[{PLACE}] {message}"))
}

fn number(key: &str, value: &Val, most: i64) -> Result<i64, Error> {
    settings::int(PLACE, key, value, 1..=most)
}

impl Config {
    /// Something is offered to other agents.
    pub(crate) fn serves(&self) -> bool {
        !(self.agents.is_empty() && self.reads.is_empty() && self.writes.is_empty())
    }

    /// Refuses a message for a task that is there, unless the app allowed it.
    pub(crate) fn takes(&self, sent: &Sent) -> Result<(), Fault> {
        match sent.wanted {
            Wanted::Task(_) if !self.resume => {
                Err(unsupported("This server takes no message for a task that is there."))
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut config = Self::default();
        // The keys of the section that are not known here.
        let mut others = Vec::new();
        for (key, value) in pairs {
            let text = |value| settings::text(PLACE, &key, value);
            match key.as_str() {
                "folder" | "flavor" => {}
                "url" => config.url = text(value)?,
                "name" => config.name = text(value)?,
                "description" => config.description = text(value)?,
                "version" => config.version = text(value)?,
                "permission" => config.permission = Some(text(value)?),
                "agents" => config.agents = settings::texts(PLACE, &key, value)?,
                "routes" => config.reads = settings::texts(PLACE, &key, value)?,
                "writes" => config.writes = settings::texts(PLACE, &key, value)?,
                "running" => config.running = number(&key, &value, 64)? as u32,
                "streams" => config.streams = number(&key, &value, 64)? as u32,
                "follow" => config.follow = number(&key, &value, 3600)? as u64,
                "resume" => config.resume = settings::bool(PLACE, &key, &value)?,
                "entries" => {
                    for (name, pairs) in settings::entries(PLACE, value)? {
                        // The entry "" is the section itself.
                        if !name.is_empty() {
                            config.remotes.push(server(&name, pairs)?);
                        }
                    }
                }
                _ => others.push(key),
            }
        }
        // The engine also sends each [a2a.NAME] as the key NAME of the section.
        if let Some(other) = others.iter().find(|key| !config.remotes.iter().any(|one| one.name == **key)) {
            return Err(settings::unknown(PLACE, other, &KEYS));
        }
        if config.remotes.len() > MOST_REMOTES {
            return Err(refuse(format_args!("has more than {MOST_REMOTES} remote agents")));
        }
        config.check()?;
        Ok(config)
    }

    fn check(&self) -> Result<(), Error> {
        if !self.serves() {
            return Ok(());
        }
        if !(self.url.starts_with("https://") || of_this_computer(&self.url)) || self.url.contains(['?', '#', '@', ' ']) {
            return Err(refuse("url must be the https://... address of /a2a, without a query or a user"));
        }
        if self.name.is_empty() || self.description.is_empty() {
            return Err(refuse("needs name and description: the agent card shows them"));
        }
        let all: Vec<&String> = self.agents.iter().chain(&self.reads).chain(&self.writes).collect();
        if all.len() > MOST_SKILLS {
            return Err(refuse(format_args!("agents, routes and writes name at most {MOST_SKILLS} together")));
        }
        for (at, name) in all.iter().enumerate() {
            if all[..at].contains(name) {
                return Err(refuse(format_args!("{name} is named twice in agents, routes and writes. Keep one")));
            }
        }
        Ok(())
    }
}

/// Whether the public address is plain HTTP to this computer.
fn of_this_computer(url: &str) -> bool {
    ["http://localhost", "http://127.0.0.1"].iter().any(|start| {
        url.strip_prefix(start).is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
    })
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs(PLACE, args)?)
    }
}

#[cfg(test)]
mod address {
    use super::of_this_computer;

    #[test]
    fn a_name_that_only_starts_like_this_computer_is_another_one() {
        for good in ["http://localhost", "http://localhost:8/a2a", "http://127.0.0.1/a2a"] {
            assert!(of_this_computer(good), "{good}");
        }
        for bad in ["http://localhost.evil.com/a2a", "http://127.0.0.1.evil.com", "https://localhost"] {
            assert!(!of_this_computer(bad), "{bad}");
        }
    }
}
