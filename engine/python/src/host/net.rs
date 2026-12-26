//! The network thread, and what the asyncio thread holds of it.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, mpsc};
use std::thread::{Builder, JoinHandle};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use v2_server::{Host, OpenReader, Site, StatsReader};
use v2_transport::Stats;

use crate::bridge::inbox::{Inbox, Message};

pub(super) struct Net {
    pub addr: SocketAddr,
    pub stats: StatsReader,
    pub open: OpenReader,
    stop: UnboundedSender<()>,
    thread: JoinHandle<()>,
}

type Started = io::Result<(SocketAddr, StatsReader, OpenReader)>;

impl Net {
    /// Opens the port on a thread of its own. Waits until it is open.
    pub fn start(site: Site, inbox: Arc<Inbox>) -> io::Result<Self> {
        let (stop, stops) = unbounded_channel();
        let (started, result) = mpsc::channel();
        let thread = Builder::new()
            .name("vector2-net".into())
            .spawn(move || serve(site, stops, &started, &inbox))?;
        let died = |_| io::Error::other("the network thread died");
        let (addr, stats, open) = result.recv().map_err(died)??;
        Ok(Self {
            addr,
            stats,
            open,
            stop,
            thread,
        })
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
        let _ = self.thread.join();
        (self.stats)()
    }
}

fn serve(
    site: Site,
    mut stops: UnboundedReceiver<()>,
    started: &mpsc::Sender<Started>,
    inbox: &Arc<Inbox>,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = started.send(Err(error));
            return;
        }
    };
    // The engine services drive the calls to routes that wait, on this runtime.
    super::modules::attach_runtime(runtime.handle().clone());
    runtime.spawn(inbox.clone().announce());
    let cut_off = runtime.block_on(async {
        let host = match Host::start(site).await {
            Ok(host) => host,
            Err(error) => {
                let _ = started.send(Err(error));
                return None;
            }
        };
        let _ = started.send(Ok((host.addr(), host.stats(), host.open_connections())));
        let report = host.run(async || stops.recv().await.is_some()).await;
        Some(report.map_or(0, |report| report.cut_off))
    });
    // This drops every request that is left. Each queues its cancel message
    // before the last message.
    drop(runtime);
    if let Some(cut_off) = cut_off {
        inbox.push(Message::Stopped(cut_off));
    }
}
