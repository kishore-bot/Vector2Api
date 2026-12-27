//! A request body that is read while the route runs, piece by piece: the
//! transport reads from the client only when the next piece is asked for.

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};

/// Why there is no next piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyFault {
    /// The client left.
    Gone,
    /// The body passed the most bytes of the route.
    TooLarge,
    /// The client sent too slowly.
    Slow,
    /// The body does not match what the request said.
    Bad,
}

/// One ask for the next piece; `None` is the end of the body.
pub type Demand = oneshot::Sender<Result<Option<Bytes>, BodyFault>>;

/// The side that reads the body.
#[derive(Debug)]
pub struct BodyPieces(mpsc::Sender<Demand>);

impl BodyPieces {
    /// The two sides: who reads, and the asks that the transport answers.
    #[must_use]
    pub fn channel() -> (Self, mpsc::Receiver<Demand>) {
        let (ask, demands) = mpsc::channel(1);
        (Self(ask), demands)
    }

    /// The next piece, read from the client now.
    ///
    /// # Errors
    /// The body cannot be read to its end.
    pub async fn next(&self) -> Result<Option<Bytes>, BodyFault> {
        let (answer, piece) = oneshot::channel();
        self.0.send(answer).await.map_err(|_| BodyFault::Gone)?;
        piece.await.map_err(|_| BodyFault::Gone)?
    }
}
