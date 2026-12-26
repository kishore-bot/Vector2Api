//! One QUIC connection: accepts its requests, and closes it when idle or draining.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use quinn::Incoming;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::quic::{Connection, LastAccepted};
use super::request::request;
use super::shared::Shared;
use super::{close_code, reached};
use crate::addresses::AddressSeat;
use crate::{Limits, Phase};

pub(super) async fn connection(
    incoming: Incoming,
    shared: Arc<Shared>,
    mut phase: watch::Receiver<Phase>,
    _seat: AddressSeat,
) {
    let limits = &shared.limits;
    let last = LastAccepted::default();
    let setup = async {
        let quic = incoming.await.ok()?;
        let h3 = h3::server::builder()
            .max_field_section_size(limits.max_header_bytes)
            .send_grease(false)
            .build::<_, Bytes>(Connection::new(
                quic.clone(),
                last.clone(),
                head_bytes(limits),
            ))
            .await
            .ok()?;
        Some((quic, h3))
    };
    let Ok(Some((quic, mut h3))) = timeout(limits.handshake_timeout, setup).await else {
        return;
    };
    // Dropping the set on return cancels every request of this connection.
    let mut requests = JoinSet::new();
    let mut draining = false;
    // QUIC pings reset the QUIC idle timer, so they could hold a connection
    // without requests forever. Zero turns this off, as it does for QUIC.
    let idle = Some(limits.idle_timeout).filter(|idle| !idle.is_zero());
    let mut quiet_since = Instant::now();
    loop {
        // Time for the last response to arrive before the connection closes.
        let quiet = Duration::from_millis(100) + 4 * quic.rtt();
        let idle_end = idle.map(|idle| quiet_since + idle);
        tokio::select! {
            accepted = h3.accept() => match accepted {
                Ok(Some(resolver)) => {
                    let (gone, head) = last.take().unzip();
                    requests.spawn(request(resolver, gone, head, shared.clone(), quic.remote_address().ip()));
                }
                // The client said goodbye and has all its answers.
                Ok(None) => {
                    let _ = timeout(quiet, quic.closed()).await;
                    break;
                }
                Err(_) => break,
            },
            Some(_) = requests.join_next() => {
                if requests.is_empty() {
                    quiet_since = Instant::now();
                }
            }
            () = reached(&mut phase, Phase::Drain), if !draining => {
                draining = true;
                // GOAWAY: the client must send later requests elsewhere. One
                // more request is allowed, so none is refused without notice.
                if h3.shutdown(1).await.is_err() {
                    break;
                }
            }
            () = sleep_until(idle_end.unwrap_or(quiet_since)),
                if !draining && requests.is_empty() && idle_end.is_some() =>
            {
                draining = true;
                if h3.shutdown(1).await.is_err() {
                    break;
                }
            }
            () = sleep(quiet), if draining && requests.is_empty() => break,
        }
    }
    quic.close(close_code(), b"");
}

/// What a request stream may deliver before its head is read: the head as
/// QPACK may send it in the worst case, and room for small unknown frames.
fn head_bytes(limits: &Limits) -> usize {
    usize::try_from(limits.max_header_bytes)
        .unwrap_or(usize::MAX)
        .saturating_mul(4)
        .saturating_add(4096)
}
