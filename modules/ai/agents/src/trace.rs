//! What a run does, told to the journal that Vector Studio and `vector2 pulse
//! --agents` read. Without `[pulse]` every call here is one look and nothing.
//! Only names, times, numbers and codes; the journal keeps a text only with
//! `[pulse] agent_texts`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use v2_agent_journal::{Ended, Journal};
use v2_sdk::Error;

use crate::core::Core;
use crate::memo::{Run, State};

/// Shown for a name that no tool of the agent has.
pub(crate) const UNKNOWN_TOOL: &str = "unknown tool";
const EVERY: Duration = Duration::from_millis(300);

/// Writes what changed, until the module closes.
pub(crate) async fn serve(core: Arc<Core>) {
    let Some(journal) = core.journal.get() else { return };
    let mut told = false;
    loop {
        tokio::time::sleep(EVERY).await;
        if let Err(error) = journal.flush()
            && !std::mem::replace(&mut told, true)
        {
            core.warn(&format!(
                "agents: cannot write .vector/pulse/agents ({error}), so agent runs are not shown. \
                 Make the app folder writable for this user."
            ));
        }
    }
}

/// One go of a run in this worker.
pub(crate) struct Trace<'a> {
    journal: Option<&'a Journal>,
    id: String,
    /// The run ended in a known way; a cancelled request never gets there.
    closed: AtomicBool,
    limit: std::sync::Mutex<(Option<&'static str>, Option<String>)>,
}

fn count(number: i64) -> u64 {
    u64::try_from(number).unwrap_or(0)
}

impl<'a> Trace<'a> {
    pub(crate) fn begin(journal: Option<&'a Journal>, run: &Run) -> Self {
        if let Some(journal) = journal {
            journal.run(&run.id, &run.agent);
            journal.question(&run.id, &run.body.question);
        }
        let id = journal.map_or_else(String::new, |_| run.id.clone());
        Self { journal, id, closed: AtomicBool::new(false), limit: Default::default() }
    }

    pub(crate) fn model(&self) -> u64 {
        self.journal.map_or(0, |journal| {
            journal.state(&self.id, "thinking", None, None);
            journal.step(&self.id, "model", "model", "running", None)
        })
    }

    pub(crate) fn tool(&self, name: &str, arguments: &str) -> u64 {
        self.journal.map_or(0, |journal| {
            journal.state(&self.id, "tool", None, None);
            journal.step(&self.id, "tool", name, "running", Some(arguments))
        })
    }

    pub(crate) fn ended(&self, step: u64, status: &str, code: Option<&str>) {
        if let Some(journal) = self.journal {
            journal.end(&self.id, step, &Ended { status, code, ..Ended::default() });
        }
    }

    pub(crate) fn answered(&self, step: u64, input: i64, output: i64) {
        if let Some(journal) = self.journal {
            let ended = Ended { status: "done", code: None, input_tokens: count(input), output_tokens: count(output) };
            journal.end(&self.id, step, &ended);
        }
    }

    /// The totals of the run so far, only of answers that came.
    pub(crate) fn tokens(&self, input: i64, output: i64) {
        if let Some(journal) = self.journal {
            journal.tokens(&self.id, count(input), count(output));
        }
    }

    /// A result that the next model call gets shorter than it is stored.
    pub(crate) fn cut(&self, tool: &str) {
        if let Some(journal) = self.journal {
            journal.step(&self.id, "result", tool, "cut", None);
        }
    }

    /// A call that the guard did not let through.
    pub(crate) fn guard(&self, tool: &str, status: &str) {
        if let Some(journal) = self.journal {
            journal.step(&self.id, "guard", tool, status, None);
        }
    }

    pub(crate) fn asked(&self, tool: &str, arguments: &str) {
        if let Some(journal) = self.journal {
            journal.step(&self.id, "approval", tool, "asked", Some(arguments));
        }
    }

    pub(crate) fn limit(&self, name: &'static str) {
        self.limit.lock().unwrap_or_else(std::sync::PoisonError::into_inner).0 = Some(name);
    }

    pub(crate) fn error(&self, code: &str) {
        self.limit.lock().unwrap_or_else(std::sync::PoisonError::into_inner).1 = Some(code.to_owned());
    }

    /// The state that the run has now, written at once.
    pub(crate) fn finish(&self, done: Result<&Run, &Error>) {
        let Some(journal) = self.journal else { return };
        self.closed.store(true, Relaxed);
        match done {
            Ok(run) => {
                let (limit, error) = self.limit.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                if run.state == State::Done {
                    journal.answer(&self.id, &run.body.answer);
                }
                journal.state(&self.id, shown(run.state), limit, error.as_deref());
            }
            Err(error) => journal.state(&self.id, "failed", None, Some(error.code())),
        }
        // The loop of `serve` tries again and says why it cannot.
        let _ = journal.flush();
    }
}

impl Drop for Trace<'_> {
    fn drop(&mut self) {
        if let Some(journal) = self.journal
            && !self.closed.load(Relaxed)
        {
            journal.state(&self.id, "stopped", None, None);
            let _ = journal.flush();
        }
    }
}

fn shown(state: State) -> &'static str {
    match state {
        State::Done => "done",
        State::Failed => "failed",
        State::Waiting | State::Approved | State::Declined => "waiting",
        // Another request took it over, or it was stopped.
        State::Running | State::Stopped => "stopped",
    }
}

/// A yes or a no was given; the run goes on only when its user resumes it.
pub(crate) fn decided(journal: Option<&Journal>, run: &Run, yes: bool) {
    let Some(journal) = journal else { return };
    let Some(call) = run.pending() else { return };
    journal.run(&run.id, &run.agent);
    let status = if yes { "approved" } else { "declined" };
    let name = crate::memo::written(&call.name);
    journal.step(&run.id, "approval", &name, status, None);
    journal.state(&run.id, "waiting", None, None);
    let _ = journal.flush();
}

pub(crate) fn stopped(journal: &Journal, run: &Run) {
    journal.run(&run.id, &run.agent);
    journal.tokens(&run.id, count(run.body.input), count(run.body.output));
    journal.state(&run.id, "stopped", None, None);
    let _ = journal.flush();
}
