//! What happened: counts and a histogram of latency for the quiet tenants and the
//! loud one. A line each second (`tick`, with the histograms) and every ten (`window`).

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

/// Each bucket is 5 % wider than the one before. `report.py` uses the same base.
const BASE: f64 = 1.05;
const EXAMPLES: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Outcome {
    Ok,
    /// 503 or 504 with `Retry-After`: right while the database is away.
    Away,
    /// 503 or 504 without it.
    AwayBare,
    /// 502: the server does not know whether the commit happened. Right only while
    /// the database goes away.
    Uncertain,
    /// Another 5xx.
    Server,
    /// A status or a body that is not the expected one.
    Wrong,
    /// No answer: a closed connection or the time limit of the client.
    Transport,
    /// 429.
    Limited,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Away => "away",
            Self::AwayBare => "away_no_retry_after",
            Self::Uncertain => "uncertain",
            Self::Server => "server_error",
            Self::Wrong => "wrong",
            Self::Transport => "transport",
            Self::Limited => "limited",
        }
    }
}

#[derive(Default)]
struct Group {
    outcomes: BTreeMap<Outcome, u64>,
    hist: BTreeMap<u32, u64>,
    /// Planned sends that were given up because the client was over a second late.
    missed: u64,
}

impl Group {
    fn add(&mut self, other: &Self) {
        for (key, count) in &other.outcomes {
            *self.outcomes.entry(*key).or_default() += count;
        }
        for (key, count) in &other.hist {
            *self.hist.entry(*key).or_default() += count;
        }
        self.missed += other.missed;
    }
}

#[derive(Default)]
struct Inner {
    /// The quiet tenants, then the loud one.
    second: [Group; 2],
    window: [Group; 2],
    examples: BTreeMap<(String, Outcome), u32>,
    out: Option<std::fs::File>,
}

pub struct Stats(Mutex<Inner>);

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// The latency in milliseconds at a share of the histogram, or null without one.
fn percentile(hist: &BTreeMap<u32, u64>, share: f64) -> Value {
    let total: u64 = hist.values().sum();
    let wanted = (total as f64 * share).ceil() as u64;
    let mut seen = 0;
    for (bucket, count) in hist {
        seen += count;
        if seen >= wanted {
            return json!((BASE.powf(f64::from(*bucket) + 0.5) / 10.0).round() / 100.0);
        }
    }
    Value::Null
}

impl Stats {
    pub fn new(path: &str) -> std::io::Result<Self> {
        let out = Some(std::fs::File::create(path)?);
        Ok(Self(Mutex::new(Inner { out, ..Inner::default() })))
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn line(&self, value: &Value) {
        if let Some(out) = &mut self.inner().out {
            let _ = writeln!(out, "{value}");
        }
    }

    /// `micros` is None for a slow client: its time says nothing about the server.
    pub fn count(&self, loud: bool, outcome: Outcome, micros: Option<u128>) {
        let mut inner = self.inner();
        let group = &mut inner.second[usize::from(loud)];
        *group.outcomes.entry(outcome).or_default() += 1;
        if let Some(micros) = micros {
            let bucket = ((micros.max(1) as f64).ln() / BASE.ln()) as u32;
            *group.hist.entry(bucket).or_default() += 1;
        }
    }

    pub fn missed(&self, loud: bool, slots: u64) {
        self.inner().second[usize::from(loud)].missed += slots;
    }

    /// The first few of each kind of fault of each route, with what came.
    pub fn example(&self, outcome: Outcome, route: &str, status: u16, detail: &str) {
        let line = json!({"type": "fault", "t": now(), "outcome": outcome.name(), "route": route,
            "status": status, "detail": detail.chars().take(300).collect::<String>()});
        {
            let mut inner = self.inner();
            let seen = inner.examples.entry((route.to_owned(), outcome)).or_default();
            *seen += 1;
            if *seen > EXAMPLES {
                return;
            }
        }
        self.line(&line);
    }

    pub fn tick(&self) {
        let mut groups = Map::new();
        {
            let mut inner = self.inner();
            for (at, name) in ["quiet", "loud"].into_iter().enumerate() {
                let second = std::mem::take(&mut inner.second[at]);
                let hist: Map<String, Value> =
                    second.hist.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                let counts: Map<String, Value> =
                    second.outcomes.iter().map(|(k, v)| (k.name().to_owned(), json!(v))).collect();
                groups.insert(name.into(), json!({"n": counts, "hist": hist, "missed": second.missed}));
                inner.window[at].add(&second);
            }
        }
        self.line(&json!({"type": "tick", "t": now(), "groups": groups}));
    }

    pub fn window(&self) {
        let mut all = Group::default();
        for group in &mut self.inner().window {
            all.add(&std::mem::take(group));
        }
        let requests: u64 = all.outcomes.values().sum();
        let errors: Map<String, Value> = all
            .outcomes
            .iter()
            .filter(|(k, _)| **k != Outcome::Ok)
            .map(|(k, v)| (k.name().to_owned(), json!(v)))
            .collect();
        let line = json!({"type": "window", "t": now(), "requests": requests,
            "p50_ms": percentile(&all.hist, 0.50), "p99_ms": percentile(&all.hist, 0.99),
            "errors": errors, "missed": all.missed});
        println!("{line}");
        self.line(&line);
    }
}
