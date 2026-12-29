//! What the cloud providers share of HTTP (feature `http`): the two clients, the
//! time limit of each kind of step, the map from a broken request to a storage
//! error, and the reader of a download. A provider only builds and signs requests.

use std::time::Duration;

use bytes::Bytes;
use v2_client::{Body, Client, Kind, Options, Request, Response};
use v2_sdk::Error;

use crate::backend::{Fut, Reader};
use crate::error::{failed, forbidden, no_file, provider_busy, uncertain};
use crate::limits::CHUNK;
use crate::range::{self, Range};

/// The most bytes of an answer that is not a listing.
const MAX_ANSWER: usize = 1 << 20;
/// The most bytes of one page of a listing.
const MAX_LISTING: usize = 8 << 20;
/// The longest wait for the next piece of a download.
const DOWNLOAD_IDLE: Duration = Duration::from_secs(60);
/// The least time for the step that makes a change visible: joining many parts takes a while.
const CHANGE_TIME: Duration = Duration::from_secs(300);
/// The slowest line that a part is still sent over, in bytes a second.
const SLOW_LINE: u64 = 32 * 1024;

/// The kind of one request, which decides its time limit and what a break means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Changes nothing.
    Read,
    /// Changes nothing, and answers with a large page.
    List,
    /// Sends bytes that nobody can see yet: a part, or the start of an upload.
    Part,
    /// Changes what is visible. When it breaks after the send, nobody knows the state.
    Change,
}

/// An answer whose body has been read to its end, so the connection is used again.
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
    reply: Response,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.reply.header(name)
    }

    pub fn text(&self) -> Result<&str, Error> {
        std::str::from_utf8(&self.body).map_err(|_| failed("the provider's answer is not text"))
    }
}

/// `Ok` for a 2xx status. A missing file is not told apart here: callers for which
/// 404 means "no such file" check it first.
pub fn accepted(status: u16) -> Result<(), Error> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err(forbidden("the storage provider refused the request. Check the keys and the bucket")),
        _ => Err(failed(format!("the storage provider answered with status {status}"))),
    }
}

/// How long sending `bytes` may take.
fn send_time(bytes: usize) -> Duration {
    Duration::from_secs(60 + bytes as u64 / SLOW_LINE)
}

fn broken(error: &v2_client::Error, changes: bool) -> Error {
    if error.kind() == Kind::Busy {
        provider_busy()
    } else if changes && error.may_have_sent() {
        uncertain()
    } else {
        failed(error.message())
    }
}

/// The clients of one entry. Downloads have their own connections and places, so
/// slow readers never hold up uploads or listings. They use HTTP/1.1, so that one
/// slow reader never holds up another download either.
pub struct Http {
    requests: Client,
    downloads: Client,
}

impl Http {
    /// Makes the clients. Opens no connection.
    pub fn new() -> Result<Self, Error> {
        let options = |max_per_host| Options { total: Duration::from_secs(60), max_per_host, max_idle_per_host: 16, ..Options::default() };
        let cannot = |_| failed("the HTTPS client cannot start");
        let requests = Client::new(options(64)).map_err(cannot)?;
        let downloads = Client::http1_only(options(256)).map_err(cannot)?;
        Ok(Self { requests, downloads })
    }

    /// Sends a request and reads its whole answer. `sent` is the length of its body.
    pub async fn send(&self, step: Step, request: Request, sent: usize) -> Result<Answer, Error> {
        let request = match step {
            Step::Read | Step::List => request,
            Step::Part => request.limit(send_time(sent)),
            Step::Change => request.limit(send_time(sent).max(CHANGE_TIME)),
        };
        let changes = step == Step::Change;
        let mut reply = self.requests.send(request).await.map_err(|error| broken(&error, changes))?;
        let status = reply.status();
        let limit = if step == Step::List { MAX_LISTING } else { MAX_ANSWER };
        let body = match reply.body().read_all(limit).await {
            Ok(body) => body,
            Err(_) if (200..300).contains(&status) => {
                return Err(if changes { uncertain() } else { failed("the provider's answer could not be read") });
            }
            // The status says enough.
            Err(_) => Vec::new(),
        };
        Ok(Answer { status, body, reply })
    }

    /// One GET for a whole file or a range of it. The size comes from the same
    /// answer as the bytes, so the two cannot disagree.
    pub async fn download(&self, request: Request, range: Range) -> Result<Box<dyn Reader>, Error> {
        let request = request.body_idle(DOWNLOAD_IDLE);
        let mut reply = self.downloads.send(request).await.map_err(|error| broken(&error, false))?;
        let status = reply.status();
        let size = match (status, range) {
            (200, None) => reply.header("content-length").and_then(|text| text.parse::<u64>().ok()),
            (206, Some((start, _))) => reply.header("content-range").and_then(|text| total_of(text, start)),
            _ => {
                // Read the error text, so that the connection can be used again.
                let _ = reply.body().read_all(MAX_ANSWER).await;
                return Err(match status {
                    404 => no_file(),
                    416 => range::past_end(),
                    200..=299 => failed("the provider did not answer the range that was asked"),
                    _ => accepted(status).err().unwrap_or_else(no_file),
                });
            }
        };
        let size = size.ok_or_else(|| failed("the provider gave no size"))?;
        Ok(Box::new(BodyReader { body: reply.into_body(), size, rest: Bytes::new() }))
    }
}

/// The size of the file from `bytes A-B/TOTAL`, when the answer starts where asked.
fn total_of(content_range: &str, start: u64) -> Option<u64> {
    let (span, total) = content_range.strip_prefix("bytes ")?.split_once('/')?;
    let first: u64 = span.split_once('-')?.0.parse().ok()?;
    if first != start {
        return None;
    }
    total.parse().ok()
}

/// A download read in pieces. Dropping it closes the connection, which stops the transfer.
struct BodyReader {
    body: Body,
    size: u64,
    /// Bytes the client gave that are not yet handed out.
    rest: Bytes,
}

impl Reader for BodyReader {
    fn size(&self) -> u64 {
        self.size
    }

    fn next(&mut self) -> Fut<'_, Option<Bytes>> {
        Box::pin(async move {
            if self.rest.is_empty() {
                match self.body.next_piece().await.map_err(|_| failed("the download was cut short"))? {
                    Some(piece) => self.rest = piece,
                    None => return Ok(None),
                }
            }
            let take = CHUNK.min(self.rest.len());
            Ok(Some(self.rest.split_to(take)))
        })
    }
}
