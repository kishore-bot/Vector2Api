//! Removing what is old, in the background: stored runs hold questions, arguments
//! and results, so none stays for ever. Safe on many workers at once.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::sleep;
use v2_sdk::Error;

use crate::book::Book;
use crate::core::Core;
use crate::run::today;

/// The most rows of one table in one block, and the most blocks in one go.
const BLOCK: i64 = 200;
const BLOCKS: usize = 20;
const EVERY: Duration = Duration::from_secs(600);
/// Spend of a day is kept this long, in days.
const SPEND_DAYS: i64 = 40;

/// One go: blocks until there is no full one, or the limit of blocks is reached.
pub(crate) async fn once<B: Book>(book: &B, keep: i64) -> Result<(), Error> {
    for _ in 0..BLOCKS {
        if book.clean(keep, today() - SPEND_DAYS, BLOCK).await? < BLOCK {
            break;
        }
    }
    Ok(())
}

/// Runs until it is dropped.
pub(crate) async fn serve(core: Arc<Core>) {
    loop {
        if let Err(error) = once(&core.books, core.settings.keep).await {
            core.warn(&format!("agents: removing old runs failed ({}), it is tried again", error.code()));
        }
        sleep(EVERY).await;
    }
}
