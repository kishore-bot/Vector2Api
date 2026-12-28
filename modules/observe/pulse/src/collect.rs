//! The loop of one worker: reads `engine.pulse/1`, keeps the numbers, writes its file.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use v2_observe_wire::{Batch, Counts};
use v2_sdk::{AsyncHost, Level, Reply, Val};

use crate::State;
use crate::history::History;
use crate::snapshot::{Brief, FORMAT, Snapshot, now_ms};
use crate::store;

const EVERY: Duration = Duration::from_millis(500);
/// Records of one ask, and asks in one round: the rest waits for the next round.
const PAGE: usize = 1000;
const PAGES: usize = 8;
/// The newest records that a worker shows.
pub(crate) const RECENT: usize = 200;

/// What this worker has read.
pub(crate) struct Collected {
    pid: u32,
    started_ms: u64,
    cursor: u64,
    /// The engine answered at least once: the app serves.
    pub(crate) serving: bool,
    lost: u64,
    latest: Batch,
    seen: BTreeMap<(String, String, u16), Counts>,
    history: History,
    pub(crate) cache: Option<[u64; 3]>,
    recent: VecDeque<Brief>,
    /// `[written_ms, cpu_ns]` of the last file.
    pub(crate) cpu_written: Option<[u64; 2]>,
}

impl Collected {
    pub(crate) fn new(pid: u32) -> Self {
        Self {
            pid,
            started_ms: now_ms(),
            cursor: 0,
            serving: false,
            lost: 0,
            latest: Batch::default(),
            seen: BTreeMap::new(),
            history: History::default(),
            cache: None,
            recent: VecDeque::new(),
            cpu_written: None,
        }
    }

    /// Takes one answer of the engine. Says whether more records wait.
    pub(crate) fn take(&mut self, mut batch: Batch, now_ms: u64) -> bool {
        self.serving = true;
        self.cursor = batch.last;
        self.lost += batch.lost;
        let more = batch.records.len() == PAGE;
        for record in batch.records.drain(..) {
            if self.recent.len() == RECENT {
                self.recent.pop_front();
            }
            self.recent.push_back(Brief::of(record));
        }
        for total in &batch.about.totals {
            let seen = self.seen.entry((total.method.clone(), total.route.clone(), total.status)).or_default();
            let delta = total.counts.since(seen);
            if delta.requests() > 0 {
                self.history.add(now_ms / 1000, total, &delta);
                *seen = total.counts.clone();
            }
        }
        self.latest = batch;
        more
    }

    pub(crate) fn snapshot(&self, now_ms: u64) -> Snapshot {
        let about = &self.latest.about;
        Snapshot {
            format: FORMAT,
            pid: self.pid,
            started_ms: self.started_ms,
            written_ms: now_ms,
            app: about.app.clone(),
            sample_every: about.sample_every,
            slow_ms: about.slow_ms,
            lost: self.lost + about.dropped,
            in_flight: self.latest.in_flight,
            memory_bytes: self.latest.memory_bytes,
            cpu_ns: self.latest.cpu_ns,
            cpu_before: self.cpu_written,
            cache: self.cache,
            rate_fallbacks: self.latest.rate_fallbacks,
            bounds_ns: about.bounds_ns.clone(),
            totals: about.totals.clone(),
            minute: self.history.minute(now_ms / 1000),
            series: self.history.series(now_ms / 1000),
            recent: self.recent.iter().cloned().collect(),
        }
    }

    pub(crate) fn cursor(&self) -> u64 {
        self.cursor
    }
}

/// One ask. `Ok(true)`: more records wait. `Err(Some)`: never ask again, and why.
/// `Err(None)`: not running yet.
async fn read_once(state: &State) -> Result<bool, Option<String>> {
    let cursor = state.collected().cursor();
    let args = Val::list([Val::from(i64::try_from(cursor).unwrap_or(0)), Val::from(PAGE as i64)]);
    match state.engine.ask(args).await {
        Ok(Reply::Value(value)) => match Batch::read(value) {
            Ok(batch) => Ok(state.collected().take(batch, now_ms())),
            Err(error) => Err(Some(error.message().to_owned())),
        },
        Ok(_) => Err(Some("engine.pulse/1 gave no value. Update vector2api.".to_owned())),
        // Off is final; "not running" passes when the server starts.
        Err(error) => Err((error.code() == "E_PULSE_OFF").then(|| error.message().to_owned())),
    }
}

/// Runs until the module closes, which drops it and with it the file.
pub(crate) async fn run(state: &State, call: &AsyncHost) {
    if !state.config.enabled {
        return;
    }
    let mut file = None;
    let mut written = 0;
    let mut told = false;
    loop {
        tokio::time::sleep(EVERY).await;
        let mut pages = 0;
        loop {
            match read_once(state).await {
                Ok(more) => {
                    pages += 1;
                    if !more || pages == PAGES {
                        break;
                    }
                }
                Err(Some(why)) => return state.host.log(Level::Warn, &format!("pulse: nothing is collected: {why}")),
                Err(None) => break,
            }
        }
        let serving = state.collected().serving;
        if serving {
            let counts = crate::counts::cache(state, call).await;
            state.collected().cache = counts;
        }
        let now = now_ms();
        // A command process never serves, so it never writes.
        if !state.collected().serving || now.saturating_sub(written) < 900 {
            continue;
        }
        let snapshot = state.collected().snapshot(now);
        let file = file.get_or_insert_with(|| store::Own::new(&state.config.folder, snapshot.pid));
        match file.write(&snapshot) {
            Ok(()) => {
                written = now;
                state.collected().cpu_written = snapshot.cpu_ns.map(|cpu| [now, cpu]);
            }
            Err(error) if !told => {
                told = true;
                let why = format!("pulse: cannot write .vector/pulse ({error}), so vector2 pulse sees nothing of this worker. Make the app folder writable for this user.");
                state.host.log(Level::Warn, &why);
            }
            Err(_) => {}
        }
    }
}
