//! The commands that this module sends, with the session of a transaction or
//! without one.

use std::time::Duration;

use futures_util::TryStreamExt;
use mongodb::bson::raw::RawDocumentBuf;
use mongodb::bson::Document;
use mongodb::options::{ReturnDocument, UpdateModifications, WriteConcern};
use mongodb::{ClientSession, Collection, Database};
use v2_db::driver::Fault;

use crate::fault::fault;
use crate::queue::Turn;

/// Where the statements of a run go.
pub(crate) struct Link<'a> {
    pub db: &'a Database,
    pub session: Option<&'a mut ClientSession>,
    /// The longest a read may run on the server.
    pub limit: Duration,
    /// The queue of the transaction, when the statement is in one.
    pub turn: Option<Turn<'a>>,
}

/// What a find asks for besides its filter.
#[derive(Default)]
pub(crate) struct Ask {
    pub projection: Document,
    pub sort: Option<Document>,
    pub limit: Option<i64>,
}

impl Link<'_> {
    /// The session, for a command that is sent now: its snapshot starts.
    fn sending(&mut self) -> Option<&mut ClientSession> {
        let session = self.session.as_deref_mut()?;
        if let Some(turn) = self.turn.as_mut() {
            turn.locks.sent = true;
        }
        Some(session)
    }

    pub async fn find(
        &mut self,
        coll: &Collection<RawDocumentBuf>,
        filter: Document,
        ask: Ask,
    ) -> Result<Vec<RawDocumentBuf>, Fault> {
        let mut action = coll.find(filter).projection(ask.projection);
        if let Some(sort) = ask.sort {
            action = action.sort(sort);
        }
        if let Some(limit) = ask.limit {
            // One batch: the default first batch is 101 rows, and then a second trip.
            let batch = u32::try_from(limit).unwrap_or(u32::MAX).saturating_add(1);
            action = action.limit(limit).batch_size(batch);
        }
        let mut out = Vec::new();
        match self.sending() {
            Some(session) => {
                let mut cursor = action.session(&mut *session).await.map_err(|e| fault(&e))?;
                while let Some(document) = cursor.next(session).await {
                    out.push(document.map_err(|e| fault(&e))?);
                }
            }
            None => {
                let cursor = action.max_time(self.limit).await.map_err(|e| fault(&e))?;
                out = cursor.try_collect().await.map_err(|e| fault(&e))?;
            }
        }
        Ok(out)
    }

    pub async fn aggregate(
        &mut self,
        coll: &Collection<RawDocumentBuf>,
        pipeline: Vec<Document>,
    ) -> Result<Vec<RawDocumentBuf>, Fault> {
        let action = coll.aggregate(pipeline).with_type::<RawDocumentBuf>();
        let mut out = Vec::new();
        match self.sending() {
            Some(session) => {
                let mut cursor = action.session(&mut *session).await.map_err(|e| fault(&e))?;
                while let Some(document) = cursor.next(session).await {
                    out.push(document.map_err(|e| fault(&e))?);
                }
            }
            None => {
                let cursor = action.max_time(self.limit).await.map_err(|e| fault(&e))?;
                out = cursor.try_collect().await.map_err(|e| fault(&e))?;
            }
        }
        Ok(out)
    }

    /// Writes need a transaction: a check after them must be able to undo them.
    fn writing(&mut self) -> Result<&mut ClientSession, Fault> {
        self.sending()
            .ok_or_else(|| Fault::Broken("a write or a lock runs in a write transaction".into()))
    }

    pub async fn insert(
        &mut self,
        coll: &Collection<RawDocumentBuf>,
        documents: &[RawDocumentBuf],
    ) -> Result<(), Fault> {
        let session = self.writing()?;
        match documents {
            [] => return Ok(()),
            [one] => coll.insert_one(one).session(session).await.map(|_| ()),
            many => coll.insert_many(many).session(session).await.map(|_| ()),
        }
        .map_err(|e| fault(&e))
    }

    /// Changes every row of the filter. Answers the rows found, changed or not.
    pub async fn update(
        &mut self,
        coll: &Collection<RawDocumentBuf>,
        filter: Document,
        change: impl Into<UpdateModifications>,
    ) -> Result<u64, Fault> {
        let session = self.writing()?;
        coll.update_many(filter, change)
            .session(session)
            .await
            .map(|done| done.matched_count)
            .map_err(|e| fault(&e))
    }

    /// Changes the first row of the filter and gives it as it is after. Without a
    /// session the change is stored at once, so a `take` alone uses this.
    pub async fn change_one(
        &mut self,
        coll: &Collection<RawDocumentBuf>,
        filter: Document,
        change: impl Into<UpdateModifications>,
        wanted: Document,
    ) -> Result<Option<RawDocumentBuf>, Fault> {
        let action = coll
            .find_one_and_update(filter, change)
            .projection(wanted)
            .return_document(ReturnDocument::After);
        match self.sending() {
            Some(session) => action.session(session).await,
            None => action.write_concern(WriteConcern::majority()).max_time(self.limit).await,
        }
        .map_err(|e| fault(&e))
    }

    /// Adds the row that the pipeline makes for a filter that matches none.
    pub async fn add_one(
        &mut self,
        coll: &Collection<RawDocumentBuf>,
        filter: Document,
        pipeline: Vec<Document>,
        wanted: Document,
    ) -> Result<RawDocumentBuf, Fault> {
        let session = self.writing()?;
        coll.find_one_and_update(filter, pipeline)
            .upsert(true)
            .projection(wanted)
            .return_document(ReturnDocument::After)
            .session(session)
            .await
            .map_err(|e| fault(&e))?
            .ok_or_else(|| Fault::Broken("an add gave no row".into()))
    }

    pub async fn delete(&mut self, coll: &Collection<RawDocumentBuf>, filter: Document) -> Result<u64, Fault> {
        let session = self.writing()?;
        coll.delete_many(filter)
            .session(session)
            .await
            .map(|done| done.deleted_count)
            .map_err(|e| fault(&e))
    }

    pub async fn command(&mut self, command: Document) -> Result<Document, Fault> {
        let db = self.db;
        let session = self.writing()?;
        db.run_command(command).session(session).await.map_err(|e| fault(&e))
    }
}
