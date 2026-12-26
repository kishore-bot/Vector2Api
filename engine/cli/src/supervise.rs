//! The loop of `vector2 dev`: start a version, let it load, swap it in, and
//! start again when a file changes. The old version serves until the new one
//! has loaded, so a mistake in the code does not stop the server.

use std::future::Future;
use std::time::Instant;

use tokio::sync::mpsc::Receiver;
use v2_server::Signals;

use crate::dev::{self, Plan};
use crate::texts;
use crate::version::Version;

/// Why the loop stops waiting, or stops.
pub enum Break {
    Change(Vec<String>),
    Stop,
    Fail(String),
}

/// Where the loop hears about file changes and Ctrl+C.
pub struct Events {
    changes: Receiver<Vec<String>>,
    signals: Signals,
}

impl Events {
    pub fn new(changes: Receiver<Vec<String>>, signals: Signals) -> Self {
        Self { changes, signals }
    }

    /// Runs `work` until it ends. A change or a stop request ends the wait first.
    async fn until<T>(&mut self, work: impl Future<Output = T>) -> Result<T, Break> {
        tokio::select! {
            value = work => Ok(value),
            broke = self.interrupted() => Err(broke),
        }
    }

    async fn interrupted(&mut self) -> Break {
        tokio::select! {
            batch = self.changes.recv() => match batch {
                Some(names) => Break::Change(names),
                None => Break::Fail("the file watcher stopped".into()),
            },
            _ = self.signals.next() => Break::Stop,
        }
    }
}

/// Runs until Ctrl+C (`Ok`), or until something cannot go on (`Err`).
pub async fn supervise(plan: &Plan, events: &mut Events) -> Result<(), String> {
    let mut old = None;
    let mut port = plan.port;
    let outcome = loop {
        let broke = match round(plan, events, &mut old, &mut port).await {
            Ok(()) => {
                println!("Nothing is running. Waiting for a change");
                events.interrupted().await
            }
            Err(broke) => broke,
        };
        match broke {
            Break::Change(names) => {
                for name in names {
                    println!("change {name}");
                }
            }
            Break::Stop => break Ok(()),
            Break::Fail(message) => break Err(message),
        }
    };
    if let Some(mut version) = old.take() {
        version.stop().await;
    }
    outcome
}

/// One start: Ok when nothing runs any more, Err when a change or a stop came first.
async fn round(
    plan: &Plan,
    events: &mut Events,
    old: &mut Option<Version>,
    port: &mut Option<u16>,
) -> Result<(), Break> {
    let began = Instant::now();
    let mut new = events
        .until(Version::start(plan))
        .await?
        .map_err(Break::Fail)?;
    let loaded = events.until(new.says("loaded")).await;
    if !matches!(loaded, Ok(Some(_))) {
        new.stop().await;
        loaded?;
        if let Some(previous) = old.as_mut()
            && previous.is_running()
        {
            println!("The version before this one is still running");
        }
    } else {
        if let Some(mut previous) = old.take() {
            previous.stop().await;
        }
        new.tell(&go_line(*port)).await;
        *old = Some(new);
        let current = old.as_mut().expect("the new version was just put in");
        let answer = events.until(current.says("ready")).await?;
        if let Some(url) = answer {
            if *port == Some(0) {
                *port = port_of(&url).or(*port);
            }
            let seconds = began.elapsed().as_secs_f64();
            let tcp_off = dev::http_tcp_off(&plan.folder);
            println!("{}", texts::ready_line(&url, seconds, tcp_off));
        }
    }
    if let Some(current) = old.as_mut() {
        events.until(current.exited()).await?;
    }
    Ok(())
}

fn go_line(port: Option<u16>) -> String {
    match port {
        Some(port) => format!("go {port}"),
        None => "go".into(),
    }
}

/// The port at the end of `https://host:port`.
fn port_of(url: &str) -> Option<u16> {
    url.rsplit(':').next()?.trim_end_matches('/').parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{go_line, port_of};

    #[test]
    fn port_is_read_from_the_url() {
        assert_eq!(port_of("https://localhost:8443"), Some(8443));
        assert_eq!(port_of("https://[::1]:9000/"), Some(9000));
        assert_eq!(port_of("https://localhost"), None);
        assert_eq!(go_line(None), "go");
        assert_eq!(go_line(Some(80)), "go 80");
    }
}
