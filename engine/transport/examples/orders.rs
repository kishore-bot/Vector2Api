//! Orders API in the native lane: no Python runs. Also the `vector2-native`
//! server of the speed test.
//!
//! orders --addr 127.0.0.1:8443 --cert server.crt --key server.key
//!
//! SIGTERM or Ctrl+C drains. A second signal stops at once. The exit code is
//! 1 when running requests were cut off.

use std::error::Error;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use tokio::signal::unix::{SignalKind, signal};
use v2_router::{Param, QuerySchema};
use v2_runtime::native::{ListQuery, MemoryTable};
use v2_runtime::{App, Route};
use v2_schema::Value;
use v2_security::{Caller, StaticTokens};
use v2_transport::{Http3, Limits, Listen, Tls, Transport};

fn orders() -> Result<App, v2_runtime::BuildError> {
    let rows = |tenant: &str| {
        [(2, "Two"), (1, "One")]
            .map(|(id, name)| {
                vec![
                    Value::Int(id),
                    Value::Text(format!("{tenant} {name}").into()),
                ]
            })
            .to_vec()
    };
    let table = MemoryTable::new(&["id", "customer_name"], vec![rows("Blue"), rows("Green")]);
    let tokens = StaticTokens::new(&[
        ("demo-blue", Caller { id: 0, tenant: 0 }),
        ("demo-green", Caller { id: 1, tenant: 1 }),
    ]);
    App::new(vec![
        Route::list("/v1/orders", ListQuery::new(Arc::new(table), 0))
            .bearer(Arc::new(tokens))
            .query(QuerySchema::new(vec![
                Param::int("limit", 1, 2).or(Value::Int(2)),
            ])),
    ])
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode, Box<dyn Error>> {
    let (mut addr, mut cert, mut key) = (None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args.next().ok_or("missing value after flag")?;
        match flag.as_str() {
            "--addr" => addr = Some(value.parse::<SocketAddr>()?),
            "--cert" => cert = Some(PathBuf::from(value)),
            "--key" => key = Some(PathBuf::from(value)),
            other => return Err(format!("unknown flag {other}").into()),
        }
    }
    let tls = Tls::from_pem_files(
        &cert.ok_or("--cert required")?,
        &key.ok_or("--key required")?,
    )?;
    let mut server = Http3 {
        listen: Listen::On(addr.ok_or("--addr required")?),
        tls,
        limits: Limits::default(),
    }
    .serve(Arc::new(orders()?))?;
    println!("listening on https://{} (HTTP/3 only)", server.addr());

    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let report = loop {
        tokio::select! {
            report = server.finished() => break report?,
            _ = term.recv() => server.stop(),
            _ = int.recv() => server.stop(),
        }
    };
    println!("stopped, {} requests cut off", report.cut_off);
    Ok(ExitCode::from(u8::from(report.cut_off > 0)))
}
