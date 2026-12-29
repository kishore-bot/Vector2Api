//! A request body that is read while the route runs (`body = "flow"`). One piece
//! is read from the client when the route asks for it, so the client is held
//! back as fast as the route takes. Used by TCP and HTTP/3.
//!
//! Time limits: the whole deadline of a request cannot hold for a large body, so
//! each side has its own. The route must ask for a piece or answer within
//! `request_deadline`. The client has `request_deadline` and one more second for
//! each 16 KiB it sent, counted only while the server waits for it.

use std::future::Future;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc::Receiver;
use tokio::time::{Instant, sleep, timeout};
use v2_core::{Error, Response};
use v2_runtime::{BodyFault, Demand};

/// The slowest average a client may send at, in bytes each second.
const LEAST_RATE: u64 = 16 * 1024;
/// Time for the route to store what it has, after the body failed.
const LAST_WORK: Duration = Duration::from_secs(5);

/// Where the pieces come from. `None` is the end of the body.
pub(crate) trait Source: Send {
    fn piece(&mut self) -> impl Future<Output = Result<Option<Bytes>, BodyFault>> + Send;
}

pub(crate) struct Flowed {
    pub response: Response,
    pub fault: Option<BodyFault>,
}

pub(crate) struct Limits {
    /// The most body bytes of the route.
    pub max: usize,
    /// What `content-length` said.
    pub declared: Option<u64>,
    /// `request_deadline`.
    pub patience: Duration,
}

fn answer_of(fault: BodyFault) -> Response {
    match fault {
        BodyFault::TooLarge => Error::BodyTooLarge,
        BodyFault::Slow => Error::SlowRequest,
        BodyFault::Gone | BodyFault::Bad => Error::BadRequest,
    }
    .into()
}

/// What was read of the body so far.
#[derive(Default)]
struct Read {
    bytes: u64,
    /// Time spent waiting for the client.
    waited: Duration,
    ended: bool,
}

impl Read {
    async fn next(&mut self, source: &mut impl Source, limits: &Limits) -> Result<Option<Bytes>, BodyFault> {
        if self.ended {
            return Ok(None);
        }
        let allowed = (limits.patience + Duration::from_secs(self.bytes / LEAST_RATE)).saturating_sub(self.waited);
        let asked = Instant::now();
        let piece = timeout(allowed, source.piece()).await.map_err(|_| BodyFault::Slow)??;
        self.waited += asked.elapsed();
        match &piece {
            Some(data) => {
                self.bytes = self.bytes.saturating_add(data.len() as u64);
                if self.bytes > limits.max as u64 {
                    return Err(BodyFault::TooLarge);
                }
            }
            None => {
                self.ended = true;
                if limits.declared.is_some_and(|declared| declared != self.bytes) {
                    return Err(BodyFault::Bad);
                }
            }
        }
        Ok(piece)
    }
}

/// Runs `work`, the call of the route, and answers its asks for the body.
pub(crate) async fn pump(
    work: impl Future<Output = Response>,
    source: &mut impl Source,
    mut demands: Receiver<Demand>,
    limits: Limits,
) -> Flowed {
    let plain = |response| Flowed { response, fault: None };
    if limits.declared.is_some_and(|declared| declared > limits.max as u64) {
        return Flowed { response: answer_of(BodyFault::TooLarge), fault: Some(BodyFault::TooLarge) };
    }
    let mut work = std::pin::pin!(work);
    let mut read = Read::default();
    let mut asking = true;
    loop {
        let demand = tokio::select! {
            biased;
            done = &mut work => return plain(done),
            demand = demands.recv(), if asking => demand,
            () = sleep(limits.patience) => return plain(Error::Deadline.into()),
        };
        let Some(demand) = demand else {
            asking = false;
            continue;
        };
        let piece = tokio::select! {
            biased;
            done = &mut work => return plain(done),
            piece = read.next(source, &limits) => piece,
        };
        let fault = piece.as_ref().err().copied();
        // The route may have stopped waiting; then the piece is dropped.
        let _ = demand.send(piece);
        if let Some(fault) = fault {
            // The route stores what it has, then the answer is the one of the fault.
            let _ = timeout(LAST_WORK, work).await;
            return Flowed { response: answer_of(fault), fault: Some(fault) };
        }
    }
}

#[cfg(test)]
mod tests {
    use v2_runtime::BodyPieces;

    use super::*;

    struct Pieces(Vec<&'static [u8]>);

    impl Source for Pieces {
        async fn piece(&mut self) -> Result<Option<Bytes>, BodyFault> {
            Ok((!self.0.is_empty()).then(|| Bytes::from_static(self.0.remove(0))))
        }
    }

    async fn run(max: usize, declared: Option<u64>) -> (Option<BodyFault>, Vec<u8>) {
        let (pieces, demands) = BodyPieces::channel();
        let (seen, mut got) = tokio::sync::mpsc::unbounded_channel();
        let work = async move {
            while let Ok(Some(piece)) = pieces.next().await {
                let _ = seen.send(piece);
            }
            Response::from(Error::NotFound)
        };
        let limits = Limits { max, declared, patience: Duration::from_secs(5) };
        let flowed = pump(work, &mut Pieces(vec![b"ab", b"cd"]), demands, limits).await;
        let mut bytes = Vec::new();
        while let Ok(piece) = got.try_recv() {
            bytes.extend_from_slice(&piece);
        }
        (flowed.fault, bytes)
    }

    #[tokio::test]
    async fn the_limit_and_the_length_count_while_the_body_runs() {
        assert_eq!(run(4, Some(4)).await, (None, b"abcd".to_vec()));
        assert_eq!(run(3, None).await, (Some(BodyFault::TooLarge), b"ab".to_vec()));
        assert_eq!(run(9, Some(5)).await, (Some(BodyFault::Bad), b"abcd".to_vec()));
    }
}
