//! The module `compression`: gzip, zstd and brotli. The engine decides whether an
//! answer is compressed; this module only does the work.
//!
//! The cells (the contract with the engine):
//!
//! - `web.encode/1` args: `[TEXT coding, INT level, BYTES body]`, where `coding` is
//!   `gzip`, `br` or `zstd`. Answer: `BYTES`. It runs on the calling thread, so the
//!   engine asks it for small bodies only.
//! - `web.encode_later/1`: the same, on a thread of the module.

mod codec;

use std::sync::Arc;

use tokio::sync::Semaphore;
use v2_sdk::{Args, Call, Error, Host, Module, NoSettings, Reply, Service, Work};

/// Bodies that are compressed at the same time, each on a thread of its own.
const THREADS: usize = 4;

/// The module. The settings of `[compression]` are read by the engine.
pub struct Compression;

impl Module for Compression {
    type Settings = NoSettings;
    /// A place for each thread. It is held until the work ends, also when
    /// nobody waits for the result any more.
    type Instance = Arc<Semaphore>;

    const NAME: &'static str = "compression";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const RUNNING: usize = THREADS;
    /// Bodies that may wait. More are refused, and go out as they are.
    const WAITING: usize = 12;
    const SERVICES: &'static [Service<Arc<Semaphore>>] = &[
        Service::now("web.encode/1", now),
        Service::later("web.encode_later/1", later),
    ];

    fn open(_settings: NoSettings, _host: &Host) -> Result<Arc<Semaphore>, Error> {
        Ok(Arc::new(Semaphore::new(THREADS)))
    }
}

/// `[coding, level, body]`
fn read(args: Args<'_>) -> Result<(codec::Coding, i64, &[u8]), Error> {
    let coding = codec::Coding::named(args.text(0)?)?;
    Ok((coding, args.int(1)?, args.bytes(2)?))
}

fn now(_: &Arc<Semaphore>, args: Args<'_>) -> Result<Reply, Error> {
    let (coding, level, body) = read(args)?;
    codec::encode(coding, level, body).map(Reply::Bytes)
}

fn later(call: Call<Arc<Semaphore>>) -> Work {
    Box::pin(async move {
        let (coding, level, body) = read(call.args()?)?;
        let body = body.to_vec();
        let stopped = || Error::failed("encode", "the compression did not finish");
        let slots = Arc::clone(call.instance());
        let place = slots.acquire_owned().await.map_err(|_| stopped())?;
        let work = tokio::task::spawn_blocking(move || {
            let _place = place;
            codec::encode(coding, level, &body)
        });
        work.await.map_err(|_| stopped())?.map(Reply::Bytes)
    })
}

v2_sdk::export_module!(Compression);
