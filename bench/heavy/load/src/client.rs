//! One client: its tenant, its token, a kept connection and the rows that it made.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, header};
use serde_json::Value;

use crate::app::Manifest;
use crate::stats::{Outcome, Stats};
use crate::wire::{Connection, Protocol, Result, Target};

/// Longer than the request deadline of the server (30 s).
const TIMEOUT: Duration = Duration::from_secs(35);
/// The rows of one client that it changes and reads again.
const OWNED: usize = 32;

/// A row that this client made. `titles` has two entries after a change with an
/// unknown end: the old one and the new one.
#[derive(Clone)]
pub struct Owned {
    pub feature: usize,
    pub id: u64,
    pub titles: Vec<String>,
}

pub struct Shared {
    pub target: Target,
    pub app: Manifest,
    pub stats: Stats,
    /// The seeded rows: `[tenant][feature]` gives (id, n). They never change.
    pub seeded: Vec<Vec<Vec<(u64, u64)>>>,
    /// The token of the clerk and of the viewer of each tenant.
    pub tokens: Vec<(String, String)>,
    /// Numbers of rows and uploads: each is used once.
    pub next: AtomicU64,
    /// For each feature: the ids of the new rows that the server confirmed, and the
    /// number of writes of new rows with an unknown end.
    pub added: Vec<Mutex<Vec<u64>>>,
    pub unknown: Vec<AtomicU64>,
}

impl Shared {
    pub fn confirmed(&self, feature: usize, id: u64) {
        self.added[feature].lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(id);
    }

    pub fn number(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }
}

pub struct Answer {
    pub status: u16,
    pub body: Bytes,
    pub retry_after: bool,
}

/// What to send. `extra` is one more header.
pub struct Call<'a> {
    pub method: Method,
    pub path: String,
    pub token: &'a str,
    pub content_type: &'a str,
    pub extra: Option<(&'static str, String)>,
    pub body: Bytes,
}

impl<'a> Call<'a> {
    pub fn get(path: String, token: &'a str) -> Self {
        Self { method: Method::GET, path, token, content_type: "", extra: None, body: Bytes::new() }
    }

    pub fn json(method: Method, path: String, token: &'a str, body: &Value) -> Self {
        let body = Bytes::from(body.to_string());
        Self { method, path, token, content_type: "application/json", extra: None, body }
    }

    fn request(&self) -> Result<Request<Bytes>> {
        let mut request = Request::builder().method(self.method.clone()).uri(&self.path);
        if !self.token.is_empty() {
            request = request.header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        }
        if !self.content_type.is_empty() {
            request = request.header(header::CONTENT_TYPE, self.content_type);
        }
        if let Some((name, value)) = &self.extra {
            request = request.header(*name, value);
        }
        Ok(request.body(self.body.clone())?)
    }
}

pub struct Client {
    pub shared: Arc<Shared>,
    pub tenant: usize,
    pub loud: bool,
    pub protocol: Protocol,
    connection: Option<Connection>,
    pub owned: Vec<Owned>,
    seed: u64,
}

impl Client {
    /// `each`: the connections of a quiet tenant.
    pub fn new(shared: Arc<Shared>, tenant: usize, at: usize, each: usize) -> Self {
        let protocol = protocol(tenant, at, each);
        let seed = (tenant as u64 * 1009 + at as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        Self { shared, tenant, loud: tenant == 0, protocol, connection: None, owned: Vec::new(), seed }
    }

    /// xorshift: the same client draws the same numbers in each run.
    pub fn draw(&mut self, below: u64) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed % below.max(1)
    }

    pub fn clerk(&self) -> String {
        self.shared.tokens[self.tenant].0.clone()
    }

    pub fn viewer(&self) -> String {
        self.shared.tokens[self.tenant].1.clone()
    }

    pub fn own(&mut self, row: Owned) {
        if self.owned.len() == OWNED {
            self.owned.remove(0);
        }
        self.owned.push(row);
    }

    /// The answer, or why there is none. A broken connection is opened again next time.
    pub async fn send(&mut self, send: &Call<'_>) -> std::result::Result<Answer, String> {
        let request = send.request().map_err(|e| e.to_string())?;
        let done = tokio::time::timeout(TIMEOUT, async {
            let usable = match &mut self.connection {
                Some(connection) => connection.ready().await,
                None => false,
            };
            if !usable {
                self.connection = Some(Connection::open(&self.shared.target, self.protocol).await?);
                if let Some(connection) = &mut self.connection {
                    connection.ready().await;
                }
            }
            let connection = self.connection.as_mut().ok_or("no connection")?;
            connection.send(request).await
        })
        .await;
        match done {
            Ok(Ok(response)) => Ok(Answer {
                status: response.status().as_u16(),
                retry_after: response.headers().contains_key(header::RETRY_AFTER),
                body: response.into_body(),
            }),
            Ok(Err(error)) => {
                self.connection = None;
                // With the cause: "http2 error" alone does not say who ended it.
                Err(format!("{error:?}"))
            }
            Err(_) => {
                self.connection = None;
                Err("no answer in 35 s".into())
            }
        }
    }

    /// Sends, judges the status and then the body with `check`. Counts it with the time
    /// since `planned`. Gives the answer only when all is right.
    pub async fn ask<F>(
        &mut self, route: &str, send: &Call<'_>, status: u16, planned: tokio::time::Instant, check: F,
    ) -> (Outcome, Option<Answer>)
    where
        F: FnOnce(&[u8]) -> std::result::Result<(), String>,
    {
        let sent = self.send(send).await;
        let micros = Some(planned.elapsed().as_micros());
        let (outcome, code, detail) = judge(&sent, status, check);
        self.shared.stats.count(self.loud, outcome, micros);
        if outcome != Outcome::Ok {
            self.shared.stats.example(outcome, route, code, &detail);
        }
        (outcome, sent.ok().filter(|_| outcome == Outcome::Ok))
    }
}

/// The kind of an answer, its status and, for a fault, what came.
pub fn judge<F>(sent: &std::result::Result<Answer, String>, status: u16, check: F) -> (Outcome, u16, String)
where
    F: FnOnce(&[u8]) -> std::result::Result<(), String>,
{
    let answer = match sent {
        Ok(answer) => answer,
        Err(why) => return (Outcome::Transport, 0, why.clone()),
    };
    let text = || String::from_utf8_lossy(&answer.body[..answer.body.len().min(300)]).into_owned();
    let outcome = match answer.status {
        503 | 504 if answer.retry_after => Outcome::Away,
        503 | 504 => Outcome::AwayBare,
        502 => Outcome::Uncertain,
        500..=599 => Outcome::Server,
        429 => Outcome::Limited,
        found if found == status => match check(&answer.body) {
            Ok(()) => return (Outcome::Ok, found, String::new()),
            Err(why) => return (Outcome::Wrong, found, why),
        },
        _ => Outcome::Wrong,
    };
    (outcome, answer.status, text())
}

/// Six of ten over HTTP/2, three over HTTP/1.1, one over HTTP/3.
fn protocol(tenant: usize, at: usize, each: usize) -> Protocol {
    // Numbered over the tenants: the four of one alone would never pass 3, and
    // no quiet tenant would speak HTTP/2.
    match (tenant * each + at) % 10 {
        0 => Protocol::Http3,
        1..=3 => Protocol::Http1,
        _ => Protocol::Http2,
    }
}

#[cfg(test)]
mod tests {
    use super::{Protocol, protocol};

    #[test]
    fn the_quiet_tenants_have_the_mix_that_is_said() {
        // Ten tenants with four connections each, as `run.sh` starts them.
        let all: Vec<Protocol> =
            (0..10).flat_map(|tenant| (0..4).map(move |at| protocol(tenant, at, 4))).collect();
        let count = |wanted: fn(&Protocol) -> bool| all.iter().filter(|one| wanted(one)).count();
        assert_eq!(count(|one| matches!(one, Protocol::Http2)), 24);
        assert_eq!(count(|one| matches!(one, Protocol::Http1)), 12);
        assert_eq!(count(|one| matches!(one, Protocol::Http3)), 4);
    }
}
