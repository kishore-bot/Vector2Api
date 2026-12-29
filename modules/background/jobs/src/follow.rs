//! What a job of a batch or of a saga moves when it ends. It is written in the
//! transaction of the end, so the two never differ.

use v2_sdk::Error;

use crate::core::Core;
use crate::ids;
use crate::run::port::{Claimed, End};
use crate::saga::{self, Part};
use crate::batch;

/// How a job that does not run again ended.
pub(crate) enum Ended<'a> {
    Done(Option<&'a [u8]>),
    Dead { class: &'a str, text: &'a str },
}

/// The class of a job that did not run because its batch was cancelled.
pub(crate) const CANCELLED: &str = "BatchCancelled";

/// Moves on what the job `id` belongs to. Gives the batch to look at after the
/// commit: it may have ended.
pub(crate) async fn follow(core: &Core, transaction: i64, id: &str, ended: Ended<'_>) -> Result<Option<String>, Error> {
    if let Some(found) = batch::end::member_ended(core, transaction, id, &ended).await? {
        return Ok(Some(found));
    }
    saga::advance::ended(core, transaction, id, ended).await?;
    Ok(None)
}

/// Before a marked job runs.
pub(crate) async fn gate(core: &Core, job: &Claimed) -> Result<Option<End>, Error> {
    if batch::end::cancelled(core, None, &job.id).await? {
        let text = "the batch was cancelled".to_owned();
        return Ok(Some(End::Dead { class: CANCELLED.to_owned(), text }));
    }
    let part = core.registry().await?.get(&job.name).map(|job| &job.part);
    if part.is_none_or(|part| *part == Part::Job) {
        return Ok(None);
    }
    saga::advance::gate(core, &job.id).await
}

impl Core {
    /// Ends a try, only with its token. False: the lease is lost.
    pub(crate) async fn end_try(&self, id: &str, token: &str, end: &End, answer: Option<&[u8]>) -> Result<bool, Error> {
        if !ids::marked(id) {
            return self.write_end(None, id, token, end).await;
        }
        let transaction = self.begin().await?;
        let number = transaction.id();
        // A job of a cancelled batch gets no new try.
        let dropped;
        let end = match end {
            End::Again { .. } if batch::end::cancelled(self, Some(number), id).await? => {
                dropped = End::Dead { class: CANCELLED.to_owned(), text: "the batch was cancelled".to_owned() };
                &dropped
            }
            end => end,
        };
        if !self.write_end(Some(number), id, token, end).await? {
            return Ok(false);
        }
        let ended = match end {
            End::Done => Some(Ended::Done(answer)),
            End::Dead { class, text } => Some(Ended::Dead { class, text }),
            End::Again { .. } => None,
        };
        let found = match ended {
            Some(ended) => follow(self, number, id, ended).await?,
            None => None,
        };
        transaction.commit().await?;
        self.wake.notify_one();
        if let Some(batch) = found {
            batch::end::try_close(self, &batch).await;
        }
        Ok(true)
    }
}
