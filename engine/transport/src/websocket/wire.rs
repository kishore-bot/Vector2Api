//! WebSocket frames as the wire of a session.

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WireError, Message, Utf8Bytes};
use v2_runtime::Frame;

use crate::live::{End, Got, INVALID, Lost, PROTOCOL, TOO_BIG, Wire};

/// Room of the frame layer above what waits in the link: a flow may give a
/// larger block than the app may send.
const FRAME_ROOM: usize = 128 * 1024;

pub(super) struct Socket<T>(WebSocketStream<T>);

/// The server side of an upgraded connection. `max` is the largest message of
/// the client, `send_bytes` the most that waits for it.
pub(super) async fn socket<T>(io: T, max: usize, send_bytes: usize) -> Socket<T>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let config = WebSocketConfig::default()
        .read_buffer_size(4 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(send_bytes.max(FRAME_ROOM).saturating_add(256))
        .max_frame_size(Some(max.max(125)))
        .max_message_size(Some(max))
        .accept_unmasked_frames(false);
    Socket(WebSocketStream::from_raw_socket(io, Role::Server, Some(config)).await)
}

impl<T> Wire for Socket<T>
where
    T: AsyncRead + AsyncWrite + Unpin + Send,
{
    async fn next(&mut self) -> Got {
        match self.0.next().await {
            Some(Ok(Message::Text(text))) => Got::Message { body: Bytes::from(text), text: true },
            Some(Ok(Message::Binary(body))) => Got::Message { body, text: false },
            Some(Ok(Message::Pong(bytes))) => Got::Pong(bytes),
            // Tungstenite queues the matching pong.
            Some(Ok(Message::Ping(_))) => Got::Ping,
            Some(Ok(Message::Close(_))) => Got::Closed,
            Some(Err(WireError::Utf8(_))) => Got::Wrong(INVALID),
            Some(Err(WireError::Capacity(_))) => Got::Wrong(TOO_BIG),
            Some(Ok(Message::Frame(_)) | Err(WireError::Protocol(_))) => Got::Wrong(PROTOCOL),
            Some(Err(_)) | None => Got::Gone,
        }
    }

    async fn flush(&mut self) -> Result<(), Lost> {
        self.0.flush().await.map_err(|_| Lost)
    }

    async fn send(&mut self, frame: Frame) -> Result<(), Lost> {
        let message = match frame {
            // Text is checked where it is made.
            Frame::Text(body) => Message::Text(Utf8Bytes::try_from(body).map_err(|_| Lost)?),
            Frame::Binary(body) => Message::Binary(body),
        };
        self.0.send(message).await.map_err(|_| Lost)
    }

    async fn ping(&mut self, payload: Bytes) -> Result<bool, Lost> {
        self.0.send(Message::Ping(payload)).await.map_err(|_| Lost)?;
        Ok(true)
    }

    async fn close(&mut self, end: End) {
        let (code, reason) = match end {
            End::Code(code, reason) => (code, reason),
            End::Stop => (crate::live::AWAY, String::new()),
            End::Peer => {
                let _ = self.0.flush().await;
                return;
            }
            End::Drop => return,
        };
        let frame = CloseFrame { code: code.into(), reason: reason.into() };
        if self.0.send(Message::Close(Some(frame))).await.is_ok() {
            while let Some(Ok(message)) = self.0.next().await {
                if message.is_close() {
                    let _ = self.0.flush().await;
                    break;
                }
            }
        }
    }
}
