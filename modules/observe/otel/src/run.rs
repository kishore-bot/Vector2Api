//! Two loops on the thread of the module: one reads `engine.pulse/1` into the
//! queue, one sends it. A slow collector holds up only the second one.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ring::rand::SystemRandom;
use tokio::sync::oneshot;
use v2_client::Request;
use v2_observe_wire::{About, Batch};
use v2_sdk::{Error, Level, Reply, Val};

use crate::metrics::{self, Times};
use crate::proto::{self, Message};
use crate::queue::Queue;
use crate::{State, names, traces};

const READ_EVERY: Duration = Duration::from_millis(250);
const PAGE: usize = 1000;
const PAGES: usize = 16;
/// The time of the last export at a stop.
const LAST: Duration = Duration::from_secs(2);
/// The longest wait after a failure.
const LONGEST: Duration = Duration::from_secs(30);
/// One warning in this time.
const QUIET: Duration = Duration::from_secs(60);

pub(crate) struct Shared {
    pub(crate) queue: Queue,
    about: About,
    cursor: u64,
    lost: u64,
    sent: u64,
    failed: u64,
    start_ns: u64,
    instance: String,
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX))
}

impl Shared {
    pub(crate) fn new(queue: usize) -> Result<Self, Error> {
        let id: [u8; 16] = traces::random(&SystemRandom::new());
        Ok(Self {
            queue: Queue::new(queue),
            about: About::default(),
            cursor: 0,
            lost: 0,
            sent: 0,
            failed: 0,
            start_ns: now_ns(),
            instance: id.iter().map(|byte| format!("{byte:02x}")).collect(),
        })
    }

    /// An accepted batch of `spans`, of which the collector rejected some.
    pub(crate) fn count_accepted(&mut self, spans: u64, rejected: u64) {
        let rejected = rejected.min(spans);
        self.sent += spans - rejected;
        self.failed += rejected;
    }

    pub(crate) fn status(&self) -> [u64; 4] {
        [self.sent, self.failed, self.queue.dropped, self.queue.len() as u64]
    }
}

/// What a collector's answer means for the batch.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Sent,
    /// Bad data or a refusal: sending it again would end the same way.
    Refused,
    /// Try again, after this long at least.
    Later(Option<Duration>),
}

/// The retry rules of OTLP/HTTP.
pub(crate) fn verdict(status: u16, retry_after: Option<&str>) -> Verdict {
    match status {
        200..=299 => Verdict::Sent,
        408 | 429 | 502 | 503 | 504 => {
            let seconds = retry_after.and_then(|value| value.trim().parse::<u64>().ok());
            Verdict::Later(seconds.map(|seconds| Duration::from_secs(seconds.min(300))))
        }
        _ => Verdict::Refused,
    }
}

/// The verdict, and the spans the collector says it rejected from an accepted batch.
async fn post(state: &State, signal: &str, body: Vec<u8>) -> (Verdict, u64) {
    let mut request = Request::post(format!("{}/v1/{signal}", state.config.endpoint));
    let kind = ("content-type".to_owned(), "application/x-protobuf".to_owned());
    for (name, value) in std::iter::once(&kind).chain(&state.config.headers) {
        request = match request.header(name, value) {
            Ok(request) => request,
            Err(_) => return (Verdict::Refused, 0),
        };
    }
    match state.client.send(request.body(body)).await {
        Ok(mut response) => {
            let verdict = verdict(response.status(), response.header("retry-after"));
            // Read to the end, so the connection is used again.
            let answer = response.body().read_all(1 << 16).await;
            let rejected = answer.map_or(0, |answer| proto::rejected(&answer));
            (verdict, rejected)
        }
        Err(_) => (Verdict::Later(None), 0),
    }
}

/// The attributes of this process. The name is `[app] name`.
fn resource(state: &State, shared: &Shared) -> Vec<u8> {
    let mut resource = Message::default();
    let name = if shared.about.app.is_empty() { "app" } else { &shared.about.app };
    resource.text(1, names::SERVICE, name);
    resource.text(1, names::INSTANCE, &shared.instance);
    resource.text(1, names::ENVIRONMENT, &state.config.flavor);
    resource.0
}

/// Sends the spans that wait. `Err` says how long to wait before the next try.
async fn send_traces(state: &State) -> Result<(), Option<Duration>> {
    loop {
        let (batch, resource) = {
            let mut shared = state.shared();
            let batch = shared.queue.take(state.config.batch);
            (batch, resource(state, &shared))
        };
        if batch.is_empty() {
            return Ok(());
        }
        let body = proto::request(&resource, |scope| batch.iter().for_each(|span| scope.bytes(2, span)));
        let (verdict, rejected) = post(state, "traces", body).await;
        match verdict {
            // A rejected part of an accepted batch is never sent again.
            Verdict::Sent => state.shared().count_accepted(batch.len() as u64, rejected),
            Verdict::Refused => {
                state.shared().failed += batch.len() as u64;
                return Err(None);
            }
            Verdict::Later(wait) => {
                state.shared().queue.back(batch);
                return Err(wait);
            }
        }
    }
}

/// Sends the totals. They add up, so a failed send is made good by the next one.
async fn send_metrics(state: &State) -> Result<(), Option<Duration>> {
    let body = {
        let shared = state.shared();
        if shared.about.totals.is_empty() {
            return Ok(());
        }
        let times = Times { start_ns: shared.start_ns, now_ns: now_ns() };
        proto::request(&resource(state, &shared), |scope| {
            let about = &shared.about;
            let lost = shared.lost + about.dropped;
            metrics::write(scope, &times, &about.bounds_ns, &about.totals, lost, shared.queue.dropped);
        })
    };
    match post(state, "metrics", body).await.0 {
        Verdict::Sent => Ok(()),
        Verdict::Refused => Err(None),
        Verdict::Later(wait) => Err(wait),
    }
}

/// The wait after `failures` sends in a row that failed.
pub(crate) fn backoff(every: Duration, failures: u32) -> Duration {
    let doubled = Duration::from_secs(1 << failures.min(5));
    doubled.min(LONGEST).max(every)
}

/// Sends until `stop` is dropped. A send that began is finished.
async fn sender(state: Arc<State>, mut stop: oneshot::Receiver<()>) {
    let mut failures = 0_u32;
    let mut asked: Option<Duration> = None;
    let mut warned: Option<tokio::time::Instant> = None;
    loop {
        let wait = match failures {
            0 => state.config.every,
            _ => backoff(state.config.every, failures),
        };
        tokio::select! {
            _ = &mut stop => return,
            () = tokio::time::sleep(wait.max(asked.take().unwrap_or_default())) => {}
        }
        let mut results = Vec::with_capacity(2);
        if state.config.traces {
            results.push(send_traces(&state).await);
        }
        if state.config.metrics {
            results.push(send_metrics(&state).await);
        }
        match results.into_iter().find_map(Result::err) {
            None => failures = 0,
            Some(later) => {
                failures = failures.saturating_add(1);
                asked = later;
                if warned.is_none_or(|at| at.elapsed() >= QUIET) {
                    let [sent, failed, dropped, waiting] = state.shared().status();
                    state.host.log(
                        Level::Warn,
                        &format!(
                            "otel: the collector did not take an export. Spans: {sent} sent, {failed} \
                             refused, {dropped} dropped, {waiting} waiting. Check [otel] endpoint and headers."
                        ),
                    );
                    warned = Some(tokio::time::Instant::now());
                }
            }
        }
    }
}

/// One ask. `Ok(true)`: more records wait. `Err(Some)`: never ask again, and why.
/// `Err(None)`: not running yet.
async fn read_once(state: &State, random: &SystemRandom) -> Result<bool, Option<String>> {
    let cursor = i64::try_from(state.shared().cursor).unwrap_or(0);
    let args = Val::list([Val::from(cursor), Val::from(PAGE as i64)]);
    let value = match state.engine.ask(args).await {
        Ok(Reply::Value(value)) => value,
        Ok(_) => return Err(Some("engine.pulse/1 gave no value. Update vector2api.".to_owned())),
        Err(error) => return Err((error.code() == "E_PULSE_OFF").then(|| error.message().to_owned())),
    };
    let batch = Batch::read(value).map_err(|error| Some(error.message().to_owned()))?;
    let mut shared = state.shared();
    shared.cursor = batch.last;
    shared.lost += batch.lost;
    let more = batch.records.len() == PAGE;
    if state.config.traces {
        for record in &batch.records {
            for span in traces::spans(record, random) {
                shared.queue.push(span);
            }
        }
    }
    shared.about = batch.about;
    Ok(more)
}

/// Runs until `drained` ends, when the requests of the app are over: then what
/// they left is read and sent once more. `drop` of the work stops both loops.
pub(crate) async fn run(state: Arc<State>, drained: impl Future<Output = ()>) {
    let random = SystemRandom::new();
    let (mut sending, mut stop_sending) = (None, None);
    tokio::pin!(drained);
    loop {
        tokio::select! {
            () = &mut drained => break,
            () = tokio::time::sleep(READ_EVERY) => {}
        }
        for _ in 0..PAGES {
            match read_once(&state, &random).await {
                Ok(more) => {
                    // Only a process that serves exports; a command process never does.
                    sending.get_or_insert_with(|| {
                        let (stop, stopped) = oneshot::channel();
                        stop_sending = Some(stop);
                        tokio::task::spawn_local(sender(Arc::clone(&state), stopped))
                    });
                    if !more {
                        break;
                    }
                }
                Err(Some(why)) => return state.host.log(Level::Warn, &format!("otel: nothing is exported: {why}")),
                Err(None) => break,
            }
        }
    }
    let Some(sending) = sending else { return };
    let last = async {
        for _ in 0..PAGES {
            if !matches!(read_once(&state, &random).await, Ok(true)) {
                break;
            }
        }
        // A send that runs is finished, then the last one goes.
        drop(stop_sending);
        let _ = sending.await;
        if state.config.traces {
            let _ = send_traces(&state).await;
        }
        if state.config.metrics {
            let _ = send_metrics(&state).await;
        }
    };
    if tokio::time::timeout(LAST, last).await.is_err() {
        state.host.log(Level::Warn, "otel: the last export did not end within 2 s; spans are lost");
    }
}
