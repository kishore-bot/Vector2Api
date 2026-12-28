//! `vector2 pulse [--follow] [--json]`: reads the files of the running workers.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::Duration;

use v2_observe_wire::Counts;
use v2_sdk::{Call, Reply, Val, Work};
use v2_studio_format::{FORMAT, Pulse, RequestLine, SecondLine, WorkerLine};

use crate::State;
use crate::report::{self, Numbers};
use crate::snapshot::{Brief, Snapshot, now_ms, percent};
use crate::store;
use crate::text;

const HELP: &str = "vector2 pulse [--follow] [--json] [--agents]\n  Requests, errors and times of the app that runs from this folder, as this user.\n  --follow  one line for each kept request and one for each second, until Ctrl+C\n  --json    the same as JSON\n  --agents  what the agents of the app did; in dev also the tools coding agents asked\n";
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
        let (mut follow, mut json, mut agents) = (false, false, false);
        for at in 0..words.len() {
            match words.text(at)? {
                "--follow" => follow = true,
                "--json" => json = true,
                "--agents" => agents = true,
                "--help" | "-h" => return Ok(answer(0, HELP.to_owned())),
                other => return Ok(answer(2, format!("error: unknown word {other}\n{HELP}"))),
            }
        }
        if !state.config.enabled {
            let message = "error: vector.toml [pulse] enabled is not true, so nothing is recorded\n";
            return Ok(answer(1, message.to_owned()));
        }
        if agents {
            if follow {
                return Ok(answer(2, format!("error: --agents has no --follow\n{HELP}")));
            }
            let coding = call.args()?.text(3)? == "dev";
            let view = v2_agent_journal::read(&state.config.folder, coding);
            return Ok(answer(0, match json {
                true => serde_json::to_string(&view).unwrap_or_default() + "\n",
                false => crate::agents_text::view(&view),
            }));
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

/// What the line before saw of one worker.
pub(crate) struct Seen {
    sequence: u64,
    written_ms: u64,
    counts: Counts,
    started_ms: u64,
    cpu_ns: Option<u64>,
    /// Kept while the file of the worker does not change, so the sum holds.
    cpu_percent: Option<f64>,
}

fn all(worker: &Snapshot) -> Counts {
    let mut counts = Counts::default();
    worker.totals.iter().for_each(|total| counts.add(&total.counts));
    counts
}

/// The lines of one second. The first reading of a worker only marks where it is,
/// and a file that did not change is left for the next second.
pub(crate) fn frame(seen: &mut BTreeMap<u32, Seen>, workers: &[Snapshot], json: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let (mut delta, mut rate) = (Counts::default(), 0.0);
    let (mut missed, mut changed) = (0, workers.is_empty());
    for worker in workers {
        if seen.get(&worker.pid).is_some_and(|before| before.written_ms == worker.written_ms) {
            continue;
        }
        changed = true;
        let mut cpu_percent = None;
        let counts = all(worker);
        let newest = worker.recent.last().map_or(0, |one| one.sequence);
        if let Some(before) = seen.get(&worker.pid) {
            // The numbers of a worker's records follow each other.
            let oldest = worker.recent.first().map_or(0, |one| one.sequence);
            missed += oldest.saturating_sub(before.sequence + 1);
            for request in worker.recent.iter().filter(|one| one.sequence > before.sequence) {
                lines.push(match json {
                    true => written(Some(request_line(worker.pid, request)), None),
                    false => text::request(request),
                });
            }
            let came = counts.since(&before.counts);
            let time = worker.written_ms.saturating_sub(before.written_ms);
            if time > 0 {
                rate += came.requests() as f64 * 1000.0 / time as f64;
            }
            delta.add(&came);
            // A process number that was used again is another process.
            cpu_percent = before
                .cpu_ns
                .filter(|_| before.started_ms == worker.started_ms)
                .zip(worker.cpu_ns)
                .and_then(|(old, new)| percent([before.written_ms, old], [worker.written_ms, new]));
        }
        let sequence = newest.max(seen.get(&worker.pid).map_or(0, |one| one.sequence));
        let (started_ms, cpu_ns) = (worker.started_ms, worker.cpu_ns);
        seen.insert(worker.pid, Seen { sequence, written_ms: worker.written_ms, counts, started_ms, cpu_ns, cpu_percent });
    }
    if !changed {
        return lines;
    }
    let bounds = workers.first().map_or(&[][..], |one| &one.bounds_ns);
    let numbers = Numbers::of(&delta, bounds);
    let per_worker: Vec<WorkerLine> = workers
        .iter()
        .map(|worker| WorkerLine {
            pid: worker.pid,
            started_ms: worker.started_ms,
            cpu_percent: seen.get(&worker.pid).and_then(|one| one.cpu_percent),
            memory_bytes: worker.memory_bytes,
        })
        .collect();
    let cpu_percent = per_worker.iter().filter_map(|one| one.cpu_percent).reduce(|sum, one| sum + one);
    let second = SecondLine {
        time_ms: now_ms(),
        workers: u32::try_from(workers.len()).unwrap_or(u32::MAX),
        requests: numbers.requests,
        errors: numbers.errors,
        client_errors: numbers.client_errors,
        cancelled: numbers.cancelled,
        slow: numbers.slow,
        per_second: rate,
        p50_ms: numbers.p50_ms,
        p95_ms: numbers.p95_ms,
        p99_ms: numbers.p99_ms,
        in_flight: report::sum(workers.iter().map(|one| one.in_flight)),
        memory_bytes: report::sum(workers.iter().map(|one| one.memory_bytes)),
        lost: workers.iter().map(|one| one.lost).sum(),
        missed,
        cpu_percent,
        per_worker,
    };
    lines.push(match json {
        true => written(None, Some(second)),
        false if workers.is_empty() => NONE.trim_end().to_owned(),
        false => format!(
            "-- {rate:.1} a second: {}{}",
            text::numbers(&numbers),
            text::live(second.in_flight, second.memory_bytes, second.cpu_percent)
        ),
    });
    lines
}

/// One line of `--json`, in the form that editors read.
fn written(request: Option<RequestLine>, second: Option<SecondLine>) -> String {
    serde_json::to_string(&Pulse { format: FORMAT, request, second }).unwrap_or_default()
}

fn request_line(worker: u32, one: &Brief) -> RequestLine {
    RequestLine {
        worker,
        method: one.method.clone(),
        route: one.route.clone(),
        status: one.status,
        time_ms: one.ms,
        outcome: one.outcome.clone(),
        slow: one.slow,
        ended_ms: one.time_ms,
        request_id: one.request_id.clone(),
        parts: one.parts.clone(),
    }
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
