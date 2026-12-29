//! Where notes are kept: the database. The memory book keeps them too, so that the
//! loop is tested without one; `ready` refuses memory in an app without a database.

use v2_db_use::{Param, Reason, Row, Time, reason};
use v2_sdk::Error;

use super::Note;
use super::tables::*;
use crate::book::db::DbBook;
use crate::book::mem::MemBook;
use crate::book::tables::{ID, MADE};
use crate::core::Books;
use crate::run::today;

/// A note with its vector, as a recall by meaning reads it.
#[derive(Clone, Debug)]
pub(crate) struct Vectored {
    pub(crate) note: Note,
    pub(crate) vector: Vec<u8>,
    /// "" when there is no vector.
    pub(crate) model: String,
}

pub(crate) trait Notes {
    /// Stores one note, or `None` when the user has `most` that did not expire.
    async fn add_note(&self, tenant: &str, user: &str, text: &str, seconds: i64, most: i64)
    -> Result<Option<Note>, Error>;
    /// The notes of this user that did not expire, the newest first.
    async fn notes(&self, tenant: &str, user: &str, most: i64) -> Result<Vec<Note>, Error>;
    async fn forget_note(&self, tenant: &str, user: &str, id: &str) -> Result<bool, Error>;
    async fn forget_notes(&self, tenant: &str, user: &str) -> Result<i64, Error>;
    /// As `notes`, each with its vector.
    async fn vectored(&self, tenant: &str, user: &str, most: i64) -> Result<Vec<Vectored>, Error>;
    /// Nothing happens when the note is gone.
    async fn set_vector(&self, tenant: &str, user: &str, id: &str, model: &str, vector: &[u8]) -> Result<(), Error>;
}

fn note_of(row: &Row) -> Result<Note, Error> {
    let (made, expires): (Time, Time) = (row.get(MADE)?, row.get(EXPIRES)?);
    Ok(Note { id: row.get(ID)?, text: row.get(TEXT)?, made: made.0, expires: expires.0 })
}

impl DbBook {
    /// Removes one block of expired notes, and says how many were found.
    pub(crate) async fn clean_notes(&self, most: i64) -> Result<i64, Error> {
        let found = self.store.run(OLD_NOTES, None, None, &[most.into()]).await?.rows()?;
        let ids = found.iter().map(|row| row.get::<String>(ID)).collect::<Result<Vec<_>, _>>()?;
        let many = i64::try_from(ids.len()).unwrap_or(most);
        if many > 0 {
            self.store.run(DROP_OLD_NOTES, None, None, &[ids.into()]).await?;
        }
        Ok(many)
    }
}

impl Notes for DbBook {
    async fn add_note(&self, tenant: &str, user: &str, text: &str, seconds: i64, most: i64)
    -> Result<Option<Note>, Error> {
        let who = format!("u:{user}");
        let args: [Param; 7] =
            [tenant.into(), user.into(), who.into(), today().into(), text.into(), seconds.into(), most.into()];
        match self.store.run(ADD_NOTE, None, None, &args).await {
            Ok(answer) => note_of(&answer.row()?).map(Some),
            Err(error) if error.code() == "E_CONFLICT" => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn notes(&self, tenant: &str, user: &str, most: i64) -> Result<Vec<Note>, Error> {
        let args = [tenant.into(), user.into(), most.into()];
        self.store.run(LIST_NOTES, None, None, &args).await?.rows()?.iter().map(note_of).collect()
    }

    async fn forget_note(&self, tenant: &str, user: &str, id: &str) -> Result<bool, Error> {
        match self.store.run(FORGET_NOTE, None, None, &[tenant.into(), user.into(), id.into()]).await {
            Ok(answer) => Ok(answer.count()? == 1),
            // An id that no row can have.
            Err(error) if reason(&error) == Reason::Invalid => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn forget_notes(&self, tenant: &str, user: &str) -> Result<i64, Error> {
        self.store.run(FORGET_NOTES, None, None, &[tenant.into(), user.into()]).await?.count()
    }

    async fn vectored(&self, tenant: &str, user: &str, most: i64) -> Result<Vec<Vectored>, Error> {
        let args = [tenant.into(), user.into(), most.into()];
        let rows = self.store.run(NOTE_VECTORS, None, None, &args).await?.rows()?;
        rows.iter()
            .map(|row| {
                Ok(Vectored {
                    note: note_of(row)?,
                    vector: row.get::<Option<Vec<u8>>>(VECTOR)?.unwrap_or_default(),
                    model: row.get::<Option<String>>(VECTOR_MODEL)?.unwrap_or_default(),
                })
            })
            .collect()
    }

    async fn set_vector(&self, tenant: &str, user: &str, id: &str, model: &str, vector: &[u8]) -> Result<(), Error> {
        let args = [tenant.into(), user.into(), id.into(), vector.into(), model.into()];
        self.store.run(SET_VECTOR, None, None, &args).await?.count().map(drop)
    }
}

impl Notes for MemBook {
    async fn add_note(&self, tenant: &str, user: &str, text: &str, seconds: i64, most: i64)
    -> Result<Option<Note>, Error> {
        Ok(self.held.add(tenant, user, text, seconds, most))
    }

    async fn notes(&self, tenant: &str, user: &str, most: i64) -> Result<Vec<Note>, Error> {
        Ok(self.held.list(tenant, user, most))
    }

    async fn forget_note(&self, tenant: &str, user: &str, id: &str) -> Result<bool, Error> {
        Ok(self.held.drop_of(tenant, user, Some(id)) == 1)
    }

    async fn forget_notes(&self, tenant: &str, user: &str) -> Result<i64, Error> {
        Ok(self.held.drop_of(tenant, user, None))
    }

    async fn vectored(&self, tenant: &str, user: &str, most: i64) -> Result<Vec<Vectored>, Error> {
        Ok(self.held.vectored(tenant, user, most))
    }

    async fn set_vector(&self, tenant: &str, user: &str, id: &str, model: &str, vector: &[u8]) -> Result<(), Error> {
        self.held.set_vector(tenant, user, id, model, vector);
        Ok(())
    }
}

macro_rules! each {
    ($books:expr, $book:ident => $call:expr) => {
        match $books {
            Books::Db($book) => $call,
            Books::Mem($book) => $call,
        }
    };
}

impl Notes for Books {
    async fn add_note(&self, tenant: &str, user: &str, text: &str, seconds: i64, most: i64)
    -> Result<Option<Note>, Error> {
        each!(self, book => book.add_note(tenant, user, text, seconds, most).await)
    }

    async fn notes(&self, tenant: &str, user: &str, most: i64) -> Result<Vec<Note>, Error> {
        each!(self, book => book.notes(tenant, user, most).await)
    }

    async fn forget_note(&self, tenant: &str, user: &str, id: &str) -> Result<bool, Error> {
        each!(self, book => book.forget_note(tenant, user, id).await)
    }

    async fn forget_notes(&self, tenant: &str, user: &str) -> Result<i64, Error> {
        each!(self, book => book.forget_notes(tenant, user).await)
    }

    async fn vectored(&self, tenant: &str, user: &str, most: i64) -> Result<Vec<Vectored>, Error> {
        each!(self, book => book.vectored(tenant, user, most).await)
    }

    async fn set_vector(&self, tenant: &str, user: &str, id: &str, model: &str, vector: &[u8]) -> Result<(), Error> {
        each!(self, book => book.set_vector(tenant, user, id, model, vector).await)
    }
}
