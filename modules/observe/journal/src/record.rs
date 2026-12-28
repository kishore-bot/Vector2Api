//! What one process keeps and writes: the newest runs of its agents, or the
//! newest tool calls of a coding agent.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use v2_studio_format::{AgentRun, AgentStep, AgentsView, ToolAsk};

use crate::{FORMAT, files, name, now_ms, safe_text};

pub const MOST_RUNS: usize = 50;
pub const MOST_STEPS: usize = 200;
pub const MOST_CODING: usize = 200;
/// A file with a run at work is written again after this, so readers see it lives.
const BEAT_MS: u64 = 1_000;

#[derive(Default)]
struct Kept {
    runs: VecDeque<AgentRun>,
    next: u64,
    dirty: bool,
    written_ms: u64,
}

/// The runs of the agents in one worker.
pub struct Journal {
    app: PathBuf,
    file: String,
    /// Tells the ids of this process from those of another one.
    stamp: String,
    texts: bool,
    kept: Mutex<Kept>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn working(run: &AgentRun) -> bool {
    matches!(run.state.as_str(), "thinking" | "tool")
}

/// How a step ended.
#[derive(Default)]
pub struct Ended<'a> {
    pub status: &'a str,
    pub code: Option<&'a str>,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Journal {
    /// `texts`: also keep questions, answers and arguments (redacted and cut).
    pub fn new(app: impl Into<PathBuf>, texts: bool) -> Self {
        let app = app.into();
        files::prune(&app, "run-");
        let stamp = format!("{}-{}", std::process::id(), now_ms());
        let file = format!("run-{}.json", std::process::id());
        Self { app, file, stamp, texts, kept: Mutex::default() }
    }

    /// Without a database a run is named `m1`, `m2` in each worker again, so
    /// such a name gets the process added: two runs must not look like one.
    fn key(&self, id: &str) -> String {
        match id.strip_prefix('m') {
            Some(rest) if !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()) => {
                name(&format!("{id}-{}", self.stamp))
            }
            _ => name(id),
        }
    }

    fn change(&self, id: &str, change: impl FnOnce(&mut AgentRun)) {
        let id = self.key(id);
        let mut kept = lock(&self.kept);
        if let Some(run) = kept.runs.iter_mut().rev().find(|run| run.run == id) {
            change(run);
            run.updated_ms = now_ms();
            kept.dirty = true;
        }
    }

    /// A run that starts or goes on: its state is `thinking`.
    pub fn run(&self, id: &str, agent: &str) {
        let id = self.key(id);
        let mut kept = lock(&self.kept);
        kept.dirty = true;
        let now = now_ms();
        if let Some(run) = kept.runs.iter_mut().rev().find(|run| run.run == id) {
            "thinking".clone_into(&mut run.state);
            run.updated_ms = now;
            return;
        }
        if kept.runs.len() == MOST_RUNS {
            kept.runs.pop_front();
        }
        kept.runs.push_back(AgentRun {
            run: id,
            agent: name(agent),
            state: "thinking".to_owned(),
            started_ms: now,
            updated_ms: now,
            ..AgentRun::default()
        });
    }

    /// The state of a run, and what ended it.
    pub fn state(&self, id: &str, state: &str, limit: Option<&str>, error: Option<&str>) {
        self.change(id, |run| {
            state.clone_into(&mut run.state);
            run.limit = limit.map(name);
            run.error = error.map(name);
            // A cancelled request leaves its step open: nobody will end it.
            if matches!(state, "done" | "failed" | "stopped") {
                for step in run.steps.iter_mut().filter(|step| step.status == "running") {
                    "uncertain".clone_into(&mut step.status);
                    step.ms = Some(now_ms().saturating_sub(step.at_ms));
                }
            }
        });
    }

    pub fn tokens(&self, id: &str, input: u64, output: u64) {
        self.change(id, |run| (run.input_tokens, run.output_tokens) = (input, output));
    }

    pub fn question(&self, id: &str, text: &str) {
        if self.texts {
            let text = safe_text(text);
            self.change(id, |run| run.question = Some(text));
        }
    }

    pub fn answer(&self, id: &str, text: &str) {
        if self.texts {
            let text = safe_text(text);
            self.change(id, |run| run.answer = Some(text));
        }
    }

    /// Adds a step and gives its number. `status` "running" is ended with `end`.
    pub fn step(&self, id: &str, kind: &str, what: &str, status: &str, arguments: Option<&str>) -> u64 {
        let text = arguments.filter(|_| self.texts).map(safe_text);
        let number = {
            let mut kept = lock(&self.kept);
            kept.next += 1;
            kept.next
        };
        let step = AgentStep {
            id: number,
            kind: kind.to_owned(),
            name: name(what),
            status: status.to_owned(),
            at_ms: now_ms(),
            ms: (status != "running").then_some(0),
            text,
            ..AgentStep::default()
        };
        self.change(id, |run| {
            if run.steps.len() == MOST_STEPS {
                run.steps.remove(0);
                run.dropped_steps += 1;
            }
            run.steps.push(step);
        });
        number
    }

    pub fn end(&self, id: &str, number: u64, ended: &Ended<'_>) {
        self.change(id, |run| {
            if let Some(step) = run.steps.iter_mut().rev().find(|step| step.id == number) {
                ended.status.clone_into(&mut step.status);
                step.ms = Some(now_ms().saturating_sub(step.at_ms));
                step.code = ended.code.map(name);
                (step.input_tokens, step.output_tokens) = (ended.input_tokens, ended.output_tokens);
            }
        });
    }

    /// Writes when something changed, or a run is at work and the last write is old.
    ///
    /// # Errors
    /// The folder `.vector` cannot be written.
    pub fn flush(&self) -> io::Result<()> {
        // Held while writing, so an older view never lands after a newer one.
        let mut kept = lock(&self.kept);
        let now = now_ms();
        let beat = now.saturating_sub(kept.written_ms) >= BEAT_MS && kept.runs.iter().any(working);
        if !kept.dirty && !beat {
            return Ok(());
        }
        let view = AgentsView {
            format: FORMAT,
            written_ms: now,
            agents: kept.runs.iter().cloned().collect(),
            coding: Vec::new(),
        };
        files::write(&self.app, &self.file, &view)?;
        (kept.dirty, kept.written_ms) = (false, now);
        Ok(())
    }
}

/// The tool calls of one MCP server process for coding agents.
pub struct Coding {
    app: PathBuf,
    file: String,
    asked: Mutex<VecDeque<ToolAsk>>,
}

impl Coding {
    pub fn new(app: impl Into<PathBuf>) -> Self {
        let file = format!("coding-{}.json", std::process::id());
        Self { app: app.into(), file, asked: Mutex::default() }
    }

    /// Keeps one call and writes the file. `tool` must be a name of our own list.
    ///
    /// # Errors
    /// The folder `.vector` cannot be written.
    pub fn asked(&self, tool: &str, at_ms: u64, ok: bool) -> io::Result<()> {
        let mut asked = lock(&self.asked);
        if asked.is_empty() {
            files::prune(&self.app, "coding-");
        }
        if asked.len() == MOST_CODING {
            asked.pop_front();
        }
        asked.push_back(ToolAsk { tool: name(tool), at_ms, ms: now_ms().saturating_sub(at_ms), ok });
        let view = AgentsView {
            format: FORMAT,
            written_ms: now_ms(),
            agents: Vec::new(),
            coding: asked.iter().cloned().collect(),
        };
        files::write(&self.app, &self.file, &view)
    }
}
