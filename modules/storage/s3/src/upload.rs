//! An S3 upload. Bytes wait in memory until a part of 8 MiB is full; then the part
//! is sent. A file under one part is one PUT at commit. Otherwise it is a multipart
//! upload: its parts are invisible until it is completed, and an upload that breaks
//! off or fails is aborted, so nothing is left in the bucket.

use std::sync::Arc;

use v2_sdk::Error;
use v2_storage::error::failed;
use v2_storage::http::{Step, accepted};
use v2_storage::{Bytes, Fut, Part, PartBuffer, Upload};

use crate::remote::Remote;
use crate::xml;

pub struct S3Upload {
    pub remote: Arc<Remote>,
    pub object: String,
    pub buffer: PartBuffer,
    pub upload_id: Option<String>,
    /// Part number and ETag of each part sent, in order.
    pub parts: Vec<(u32, String)>,
}

impl S3Upload {
    /// The number of the multipart upload, which is started at the first part.
    async fn id(&mut self) -> Result<String, Error> {
        if let Some(id) = &self.upload_id {
            return Ok(id.clone());
        }
        let path = self.remote.path(&self.object);
        let query = [("uploads".to_owned(), String::new())];
        let answer = self.remote.call(Step::Part, "POST", &path, &query, Bytes::new()).await?;
        accepted(answer.status)?;
        let id = xml::first(answer.text()?, "UploadId").ok_or_else(|| failed("the provider gave no upload id"))?;
        self.upload_id = Some(id.clone());
        Ok(id)
    }

    /// Sends `part` as the next part.
    async fn put_part(&mut self, part: Part) -> Result<(), Error> {
        let id = self.id().await?;
        let number = u32::try_from(self.parts.len() + 1).map_err(|_| failed("too many parts"))?;
        let path = self.remote.path(&self.object);
        let query = [("partNumber".to_owned(), number.to_string()), ("uploadId".to_owned(), id)];
        // `held` keeps the part's memory reserved until the provider has answered.
        let Part { bytes, held } = part;
        let answer = self.remote.call(Step::Part, "PUT", &path, &query, bytes).await?;
        drop(held);
        accepted(answer.status)?;
        let etag = answer.header("etag").map(str::to_owned).ok_or_else(|| failed("the provider gave no part tag"))?;
        self.parts.push((number, etag));
        Ok(())
    }

    /// Completes the multipart upload with the parts sent so far.
    async fn complete(&mut self, id: String) -> Result<(), Error> {
        let mut body = String::from("<CompleteMultipartUpload>");
        for (number, etag) in &self.parts {
            body.push_str(&format!("<Part><PartNumber>{number}</PartNumber><ETag>{}</ETag></Part>", xml::escape(etag)));
        }
        body.push_str("</CompleteMultipartUpload>");
        let path = self.remote.path(&self.object);
        let query = [("uploadId".to_owned(), id)];
        let answer = self.remote.call(Step::Change, "POST", &path, &query, Bytes::from(body)).await?;
        accepted(answer.status)?;
        // S3 may answer 200 and then report a failure in the body. Only the result element is success.
        if !answer.text().is_ok_and(|text| text.contains("<CompleteMultipartUploadResult")) {
            return Err(failed("the provider did not complete the upload"));
        }
        self.upload_id = None;
        Ok(())
    }

    /// The last step: one PUT for a small file, or the last part and the completion.
    async fn finish(&mut self) -> Result<(), Error> {
        if self.upload_id.is_none() {
            let Part { bytes, held } = self.buffer.take();
            let path = self.remote.path(&self.object);
            let answer = self.remote.call(Step::Change, "PUT", &path, &[], bytes).await?;
            drop(held);
            return accepted(answer.status);
        }
        if !self.buffer.is_empty() {
            let last = self.buffer.take();
            self.put_part(last).await?;
        }
        let id = self.id().await?;
        self.complete(id).await
    }

    /// Ends a multipart upload that was not completed, so the provider frees its parts.
    async fn cancel(&mut self) -> Result<(), Error> {
        self.buffer.clear();
        if let Some(id) = self.upload_id.clone() {
            let path = self.remote.path(&self.object);
            let query = [("uploadId".to_owned(), id)];
            // The number is forgotten only once the provider has done it: a cancel
            // that is cut short or fails runs again.
            let status = self.remote.call(Step::Read, "DELETE", &path, &query, Bytes::new()).await?.status;
            // 404: the upload is gone already, for example because it was completed.
            if status != 404 {
                accepted(status)?;
            }
            self.upload_id = None;
        }
        Ok(())
    }
}

impl Upload for S3Upload {
    fn write(&mut self, data: Bytes) -> Fut<'_, ()> {
        Box::pin(async move {
            if self.buffer.adopt(&data).await? {
                return Ok(());
            }
            let mut data = data;
            while let Some(part) = self.buffer.fill(&mut data).await? {
                self.put_part(part).await?;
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

    use super::*;

    fn upload(server: &Server) -> S3Upload {
        let text = |value: &str| value.to_owned();
        let remote = Remote::new(server.url.clone(), text("b"), text("us-east-1"), text("a"), text("s")).expect("remote");
        S3Upload {
            remote: Arc::new(remote),
            object: text("t/a.bin"),
            buffer: Budget::new(64 * 1024 * 1024).buffer(),
            upload_id: None,
            parts: Vec::new(),
        }
    }

    // S3 can say 200 and report the failure in the body; the failed upload is then aborted.
    #[tokio::test]
    async fn an_error_in_a_200_completion_fails_and_the_upload_is_aborted() {
        let server = Server::start().await;
        server.answer([
            Reply::new(200).body("<InitiateMultipartUploadResult><UploadId>u1</UploadId></InitiateMultipartUploadResult>"),
            Reply::new(200).header("ETag", "\"one\""),
            Reply::new(200).header("ETag", "\"two\""),
            Reply::new(200).body("<?xml version=\"1.0\"?><Error><Code>InternalError</Code></Error>"),
            Reply::new(204),
        ]);
        let mut upload = upload(&server);
        upload.write(Bytes::from(vec![7u8; PART + 1])).await.expect("write");
        let error = upload.commit().await.expect_err("the body says it failed");
        assert_eq!(error.code(), "E_STORAGE");
        upload.abort().await.expect("abort");
        let last = server.seen().pop().expect("a request");
        assert!(last.head.starts_with("DELETE /b/t/a.bin?uploadId=u1 "));
    }

    #[tokio::test]
    async fn an_abort_that_failed_keeps_the_upload_to_abort_it_again() {
        let server = Server::start().await;
        server.answer([
            Reply::new(200).body("<UploadId>u1</UploadId>"),
            Reply::new(200).header("ETag", "\"one\""),
            Reply::new(500),
            Reply::new(204),
        ]);
        let mut upload = upload(&server);
        upload.write(Bytes::from(vec![7u8; PART])).await.expect("write");
        upload.abort().await.expect_err("the provider failed");
        upload.abort().await.expect("abort");
        let seen = server.seen();
        assert_eq!(seen.len(), 4);
        assert!(seen[3].head.starts_with("DELETE /b/t/a.bin?uploadId=u1 "));
    }

    #[tokio::test]
    async fn a_result_element_is_success() {
        let server = Server::start().await;
        server.answer([
            Reply::new(200).body("<UploadId>u1</UploadId>"),
            Reply::new(200).header("ETag", "\"one\""),
            Reply::new(200).body("<CompleteMultipartUploadResult xmlns=\"x\"></CompleteMultipartUploadResult>"),
        ]);
        let mut upload = upload(&server);
        upload.write(Bytes::from(vec![7u8; PART])).await.expect("write");
        upload.commit().await.expect("commit");
    }
}
