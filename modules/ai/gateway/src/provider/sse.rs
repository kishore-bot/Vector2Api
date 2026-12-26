//! Server-sent events, as the providers send them: `data:` lines. A line that is not
//! `data:` is skipped. Every size is bounded.

use v2_sdk::Error;

use crate::error::unavailable;

/// The largest answer of one stream, in bytes.
pub(crate) const STREAM_BYTES: usize = 1024 * 1024;
/// The longest line that is kept while it waits for its end.
const LINE_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub(crate) struct Lines {
    buffer: Vec<u8>,
    total: usize,
}

impl Lines {
    /// Takes bytes of the stream and returns the payloads of the complete `data:` lines.
    ///
    /// # Errors
    /// The stream is larger than 1 MiB, a line is larger than 64 KiB, or a payload is not text.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<Vec<String>, Error> {
        self.total += bytes.len();
        if self.total > STREAM_BYTES {
            return Err(Error::refused("E_VALIDATION", "the model answer is larger than 1 MiB"));
        }
        self.buffer.extend_from_slice(bytes);
        let mut payloads = Vec::new();
        while let Some(cut) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=cut).collect();
            let line = line.strip_suffix(b"\n").unwrap_or(&line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(data) = line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                let text = std::str::from_utf8(data).map_err(|_| unavailable())?;
                payloads.push(text.to_owned());
            }
        }
        if self.buffer.len() > LINE_BYTES {
            return Err(unavailable());
        }
        Ok(payloads)
    }
}
