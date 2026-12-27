//! The network thread, and what the asyncio thread holds of it. The thread and its
//! runtime start first, so modules can call into the app before the port is open.
//! The port opens when `open` is called, and never for an app that runs without one.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, mpsc};
use std::thread::{Builder, JoinHandle};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use v2_server::{Host, OpenReader, Site, StatsReader};
use v2_transport::Stats;

use crate::bridge::inbox::{Inbox, Message};

pub(super) struct Net {
    /// Taken by `open`.
    opener: Option<oneshot::Sender<Order>>,
    /// Set once the port is open.
    pub open: Option<Opened>,
    stop: UnboundedSender<()>,
    thread: JoinHandle<()>,
}

pub(super) struct Opened {
    pub addr: SocketAddr,
    pub stats: StatsReader,
    pub open: OpenReader,
}

type Started = io::Result<Opened>;

struct Order {
    site: Site,
    started: mpsc::Sender<Started>,
}

fn died<E>(_: E) -> io::Error {
    io::Error::other("the network thread died")
}

impl Net {
    /// Starts the thread and its runtime, without a port. Waits until the engine
    /// services have the runtime.
    pub fn spawn(inbox: Arc<Inbox>) -> io::Result<Self> {
        let (stop, stops) = unbounded_channel();
        let (opener, orders) = oneshot::channel();
        let (ready, running) = mpsc::channel();
        let thread = Builder::new()
            .name("vector2-net".into())
            .spawn(move || serve(orders, stops, &ready, &inbox))?;
        running.recv().map_err(died)??;
        Ok(Self {
            opener: Some(opener),
            open: None,
            stop,
            thread,
        })
    }

    /// Opens the port. Waits until it is open. Only the first call does it.
    pub fn open(&mut self, site: Site) -> io::Result<SocketAddr> {
        let again = || io::Error::other("the port of this server was opened before");
        let opener = self.opener.take().ok_or_else(again)?;
        let (started, result) = mpsc::channel();
        opener.send(Order { site, started }).map_err(died)?;
        let opened = result.recv().map_err(died)??;
        let addr = opened.addr;
        self.open = Some(opened);
        Ok(addr)
    }

    /// The first time what runs is finished, the second time it is cut off.
    pub fn stop(&self) {
        let _ = self.stop.send(());
    }

    /// Cuts off what is left, and gives the last numbers.
    pub fn close(self) -> Stats {
        self.stop();
        self.stop();
        drop(self.stop);
        drop(self.opener);
        let _ = self.thread.join();
        self.open.map_or_else(Stats::default, |open| (open.stats)())
    }
}

fn serve(
    orders: oneshot::Receiver<Order>,
    mut stops: UnboundedReceiver<()>,
    ready: &mpsc::Sender<io::Result<()>>,
    inbox: &Arc<Inbox>,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    // The engine services drive the calls to routes that wait, on this runtime.
    super::modules::attach_runtime(runtime.handle().clone());
    runtime.spawn(inbox.clone().announce());
    let _ = ready.send(Ok(()));
    let cut_off = runtime.block_on(async {
        let order = tokio::select! {
            biased;
            _ = stops.recv() => None,
            order = orders => order.ok(),
        };
        let Some(Order { site, started }) = order else {
            // No port. The runtime stays until `close`, so that work which still
            // runs can call into the app.
            inbox.push(Message::Stopped(0));
            while stops.recv().await.is_some() {}
            return 0;
        };
        let host = match Host::start(site).await {
            Ok(host) => host,
            Err(error) => {
                let _ = started.send(Err(error));
                return 0;
            }
        };
        let _ = started.send(Ok(Opened {
            addr: host.addr(),
            stats: host.stats(),
            open: host.open_connections(),
        }));
        let report = host.run(async || stops.recv().await.is_some()).await;
        report.map_or(0, |report| report.cut_off)
    });
    // This drops every request that is left. Each queues its cancel message
    // before the last message.
    drop(runtime);
    // Modules end their work after this and may still call routes of the app
    // (`engine.call/1`), so a fresh runtime drives those until `close`.
    let after = tokio::runtime::Builder::new_current_thread().enable_all().build();
    if let Ok(after) = &after {
        super::modules::attach_runtime(after.handle().clone());
    }
    // Also without a port, or when it could not open: `finished` must end.
    inbox.push(Message::Stopped(cut_off));
    if let Ok(after) = after {
        after.spawn(inbox.clone().announce());
        after.block_on(async { while stops.recv().await.is_some() {} });
    }
}
