//! An Azure upload. A file under one part is one `Put Blob` at commit. A larger one
//! goes as blocks of 8 MiB, and the block list at the end makes the blob. Nothing
//! is visible before that. A broken upload leaves only uncommitted blocks, which
//! Azure drops by itself, so there is nothing to cancel.

use std::sync::Arc;

use base64::Engine;
use v2_sdk::Error;
use v2_storage::error::failed;
use v2_storage::http::{Step, accepted};
use v2_storage::{Bytes, Fut, Part, PartBuffer, Upload};

use crate::remote::Remote;

pub struct AzureUpload {
    pub remote: Arc<Remote>,
    pub blob: String,
    pub buffer: PartBuffer,
    /// Random for each upload: two uploads of one blob never share a block id.
    pub nonce: [u8; 4],
    /// The ids of the blocks the service has taken, in order.
    pub ids: Vec<String>,
}

/// The random part of one upload's block ids.
pub fn nonce() -> Result<[u8; 4], Error> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|_| failed("the system has no random numbers"))?;
    Ok(bytes)
}

/// The id of block `index`: base64 of the upload's nonce and the number, 8 bytes.
/// Every id of a blob has the same length, which Azure asks for; 1.0.0 used 8 bytes
/// too, so its blobs can be replaced.
pub fn block_id(nonce: [u8; 4], index: u32) -> String {
    let mut id = [0u8; 8];
    id[..4].copy_from_slice(&nonce);
    id[4..].copy_from_slice(&index.to_be_bytes());
    base64::engine::general_purpose::STANDARD.encode(id)
}

impl AzureUpload {
    async fn put_block(&mut self, part: Part) -> Result<(), Error> {
        let index = u32::try_from(self.ids.len()).map_err(|_| failed("too many blocks"))?;
        let id = block_id(self.nonce, index);
        let path = self.remote.blob_path(&self.blob);
        let query = [("comp".to_owned(), "block".to_owned()), ("blockid".to_owned(), id.clone())];
        // `held` keeps the part's memory reserved until the provider has answered.
        let Part { bytes, held } = part;
        let answer = self.remote.call(Step::Part, "PUT", &path, &query, &[], bytes).await?;
        drop(held);
        accepted(answer.status)?;
        self.ids.push(id);
        Ok(())
    }

    /// The last step: one `Put Blob` for a small file, or the last block and the list.
    async fn finish(&mut self) -> Result<(), Error> {
        let path = self.remote.blob_path(&self.blob);
        if self.ids.is_empty() {
            let Part { bytes, held } = self.buffer.take();
            let extra = [("x-ms-blob-type".to_owned(), "BlockBlob".to_owned())];
            let answer = self.remote.call(Step::Change, "PUT", &path, &[], &extra, bytes).await?;
            drop(held);
            return accepted(answer.status);
        }
        if !self.buffer.is_empty() {
            let last = self.buffer.take();
            self.put_block(last).await?;
        }
        // `Uncommitted`: when another upload won and our blocks are gone, the list fails.
        let mut xml = String::from(r#"<?xml version="1.0" encoding="utf-8"?><BlockList>"#);
        for id in &self.ids {
            xml.push_str(&format!("<Uncommitted>{id}</Uncommitted>"));
        }
        xml.push_str("</BlockList>");
        let query = [("comp".to_owned(), "blocklist".to_owned())];
        let answer = self.remote.call(Step::Change, "PUT", &path, &query, &[], Bytes::from(xml)).await?;
        accepted(answer.status)
    }
}

impl Upload for AzureUpload {
    fn write(&mut self, data: Bytes) -> Fut<'_, ()> {
        Box::pin(async move {
            if self.buffer.adopt(&data).await? {
                return Ok(());
            }
            let mut data = data;
            while let Some(part) = self.buffer.fill(&mut data).await? {
                self.put_block(part).await?;
            }
            Ok(())
        })
    }

    fn commit(&mut self) -> Fut<'_, ()> {
        Box::pin(self.finish())
    }

    fn abort(&mut self) -> Fut<'_, ()> {
        // The blocks are not a blob. The service drops them when no block list follows.
        self.discard();
        Box::pin(async { Ok(()) })
    }

    fn discard(&mut self) {
        self.buffer.clear();
        self.ids.clear();
    }
}

#[cfg(test)]
mod tests {
    use v2_storage::Budget;
    use v2_storage::cloud::PART;
    use v2_storage::fake::{Reply, Server};

    use super::*;
    use crate::remote::Auth;

    #[tokio::test]
    async fn two_uploads_of_one_blob_use_different_ids_of_one_length() {
        let server = Server::start().await;
        server.answer([Reply::new(201), Reply::new(201), Reply::new(201)]);
        let remote = Arc::new(Remote::new(server.url.clone(), "c".to_owned(), Auth::Sas("sig=x".to_owned())).expect("remote"));
        let budget = Budget::new(64 * 1024 * 1024);
        let make = || AzureUpload {
            remote: Arc::clone(&remote),
            blob: "t/a.bin".to_owned(),
            buffer: budget.buffer(),
            nonce: nonce().expect("random"),
            ids: Vec::new(),
        };
        let (mut first, mut second) = (make(), make());
        first.write(Bytes::from(vec![1u8; PART])).await.expect("first");
        second.write(Bytes::from(vec![2u8; PART])).await.expect("second");
        assert_ne!(first.ids[0], second.ids[0]);
        assert_eq!(first.ids[0].len(), second.ids[0].len());
        first.commit().await.expect("commit");
        let list = server.seen().pop().expect("a request");
        let body = String::from_utf8(list.body).expect("text");
        assert!(body.contains(&format!("<Uncommitted>{}</Uncommitted>", first.ids[0])));
    }

    #[test]
    fn ids_of_one_upload_are_in_order() {
        assert_eq!(block_id([0; 4], 1), "AAAAAAAAAAE=");
        assert_eq!(block_id([1; 4], 0).len(), block_id([1; 4], 49_999).len());
    }
}
