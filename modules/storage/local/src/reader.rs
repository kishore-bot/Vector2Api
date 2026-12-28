//! A file on local disk read in pieces, the whole of it or a range. The handle is
//! closed when the reader is dropped, which a cut-short read or a closed stream
//! both do.

use std::sync::Arc;

use bytes::Bytes;
use v2_sdk::Error;
use v2_storage::limits::CHUNK;
use v2_storage::{Fut, Jobs, Reader};

use crate::dirs::{self, Handle};

pub struct LocalReader {
    pub file: Arc<Handle>,
    /// The size of the whole file.
    pub size: u64,
    /// Where the next read starts.
    pub offset: u64,
    /// Bytes still to hand out.
    pub left: u64,
    pub jobs: Jobs,
}

/// One piece of at most `want` bytes at `offset`. `None` at the end of the file.
fn piece(file: &Handle, offset: u64, want: usize) -> Result<Option<Vec<u8>>, Error> {
    let mut buf = vec![0u8; want];
    let read = dirs::read_at(file, &mut buf, offset)?;
    buf.truncate(read);
    Ok((read > 0).then_some(buf))
}

impl Reader for LocalReader {
    fn size(&self) -> u64 {
        self.size
    }

    fn next(&mut self) -> Fut<'_, Option<Bytes>> {
        Box::pin(async move {
            let want = usize::try_from(self.left).map_or(CHUNK, |left| left.min(CHUNK));
            if want == 0 {
                return Ok(None);
            }
            let file = Arc::clone(&self.file);
            let offset = self.offset;
            let Some(read) = self.jobs.run(move || piece(&file, offset, want)).await? else {
                return Ok(None);
            };
            self.offset += read.len() as u64;
            self.left -= read.len() as u64;
            Ok(Some(Bytes::from(read)))
        })
    }
}
