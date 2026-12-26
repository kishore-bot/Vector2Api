//! `vector2 pulse [--follow] [--json]`: reads the files of the running workers.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::Duration;

use serde::Serialize;
use v2_observe_wire::Counts;
use v2_sdk::{Call, Reply, Val, Work};

use crate::State;
use crate::report::{self, Numbers};
use crate::snapshot::{Brief, FORMAT, Snapshot, now_ms};
use crate::store;
use crate::text;

const HELP: &str = "vector2 pulse [--follow] [--json]\n  Requests, errors and times of the app that runs from this folder, as this user.\n  --follow  one line for each kept request and one for each second, until Ctrl+C\n  --json    the same as JSON\n";
const NONE: &str = "No running app found here. It must run from this folder, as this user, with [pulse] enabled = true and the module pulse in use.\n";

/// The workers as they are now.
pub(crate) fn snapshots(state: &State) -> Vec<Snapshot> {
    let now = now_ms();
    let mut found = store::read(&state.config.folder, now);
    let own = state.collected();
    if own.serving {
        let own = own.snapshot(now);
        found.retain(|one| one.pid != own.pid);
        found.push(own);
    }
    found
}

fn answer(code: i64, text: String) -> Reply {
    Reply::Value(Val::list([Val::from(code), Val::from(text)]))
}

/// `pulse.command/1`: `[entry, folder, words, flavor]`, answers `[exit, text]`.
pub(crate) fn service(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let words = call.args()?.list(2)?;
        let (mut follow, mut json) = (false, false);
        for at in 0..words.len() {
            match words.text(at)? {
                "--follow" => follow = true,
                "--json" => json = true,
                "--help" | "-h" => return Ok(answer(0, HELP.to_owned())),
                other => return Ok(answer(2, format!("error: unknown word {other}\n{HELP}"))),
            }
        }
        if !state.config.enabled {
            let message = "error: vector.toml [pulse] enabled is not true, so nothing is recorded\n";
            return Ok(answer(1, message.to_owned()));
        }
        if follow {
            self::follow(state, json).await;
            return Ok(answer(0, String::new()));
        }
        let workers = snapshots(state);
        if workers.is_empty() {
            return Ok(answer(1, format!("error: {NONE}")));
        }
        let report = report::of(&workers, now_ms());
        Ok(match json {
            true => answer(0, serde_json::to_string(&report).unwrap_or_default() + "\n"),
            false => answer(0, text::report(&report)),
        })
    })
}

#[derive(Serialize)]
struct RequestLine<'a> {
    format: u32,
    r#type: &'static str,
    worker: u32,
    #[serde(flatten)]
    request: &'a Brief,
}

#[derive(Serialize)]
struct SecondLine {
    format: u32,
    r#type: &'static str,
    time_ms: u64,
    workers: usize,
    per_second: f64,
    lost: u64,
    /// Kept requests since the line before that this view did not show.
    missed: u64,
    #[serde(flatten)]
    numbers: Numbers,
}

/// What the line before saw of one worker.
struct Seen {
    sequence: u64,
    written_ms: u64,
    counts: Counts,
}

fn all(worker: &Snapshot) -> Counts {
    let mut counts = Counts::default();
    worker.totals.iter().for_each(|total| counts.add(&total.counts));
    counts
}

/// The lines of one second. The first reading of a worker only marks where it is,
/// and a file that did not change is left for the next second.
fn frame(seen: &mut BTreeMap<u32, Seen>, workers: &[Snapshot], json: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let (mut delta, mut rate) = (Counts::default(), 0.0);
    let (mut missed, mut changed) = (0, workers.is_empty());
    for worker in workers {
        if seen.get(&worker.pid).is_some_and(|before| before.written_ms == worker.written_ms) {
            continue;
        }
        changed = true;
        let counts = all(worker);
        let newest = worker.recent.last().map_or(0, |one| one.sequence);
        if let Some(before) = seen.get(&worker.pid) {
            // The numbers of a worker's records follow each other.
            let oldest = worker.recent.first().map_or(0, |one| one.sequence);
            missed += oldest.saturating_sub(before.sequence + 1);
            for request in worker.recent.iter().filter(|one| one.sequence > before.sequence) {
                let line = RequestLine { format: FORMAT, r#type: "request", worker: worker.pid, request };
                lines.push(match json {
                    true => serde_json::to_string(&line).unwrap_or_default(),
                    false => text::request(request),
                });
            }
            let came = counts.since(&before.counts);
            let time = worker.written_ms.saturating_sub(before.written_ms);
            if time > 0 {
                rate += came.requests() as f64 * 1000.0 / time as f64;
            }
            delta.add(&came);
        }
        let sequence = newest.max(seen.get(&worker.pid).map_or(0, |one| one.sequence));
        seen.insert(worker.pid, Seen { sequence, written_ms: worker.written_ms, counts });
    }
    if !changed {
        return lines;
    }
    let bounds = workers.first().map_or(&[][..], |one| &one.bounds_ns);
    let second = SecondLine {
        format: FORMAT,
        r#type: "second",
        time_ms: now_ms(),
        workers: workers.len(),
        per_second: rate,
        lost: workers.iter().map(|one| one.lost).sum(),
        missed,
        numbers: Numbers::of(&delta, bounds),
    };
    lines.push(match json {
        true => serde_json::to_string(&second).unwrap_or_default(),
        false if workers.is_empty() => NONE.trim_end().to_owned(),
        false => format!("-- {:.1} a second: {}", second.per_second, text::numbers(&second.numbers)),
    });
    lines
}

/// Writes until Ctrl+C cancels the call, or the reader of the output leaves.
async fn follow(state: &State, json: bool) {
    let mut seen = BTreeMap::new();
    loop {
        let lines = frame(&mut seen, &snapshots(state), json);
        let mut out = io::stdout().lock();
        let written = lines.iter().try_for_each(|line| writeln!(out, "{line}")).and_then(|()| out.flush());
        drop(out);
        if written.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
