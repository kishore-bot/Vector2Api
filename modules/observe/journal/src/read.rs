//! The files of all writers as one view.

use std::collections::HashMap;
use std::path::Path;

use v2_studio_format::{AgentRun, AgentsView};

use crate::record::{MOST_CODING, MOST_RUNS, MOST_STEPS};
use crate::{FORMAT, files, now_ms};

/// A writer with a run at work writes each second: older than this, it has ended.
const STALE_MS: u64 = 5_000;

/// The parts of one run that several workers wrote, such as before and after an
/// approval. The head of the newest part wins.
fn join(mut old: AgentRun, mut new: AgentRun) -> AgentRun {
    if old.updated_ms > new.updated_ms {
        std::mem::swap(&mut old, &mut new);
    }
    new.started_ms = new.started_ms.min(old.started_ms);
    // The totals only grow; a part that asked no model knows none.
    new.input_tokens = new.input_tokens.max(old.input_tokens);
    new.output_tokens = new.output_tokens.max(old.output_tokens);
    new.dropped_steps += old.dropped_steps;
    new.question = new.question.or(old.question);
    new.answer = new.answer.or(old.answer);
    new.steps.append(&mut old.steps);
    new.steps.sort_by_key(|step| (step.at_ms, step.id));
    let over = new.steps.len().saturating_sub(MOST_STEPS);
    new.steps.drain(..over);
    new.dropped_steps += over as u64;
    new
}

/// The newest runs of all workers, the newest first. `coding` also lists the
/// tool calls of coding agents, which only `dev` shows.
pub fn read(app: &Path, coding: bool) -> AgentsView {
    let now = now_ms();
    let mut view = AgentsView { format: FORMAT, written_ms: now, ..AgentsView::default() };
    let mut runs: HashMap<String, AgentRun> = HashMap::new();
    for mut file in files::all(app) {
        let ended = file.written_ms + STALE_MS < now;
        for mut run in file.agents.drain(..) {
            if ended && matches!(run.state.as_str(), "thinking" | "tool") {
                "lost".clone_into(&mut run.state);
                for step in run.steps.iter_mut().filter(|step| step.status == "running") {
                    "uncertain".clone_into(&mut step.status);
                }
            }
            let run = match runs.remove(&run.run) {
                Some(other) => join(other, run),
                None => run,
            };
            runs.insert(run.run.clone(), run);
        }
        if coding {
            view.coding.append(&mut file.coding);
        }
    }
    view.agents = runs.into_values().collect();
    view.agents.sort_by(|a, b| (b.started_ms, &b.run).cmp(&(a.started_ms, &a.run)));
    view.agents.truncate(MOST_RUNS);
    view.coding.sort_by_key(|ask| std::cmp::Reverse(ask.at_ms));
    view.coding.truncate(MOST_CODING);
    view
}
