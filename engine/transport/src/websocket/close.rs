//! Why a session ends, and the closing handshake.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::StatusCode;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

pub(super) const NORMAL: u16 = 1000;
pub(super) const AWAY: u16 = 1001;
pub(super) const PROTOCOL: u16 = 1002;
pub(super) const INVALID: u16 = 1007;
pub(super) const TOO_BIG: u16 = 1009;
pub(super) const FAILED: u16 = 1011;
pub(super) const OVERLOADED: u16 = 1013;

pub(super) enum End {
    /// Close with this code and reason.
    Code(u16, String),
    /// The client closed first.
    Peer,
    /// The connection is gone.
    Drop,
    /// The app stops.
    Stop,
}

impl End {
    pub(super) fn code(code: u16) -> Self {
        Self::Code(code, String::new())
    }
}

/// The close code of an answer of the handler: 4403 for a 403. A failure that
/// is not meant for the client gives no detail.
pub(super) fn code_of(status: StatusCode) -> u16 {
    match status.as_u16() {
        200..=299 => NORMAL,
        500 => FAILED,
        error @ 400..=599 => 4000 + error,
        _ => FAILED,
    }
}

/// At most this long for the close frame and the answer to it.
const PATIENCE: Duration = Duration::from_secs(2);

pub(super) async fn close<T>(wire: &mut WebSocketStream<T>, end: End, write_timeout: Duration)
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let _ = timeout(write_timeout.min(PATIENCE), async {
        let (code, reason) = match end {
            End::Code(code, reason) => (code, reason),
            End::Stop => (AWAY, String::new()),
            End::Peer => {
                let _ = wire.flush().await;
                return;
            }
            End::Drop => return,
        };
        let frame = CloseFrame { code: code.into(), reason: reason.into() };
        if wire.send(Message::Close(Some(frame))).await.is_ok() {
            while let Some(Ok(message)) = wire.next().await {
                if message.is_close() {
                    let _ = wire.flush().await;
                    break;
                }
            }
        }
    })
    .await;
}
