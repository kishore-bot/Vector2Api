//! The connection to the relay: plain or TLS, with a read buffer, a limit on each step,
//! and one deadline for the whole send. A reply is read line by line; nothing else is
//! ever read into a buffer that a later step could use.

use std::io;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};
use tokio_rustls::client::TlsStream;

use crate::fault::Fault;
use crate::reply::{self, MAX_LINE, MAX_LINES, Reply};

enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

pub(crate) struct Wire {
    stream: Stream,
    /// Bytes read from the relay and not used yet. Must be empty before STARTTLS and
    /// before the end line of the data, or the relay said more than it should.
    pending: Vec<u8>,
    step: Duration,
    deadline: Instant,
}

impl Wire {
    pub(crate) fn plain(stream: TcpStream, step: Duration, deadline: Instant) -> Self {
        Self {
            stream: Stream::Plain(stream),
            pending: Vec::new(),
            step,
            deadline,
        }
    }

    pub(crate) fn tls(stream: TlsStream<TcpStream>, step: Duration, deadline: Instant) -> Self {
        Self {
            stream: Stream::Tls(Box::new(stream)),
            pending: Vec::new(),
            step,
            deadline,
        }
    }

    pub(crate) fn is_tls(&self) -> bool {
        matches!(self.stream, Stream::Tls(_))
    }

    /// Takes the plain socket for the TLS handshake. Only with no bytes left over.
    pub(crate) fn into_plain(self) -> Result<TcpStream, Fault> {
        if !self.pending.is_empty() {
            return Err(Fault::permanent(
                "the relay sent data before STARTTLS was done",
            ));
        }
        match self.stream {
            Stream::Plain(stream) => Ok(stream),
            Stream::Tls(_) => Err(Fault::permanent("the connection is already TLS")),
        }
    }

    /// No bytes may be waiting: the relay said nothing that was not asked for.
    pub(crate) fn ensure_quiet(&self) -> Result<(), Fault> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(Fault::temporary(
                "the relay sent more than one reply at once",
            ))
        }
    }

    /// The time left for one step: the step limit, or what is left of the deadline.
    fn budget(&self) -> Result<Duration, Fault> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Fault::temporary("the send took longer than its deadline"));
        }
        Ok(left.min(self.step))
    }

    /// One command. It refuses a line break or NUL: the validators come first, and
    /// this check is the second wall.
    pub(crate) async fn command(&mut self, text: &str) -> Result<(), Fault> {
        if text.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(Fault::permanent(
                "an internal command had a line break; nothing was sent",
            ));
        }
        self.ensure_quiet()?;
        let mut line = Vec::with_capacity(text.len() + 2);
        line.extend_from_slice(text.as_bytes());
        line.extend_from_slice(b"\r\n");
        self.write(&line).await
    }

    /// Raw bytes, such as the message body. The caller checks them first.
    pub(crate) async fn write(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        let limit = self.budget()?;
        let result = match &mut self.stream {
            Stream::Plain(stream) => timeout(limit, write_flush(stream, bytes)).await,
            Stream::Tls(stream) => timeout(limit, write_flush(stream.as_mut(), bytes)).await,
        };
        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(Fault::temporary(
                "the connection to the relay broke while writing",
            )),
            Err(_) => Err(Fault::temporary("the relay did not take the data in time")),
        }
    }

    /// One complete reply, read line by line with every limit checked.
    pub(crate) async fn reply(&mut self) -> Result<Reply, Fault> {
        let mut raw: Vec<Vec<u8>> = Vec::new();
        loop {
            let line = self.line().await?;
            let Some((_, more)) = reply::line_code(&line) else {
                return Err(Fault::temporary("the relay sent a reply that is not SMTP"));
            };
            raw.push(line);
            if raw.len() > MAX_LINES {
                return Err(Fault::temporary("the relay sent too many reply lines"));
            }
            if !more {
                break;
            }
        }
        reply::assemble(&raw)
    }

    /// One line without its CRLF. Longer than the limit is refused.
    async fn line(&mut self) -> Result<Vec<u8>, Fault> {
        loop {
            if let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.pending.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.len() > MAX_LINE {
                    return Err(Fault::temporary("the relay sent a line that is too long"));
                }
                return Ok(line);
            }
            if self.pending.len() > MAX_LINE + 2 {
                return Err(Fault::temporary("the relay sent a line that is too long"));
            }
            let mut chunk = [0u8; 1024];
            let read = self.read(&mut chunk).await?;
            if read == 0 {
                return Err(Fault::temporary("the relay closed the connection"));
            }
            self.pending.extend_from_slice(&chunk[..read]);
        }
    }

    async fn read(&mut self, chunk: &mut [u8]) -> Result<usize, Fault> {
        let limit = self.budget()?;
        let result: Result<io::Result<usize>, _> = match &mut self.stream {
            Stream::Plain(stream) => timeout(limit, stream.read(chunk)).await,
            Stream::Tls(stream) => timeout(limit, stream.read(chunk)).await,
        };
        match result {
            Ok(Ok(read)) => Ok(read),
            Ok(Err(_)) => Err(Fault::temporary(
                "the connection to the relay broke while reading",
            )),
            Err(_) => Err(Fault::temporary("the relay did not answer in time")),
        }
    }
}

/// Writes and flushes. A TLS stream may hold encrypted bytes after `write_all`, so the
/// flush belongs to the same step and the same limit.
async fn write_flush<S: AsyncWriteExt + Unpin>(stream: &mut S, bytes: &[u8]) -> io::Result<()> {
    stream.write_all(bytes).await?;
    stream.flush().await
}
