//! One WebTransport session as the wire of a live session: the messages on the
//! stream that the client opens, and the CONNECT stream that carries the close.

use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use h3::error::Code;
use h3::quic::RecvStream;
use h3::server::RequestStream;
use h3::stream::BufRecvStream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::time::timeout;
use v2_runtime::Frame;

use super::codec;
use crate::http3::{BidiStream, ClientGone, DataStream};
use crate::live::{AWAY, End, Got, Lost, OVERLOADED, PROTOCOL, Wire};

/// Room for the next read of the data stream.
const READ: usize = 4096;

pub(super) struct Channel {
    connect: RequestStream<BidiStream<Bytes>, Bytes>,
    /// The number of the session: that of its CONNECT stream.
    session: u64,
    /// The stream of the client, until it arrives.
    arriving: Option<oneshot::Receiver<DataStream>>,
    data: Option<BufRecvStream<BidiStream<Bytes>, Bytes>>,
    /// Completes when the client has all that was written to the data stream.
    delivered: Option<ClientGone>,
    /// Set once the stream has said that it belongs to this session.
    opened: bool,
    buffer: BytesMut,
    capsules: BytesMut,
    max_message: usize,
    /// A write was cut off in the middle of a message.
    writing: bool,
    /// The longest wait for the client to have what was sent, before the close.
    patience: Duration,
}

/// What a step of reading found.
enum Step {
    More,
    Done(Got),
}

impl Channel {
    pub(super) fn new(
        connect: RequestStream<BidiStream<Bytes>, Bytes>,
        session: u64,
        arriving: oneshot::Receiver<DataStream>,
        max_message: usize,
        patience: Duration,
    ) -> Self {
        Self {
            connect,
            session,
            arriving: Some(arriving),
            data: None,
            delivered: None,
            opened: false,
            buffer: BytesMut::new(),
            capsules: BytesMut::new(),
            max_message,
            writing: false,
            patience,
        }
    }

    /// Reads once, from the data stream or the CONNECT stream. A dropped future
    /// loses nothing.
    async fn read(&mut self) -> Step {
        let Self { connect, arriving, data, delivered, buffer, capsules, .. } = self;
        let from_data = async {
            if data.is_none() {
                let Some(waiting) = arriving.as_mut() else {
                    return Step::Done(Got::Gone);
                };
                let stream = waiting.await;
                *arriving = None;
                let Ok(stream) = stream else {
                    return Step::Done(Got::Gone);
                };
                *delivered = Some(stream.delivered);
                *data = Some(BufRecvStream::new(stream.stream));
                return Step::More;
            }
            let Some(data) = data.as_mut() else {
                return Step::Done(Got::Gone);
            };
            buffer.reserve(READ);
            match data.read_buf(buffer).await {
                Ok(0) => Step::Done(Got::Closed),
                Ok(_) => Step::More,
                Err(_) => Step::Done(Got::Gone),
            }
        };
        tokio::select! {
            step = from_data => step,
            capsule = connect.recv_data() => match capsule {
                Ok(Some(mut bytes)) => {
                    while bytes.has_remaining() {
                        let chunk = bytes.chunk();
                        capsules.extend_from_slice(chunk);
                        let taken = chunk.len();
                        bytes.advance(taken);
                    }
                    if codec::closes(capsules) || capsules.len() > codec::MOST_CAPSULE {
                        Step::Done(Got::Closed)
                    } else {
                        Step::More
                    }
                }
                Ok(None) => Step::Done(Got::Closed),
                Err(_) => Step::Done(Got::Gone),
            },
        }
    }

    /// True once the start of the stream is read and right.
    fn check_start(&mut self) -> Option<bool> {
        if !self.opened && self.data.is_some() {
            self.opened = codec::opened(&mut self.buffer, self.session)?;
            return Some(self.opened);
        }
        Some(self.opened).filter(|opened| *opened)
    }
}

impl Wire for Channel {
    async fn next(&mut self) -> Got {
        loop {
            match self.check_start() {
                Some(false) => return Got::Wrong(PROTOCOL),
                Some(true) => match codec::message(&mut self.buffer, self.max_message) {
                    Ok(Some((body, text))) => return Got::Message { body, text },
                    Ok(None) => {}
                    Err(code) => return Got::Wrong(code),
                },
                None => {}
            }
            if let Step::Done(got) = self.read().await {
                return got;
            }
        }
    }

    async fn flush(&mut self) -> Result<(), Lost> {
        Ok(())
    }

    /// The client opens the stream, so the first message waits for it.
    async fn send(&mut self, frame: Frame) -> Result<(), Lost> {
        loop {
            match self.check_start() {
                Some(true) => break,
                Some(false) => return Err(Lost),
                None => {}
            }
            if let Step::Done(_) = self.read().await {
                return Err(Lost);
            }
        }
        let (body, text) = match frame {
            Frame::Text(body) => (body, true),
            Frame::Binary(body) => (body, false),
        };
        let data = self.data.as_mut().ok_or(Lost)?;
        self.writing = true;
        let written = async {
            data.write_all(&codec::head(body.len(), text)).await?;
            data.write_all(&body).await?;
            data.flush().await
        };
        written.await.map_err(|_| Lost)?;
        self.writing = false;
        Ok(())
    }

    /// QUIC keeps the connection alive; there is no ping of the session.
    async fn ping(&mut self, _payload: Bytes) -> Result<bool, Lost> {
        Ok(false)
    }

    async fn close(&mut self, end: End) {
        let (code, reason) = match end {
            End::Code(code, reason) => (Some(code), reason),
            End::Stop => (Some(AWAY), String::new()),
            End::Peer => (None, String::new()),
            End::Drop => return,
        };
        if let Some(data) = self.data.as_mut().filter(|_| self.opened) {
            if self.writing || code == Some(OVERLOADED) {
                // Half a message, or a client that takes nothing: the stream is cut.
                h3::quic::SendStream::<Bytes>::reset(data, Code::H3_REQUEST_CANCELLED.value());
            } else if data.shutdown().await.is_ok()
                && let Some(delivered) = self.delivered.take()
            {
                // What was sent should be there before the close: a client drops the rest.
                let _ = timeout(self.patience, delivered).await;
            }
        }
        if let Some(code) = code {
            let _ = self.connect.send_data(codec::close_capsule(code, &reason)).await;
        }
        let _ = self.connect.finish().await;
    }
}

/// Refuses a stream that is not wanted.
pub(crate) fn refuse(mut stream: BidiStream<Bytes>) {
    let code = Code::H3_REQUEST_REJECTED.value();
    stream.stop_sending(code);
    h3::quic::SendStream::<Bytes>::reset(&mut stream, code);
}
