//! `v2-heavy-load ADDRESS CA MANIFEST OUT SECONDS CALM RATE CLIENTS`
//!
//! Mixed work of ten tenants against the app of `bench/heavy/make.py`: 70 % reads,
//! 20 % writes, 5 % lists of 100, 3 % bodies of 100 kB, 2 % slow clients. Each quiet
//! tenant sends RATE requests a second over CLIENTS connections. The tenant t0 sends
//! the same until CALM seconds and then ten times as much. Every answer is checked.
//! Ends with 0 when it ran; `report.py` judges the lines in OUT.

// The connection of the training client; not all of it is used here.
#[allow(dead_code)]
#[path = "../../../release/load/src/wire.rs"]
mod wire;

mod app;
mod client;
mod reads;
mod setup;
mod slow;
mod stats;
mod writes;

use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until};

use client::{Call, Client, Shared};
use stats::{Outcome, Stats, now};
use wire::{Result, Target};

const LOUD: usize = 10;
/// A client that is later than this gives up the planned sends that it lost.
const LATE: Duration = Duration::from_secs(1);
/// Longer than the seconds of `@cached` in the made app.
const CACHE: Duration = Duration::from_secs(8);

#[derive(Clone, Copy)]
struct Plan {
    seconds: u64,
    calm: u64,
    rate: f64,
    clients: usize,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("v2-heavy-load: {error}");
            ExitCode::from(1)
        }
    }
}

async fn run(args: &[String]) -> Result<()> {
    let [addr, ca, manifest, out, seconds, calm, rate, clients] = args else {
        return Err("usage: v2-heavy-load ADDRESS CA MANIFEST OUT SECONDS CALM RATE CLIENTS".into());
    };
    let plan = Plan { seconds: seconds.parse()?, calm: calm.parse()?, rate: rate.parse()?, clients: clients.parse()? };
    if plan.clients == 0 || plan.rate <= 0.0 {
        return Err("RATE and CLIENTS must be above 0".into());
    }
    let target = Target::new(addr, ca)?;
    let app = app::Manifest::read(manifest)?;
    let (tokens, seeded) = setup::prepare(&target, &app).await?;
    let shared = Arc::new(Shared {
        added: app.features.iter().map(|_| Mutex::default()).collect(),
        unknown: app.features.iter().map(|_| AtomicU64::new(0)).collect(),
        next: AtomicU64::new(1000),
        stats: Stats::new(out)?,
        target,
        app,
        seeded,
        tokens,
    });
    let start = Instant::now();
    shared.stats.line(&json!({"type": "start", "t": now(), "seconds": plan.seconds, "calm": plan.calm,
        "rate": plan.rate, "clients": plan.clients, "tenants": shared.app.tenants}));
    let mut clients = JoinSet::new();
    for tenant in 0..shared.app.tenants {
        let loud = if tenant == 0 { LOUD } else { 1 };
        for at in 0..plan.clients * loud {
            let client = Client::new(shared.clone(), tenant, at, plan.clients);
            let from = if at < plan.clients { 0 } else { plan.calm };
            clients.spawn(drive(client, plan, start, from));
        }
    }
    let ticker = tokio::spawn(tick(shared.clone(), start));
    let mut owners = Vec::new();
    while let Some(done) = clients.join_next().await {
        owners.push(done?);
    }
    ticker.abort();
    shared.stats.tick();
    shared.stats.window();
    verify(&shared, owners).await;
    Ok(())
}

async fn tick(shared: Arc<Shared>, start: Instant) {
    let mut second = 0;
    loop {
        second += 1;
        sleep_until(start + Duration::from_secs(second)).await;
        shared.stats.tick();
        if second % 10 == 0 {
            shared.stats.window();
        }
    }
}

/// Sends on a fixed schedule. The time of a request counts from when it was planned,
/// so a server that stops is seen in the numbers.
async fn drive(mut client: Client, plan: Plan, start: Instant, from: u64) -> Client {
    let every = Duration::from_secs_f64(plan.clients as f64 / plan.rate);
    let end = start + Duration::from_secs(plan.seconds);
    let offset = every.mul_f64(client.draw(1000) as f64 / 1000.0);
    let mut planned = start + Duration::from_secs(from) + offset;
    let mut slow = JoinSet::new();
    while planned < end {
        sleep_until(planned).await;
        if planned.elapsed() > LATE {
            let lost = planned.elapsed().as_nanos() / every.as_nanos().max(1);
            client.shared.stats.missed(client.loud, lost as u64);
            planned = Instant::now();
        }
        match client.draw(100) {
            0..70 => client.read(planned).await,
            70..90 => client.write(planned).await,
            90..95 => client.list(planned).await,
            95..98 => client.big(planned).await,
            _ => {
                slow.spawn(slow::run(client.shared.clone(), client.tenant));
            }
        }
        while slow.try_join_next().is_some() {}
        planned += every;
    }
    while slow.join_next().await.is_some() {}
    client
}

/// Every row that a client owns holds what was confirmed last.
async fn verify(shared: &Arc<Shared>, owners: Vec<Client>) {
    sleep(CACHE).await;
    let (mut checked, mut wrong, mut unread) = (0u64, 0u64, 0u64);
    for mut client in owners {
        let token = client.clerk();
        let owned = std::mem::take(&mut client.owned);
        // Every one it kept: a write that is lost on an older row counts too.
        for row in owned.iter().rev() {
            let name = &shared.app.features[row.feature].name;
            let send = Call::get(format!("/{name}/{}", row.id), &token);
            match client.send(&send).await {
                Ok(answer) if answer.status == 200 => {
                    checked += 1;
                    let found: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
                    if !row.titles.iter().any(|t| found["title"] == t.as_str()) {
                        wrong += 1;
                        let detail = format!("confirmed {:?}, read {}", row.titles, found["title"]);
                        shared.stats.example(Outcome::Wrong, "read after the run", 200, &detail);
                    }
                }
                Ok(answer) => {
                    unread += 1;
                    let detail = String::from_utf8_lossy(&answer.body).into_owned();
                    shared.stats.example(Outcome::Wrong, "read after the run", answer.status, &detail);
                }
                Err(why) => {
                    unread += 1;
                    shared.stats.example(Outcome::Transport, "read after the run", 0, &why);
                }
            }
        }
    }
    let named = |values: Vec<Value>| -> serde_json::Map<String, Value> {
        shared.app.features.iter().map(|f| f.name.clone()).zip(values).collect()
    };
    let added = shared.added.iter().map(|ids| json!(*ids.lock().unwrap_or_else(PoisonError::into_inner)));
    let unknown = shared.unknown.iter().map(|n| json!(n.load(Ordering::Relaxed)));
    shared.stats.line(&json!({"type": "end", "t": now(), "checked": checked, "wrong": wrong, "unread": unread,
        "added": named(added.collect()), "unknown": named(unknown.collect())}));
}
