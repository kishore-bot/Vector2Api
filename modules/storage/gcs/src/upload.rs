//! A Google upload. A file under one part is one request at commit. A larger one
//! is a resumable session that takes parts of 8 MiB in order; the last part states
//! the total size. An upload that breaks off or fails has its session cancelled,
//! so the provider drops the bytes it has.

use std::sync::Arc;

use http::Method;
use v2_sdk::Error;
use v2_storage::error::failed;
use v2_storage::http::{Step, accepted};
use v2_storage::{Bytes, Fut, Part, PartBuffer, Upload, uri};

use crate::remote::Remote;

/// How often a part is sent again when the provider keeps nothing more of it.
const MAX_STALLS: u32 = 3;

pub struct GcsUpload {
    pub remote: Arc<Remote>,
    pub object: String,
    pub buffer: PartBuffer,
    /// The session URL, once it is made.
    pub session: Option<String>,
    /// Bytes already accepted by the session.
    pub sent: u64,
}

/// How many bytes the provider has, from the `Range` header of a 308: `bytes=0-N`
/// means `N + 1`, and no header means none.
fn kept(range: Option<&str>) -> Option<u64> {
    let Some(range) = range else {
        return Some(0);
    };
    let last: u64 = range.strip_prefix("bytes=0-")?.parse().ok()?;
    last.checked_add(1)
}

impl GcsUpload {
    fn upload_url(&self, kind: &str) -> String {
        format!(
            "{}/upload/storage/v1/b/{}/o?uploadType={kind}&name={}",
            self.remote.endpoint,
            self.remote.bucket,
            uri::encode(&self.object, false)
        )
    }

    /// The session address, which is made at the first part.
    async fn start(&mut self) -> Result<String, Error> {
        if let Some(session) = &self.session {
            return Ok(session.clone());
        }
        let url = self.upload_url("resumable");
        let answer = self.remote.call(Step::Part, Method::POST, url, &[], Bytes::new()).await?;
        accepted(answer.status)?;
        let location = answer.header("location").ok_or_else(|| failed("the provider gave no upload session"))?;
        // Every later request carries the token, so the address must be the endpoint's.
        if !self.remote.is_endpoint(location) {
            return Err(failed("the provider gave an upload session on another host"));
        }
        let session = location.to_owned();
        self.session = Some(session.clone());
        Ok(session)
    }

    /// Sends `part` at the current offset. `total` is set on the last part only.
    /// What the provider did not keep of a part is sent again.
    async fn put(&mut self, part: Bytes, total: Option<u64>) -> Result<(), Error> {
        let session = self.start().await?;
        let end = self.sent + part.len() as u64;
        let total_text = total.map_or_else(|| "*".to_owned(), |t| t.to_string());
        let step = if total.is_some() { Step::Change } else { Step::Part };
        let mut from = self.sent;
        let mut rest = part.clone();
        let mut stalls = 0;
        loop {
            let span = if rest.is_empty() {
                format!("bytes */{total_text}")
            } else {
                format!("bytes {from}-{}/{total_text}", end - 1)
            };
            let headers = [("content-range".to_owned(), span)];
            let answer = self.remote.call(step, Method::PUT, session.clone(), &headers, rest.clone()).await?;
            match (answer.status, total) {
                (200..=299, Some(_)) => break,
                // On the last part, "resume" means that the file was not made.
                (308, Some(_)) => return Err(failed("the provider did not get the whole file")),
                (308, None) => {
                    let has = kept(answer.header("range")).ok_or_else(|| failed("the provider gave an unreadable range"))?;
                    if has == end {
                        break;
                    }
                    // Bytes before this part are no longer held here.
                    if has < self.sent || has > end {
                        return Err(failed("the provider lost bytes of the upload"));
                    }
                    stalls = if has > from { 0 } else { stalls + 1 };
                    if stalls >= MAX_STALLS {
                        return Err(failed("the provider does not take the bytes of a part"));
                    }
                    from = has;
                    // `has - self.sent` is at most the length of the part.
                    rest = part.slice(usize::try_from(has - self.sent).unwrap_or(part.len())..);
                }
                (status, _) => {
                    accepted(status)?;
                    return Err(failed(format!("the provider answered a part with status {status}")));
                }
            }
        }
        self.sent = end;
        Ok(())
    }

    /// The last step: one upload for a small file, or the last part of the session.
    async fn finish(&mut self) -> Result<(), Error> {
        let Part { bytes, held } = self.buffer.take();
        if self.session.is_none() {
            let url = self.upload_url("media");
            let headers = [("content-type".to_owned(), "application/octet-stream".to_owned())];
            let answer = self.remote.call(Step::Change, Method::POST, url, &headers, bytes).await?;
            drop(held);
            return accepted(answer.status);
        }
        let total = self.sent + bytes.len() as u64;
        let done = self.put(bytes, Some(total)).await;
        drop(held);
        done
    }

    async fn cancel(&mut self) -> Result<(), Error> {
        self.buffer.clear();
        if let Some(session) = self.session.clone() {
            // The address is forgotten only once the provider has done it: a cancel
            // that is cut short or fails runs again.
            let status = self.remote.call(Step::Read, Method::DELETE, session, &[], Bytes::new()).await?.status;
            // Google answers 499 for a cancelled session, and 404 or 410 for one
            // that is gone. These say that it was not done.
            if matches!(status, 401 | 403 | 429 | 500..) {
                return Err(failed(format!("the provider did not cancel the upload: status {status}")));
            }
            self.session = None;
        }
        Ok(())
    }
}

impl Upload for GcsUpload {
    fn write(&mut self, data: Bytes) -> Fut<'_, ()> {
        Box::pin(async move {
            if self.buffer.adopt(&data).await? {
                return Ok(());
            }
            let mut data = data;
            while let Some(part) = self.buffer.fill(&mut data).await? {
                let Part { bytes, held } = part;
                self.put(bytes, None).await?;
                drop(held);
            }
            Ok(())
        })
    }

    fn commit(&mut self) -> Fut<'_, ()> {
        Box::pin(self.finish())
    }

    fn abort(&mut self) -> Fut<'_, ()> {
        Box::pin(self.cancel())
    }

    fn discard(&mut self) {
        self.buffer.clear();
    }
}

#[cfg(test)]
mod tests {
    use v2_storage::Budget;
    use v2_storage::cloud::PART;
    use v2_storage::fake::{Reply, Server};
    use v2_storage::limits::now_secs;

    use super::*;
    use crate::remote::Account;

    /// An upload to the fake server, with a token already there: the token address
    /// must be https, so none is fetched here.
    fn upload(server: &Server) -> GcsUpload {
        let account = Account { email: String::new(), der: Vec::new(), token_uri: String::new() };
        let remote = Remote::new(server.url.clone(), "b".to_owned(), account).expect("remote");
        *remote.token.lock().unwrap() = Some(("t".to_owned(), now_secs() + 3600));
        GcsUpload {
            remote: Arc::new(remote),
            object: "t/a.bin".to_owned(),
            buffer: Budget::new(64 * 1024 * 1024).buffer(),
            session: None,
            sent: 0,
        }
    }

    fn session(server: &Server) -> Reply {
        Reply::new(200).header("Location", &format!("{}/session", server.url))
    }

    #[tokio::test]
    async fn what_was_not_kept_of_a_part_is_sent_again() {
        let server = Server::start().await;
        let whole = format!("bytes=0-{}", PART - 1);
        server.answer([
            session(&server),
            Reply::new(308).header("Range", "bytes=0-262143"),
            Reply::new(308).header("Range", &whole),
            Reply::new(200),
        ]);
        let mut upload = upload(&server);
        upload.write(Bytes::from(vec![1u8; PART])).await.expect("write");
        upload.commit().await.expect("commit");
        let again = &server.seen()[2];
        assert!(again.head.contains(&format!("content-range: bytes 262144-{}/*", PART - 1)));
        assert_eq!(again.body.len(), PART - 262_144);
    }

    #[tokio::test]
    async fn resume_on_the_last_part_is_an_error_and_the_session_is_cancelled() {
        let server = Server::start().await;
        let whole = format!("bytes=0-{}", PART - 1);
        server.answer([session(&server), Reply::new(308).header("Range", &whole), Reply::new(308), Reply::new(499)]);
        let mut upload = upload(&server);
        upload.write(Bytes::from(vec![1u8; PART + 3])).await.expect("write");
        upload.commit().await.expect_err("incomplete");
        upload.abort().await.expect("abort");
        let last = server.seen().pop().expect("a request");
        assert!(last.head.starts_with("DELETE /session "));
    }

    #[tokio::test]
    async fn a_cancel_that_failed_keeps_the_session_to_cancel_it_again() {
        let server = Server::start().await;
        let whole = format!("bytes=0-{}", PART - 1);
        server.answer([session(&server), Reply::new(308).header("Range", &whole), Reply::new(503), Reply::new(499)]);
        let mut upload = upload(&server);
        upload.write(Bytes::from(vec![1u8; PART])).await.expect("write");
        upload.abort().await.expect_err("the provider failed");
        upload.abort().await.expect("abort");
        let seen = server.seen();
        assert_eq!(seen.len(), 4);
        assert!(seen[3].head.starts_with("DELETE /session "));
    }

    #[tokio::test]
    async fn a_session_on_another_host_gets_no_token() {
        let server = Server::start().await;
        server.answer([Reply::new(200).header("Location", "https://elsewhere.example/session")]);
        let mut upload = upload(&server);
        upload.write(Bytes::from(vec![1u8; PART])).await.expect_err("other host");
        assert_eq!(server.seen().len(), 1);
    }

    #[test]
    fn the_range_header_says_how_much_was_kept() {
        assert_eq!(kept(None), Some(0));
        assert_eq!(kept(Some("bytes=0-99")), Some(100));
        assert_eq!(kept(Some("bytes=5-9")), None);
    }
}
