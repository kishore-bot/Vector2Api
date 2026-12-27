//! `v2-load ADDRESS CA_FILE SECONDS CLIENTS`: signs up, adds rows, then sends every
//! scenario over HTTP/3, HTTP/2 and HTTP/1.1. Prints one JSON line for each and
//! ends with 1 when a scenario sent nothing or got a wrong answer.

mod mix;
mod wire;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use http::Method;
use serde_json::{Value, json};

use mix::{ALL, Data, Scenario, Want, request, step};
use wire::{Connection, Protocol, Result, Target};

/// HTTP/3 is the default transport, so it gets twice the time.
const PROTOCOLS: [(Protocol, u32); 3] =
    [(Protocol::Http3, 2), (Protocol::Http2, 1), (Protocol::Http1, 1)];
const SEEDED: u64 = 400;
/// How long a start of the server may take.
const START: Duration = Duration::from_secs(120);

#[derive(Default)]
struct Count {
    sent: u64,
    errors: u64,
    example: String,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("v2-load: {error}");
            ExitCode::from(1)
        }
    }
}

async fn run(args: &[String]) -> Result<bool> {
    let [addr, ca, seconds, clients] = args else {
        return Err("usage: v2-load ADDRESS CA_FILE SECONDS CLIENTS".into());
    };
    let target = Target::new(addr, ca)?;
    let seconds: u64 = seconds.parse()?;
    let clients: u64 = clients.parse()?;
    if seconds == 0 || clients == 0 {
        return Err("SECONDS and CLIENTS must be above 0".into());
    }
    let data = prepare(&target).await?;
    let mut good = true;
    for (protocol, weight) in PROTOCOLS {
        for scenario in ALL {
            let length = Duration::from_secs(seconds * u64::from(weight));
            let count = drive(&target, protocol, scenario, clients, length, &data).await?;
            good &= count.sent > count.errors && count.errors == 0;
            println!(
                "{}",
                json!({"protocol": protocol.name(), "scenario": format!("{scenario:?}"),
                    "requests": count.sent, "errors": count.errors, "example": count.example})
            );
        }
    }
    Ok(good)
}

/// One request that must succeed.
async fn ask(connection: &mut Connection, request: http::Request<bytes::Bytes>, status: u16) -> Result<Value> {
    connection.ready().await;
    let answer = connection.send(request).await?;
    Want { status: http::StatusCode::from_u16(status)?, text: "" }
        .check_status(answer.status())
        .map_err(|e| format!("{e}: {}", String::from_utf8_lossy(answer.body())))?;
    Ok(serde_json::from_slice(answer.body())?)
}

/// Waits for the server, makes the account and adds the rows.
async fn prepare(target: &Target) -> Result<Data> {
    let began = Instant::now();
    let mut connection = loop {
        match Connection::open(target, Protocol::Http2).await {
            Ok(connection) => break connection,
            Err(error) if began.elapsed() > START => return Err(error),
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    };
    let account = json!({"username": "trainer", "password": "training only: a long pass phrase"});
    let sign_up = request(Method::POST, "/auth/sign-up", "", Some(account.to_string().into()))?;
    connection.ready().await;
    let answer = connection.send(sign_up).await?;
    let tokens: Value = serde_json::from_slice(answer.body())?;
    let token = tokens["access_token"]
        .as_str()
        .ok_or_else(|| format!("sign-up gave no access_token: status {}", answer.status()))?
        .to_owned();
    let mut orders = Vec::new();
    for n in 0..SEEDED {
        let body = mix::order(n).to_string().into();
        let row = ask(&mut connection, request(Method::POST, "/orders", &token, Some(body))?, 201).await?;
        orders.push(row["id"].as_u64().ok_or("an added order has no id")?);
    }
    Ok(Data { token, orders, sheet: mix::sheet() })
}

async fn drive(
    target: &Target,
    protocol: Protocol,
    scenario: Scenario,
    clients: u64,
    length: Duration,
    data: &Data,
) -> Result<Count> {
    let end = Instant::now() + length;
    let mut tasks = tokio::task::JoinSet::new();
    for client in 0..clients {
        let (target, data) = (target.clone(), data.clone());
        tasks.spawn(async move {
            let mut count = Count::default();
            let mut connection = Connection::open(&target, protocol).await?;
            let mut n = client;
            while Instant::now() < end {
                let (request, want) = step(scenario, n, &data)?;
                if !connection.ready().await {
                    connection = Connection::open(&target, protocol).await?;
                }
                let answer = tokio::time::timeout(Duration::from_secs(60), connection.send(request));
                let failed = match answer.await {
                    Ok(Ok(answer)) => want.check(&answer).err(),
                    Ok(Err(error)) => {
                        connection = Connection::open(&target, protocol).await?;
                        Some(error)
                    }
                    Err(_) => return Err("no answer within 60 s".into()),
                };
                count.sent += 1;
                if let Some(error) = failed {
                    count.errors += 1;
                    count.example = error.to_string();
                }
                n += clients;
            }
            Ok::<Count, Box<dyn std::error::Error + Send + Sync>>(count)
        });
    }
    let mut all = Count::default();
    while let Some(done) = tasks.join_next().await {
        let one = done??;
        all.sent += one.sent;
        all.errors += one.errors;
        if !one.example.is_empty() {
            all.example = one.example;
        }
    }
    Ok(all)
}
