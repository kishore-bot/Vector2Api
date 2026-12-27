//! The personal data of the app's models. A mark on a field says whose row it is
//! (`Person`), what an erase empties (`Personal`) and what only looks like a
//! person (`NotPersonal`). All statements are made ready at the start, over the
//! same tables without soft delete and without the rules of `only`: rows that
//! are only marked as deleted are shown and really removed.
//!
//! What holds in every statement: the tenant of the asker and the user, also in
//! the delete of a chain, which walks up to the user field in the statement. What
//! is read is compared again in Rust, exactly.

mod check;
mod marks;
mod notes;
mod plans;
mod walk;

use v2_sdk::{Error, Val};

use crate::db::Db;
use crate::driver::Driver;
use crate::glue::{Glue, TokioPause};
use crate::backend::Backend;
use crate::model::{FieldId, ModelId};

pub(crate) use marks::Mode;
pub use crate::person_wire::{Ask, Part, Removed, read_erase, read_export};

/// The rows that one plan reads: of `model`, whose `field` holds the user id or a
/// key of the level above.
pub(crate) struct Level {
    pub(crate) model: ModelId,
    pub(crate) field: FieldId,
    /// The number of its `page` plan.
    pub(crate) page: usize,
}

/// One table with rows of a person, from the row that names the user down to it.
pub(crate) struct Source {
    pub(crate) table: String,
    /// "" for rows that an erase removes or empties, else why they stay.
    pub(crate) kept: String,
    pub(crate) mode: Mode,
    /// The first level holds the user id; the last one is the table.
    pub(crate) path: Vec<Level>,
    /// The number of the plan that removes or empties rows of the last level.
    pub(crate) drop: Option<usize>,
}

/// The personal data of the app's models in one database entry.
pub struct Person<D: Driver> {
    pub(crate) db: Db<D, TokioPause>,
    /// Longest paths first: a row is gone before the row that says whose it is.
    pub(crate) sources: Vec<Source>,
    warnings: Vec<String>,
    notes: Vec<String>,
}

impl<D: Driver> Person<D> {
    /// Checks the marks and makes every statement ready.
    ///
    /// # Errors
    /// A mark cannot work. The message says what to change.
    pub fn build(db: &Db<D, TokioPause>, entry: &str, raw: &Val) -> Result<Self, Error> {
        let refused = |why: String| Error::refused("E_VALIDATION", why);
        let mut catalog = db.catalog().clone();
        let marks = marks::decode(&catalog, raw)?;
        check::check(&catalog, &marks).map_err(refused)?;
        let paths = check::paths(&catalog, &marks).map_err(refused)?;
        let warnings = notes::warnings(&catalog, &marks);
        let notes = notes::notes(&marks);
        for model in &mut catalog.models {
            model.deleted = None;
        }
        let (plans, sources) = plans::build(&catalog, &marks, &paths, entry);
        let db = db.join_ruled(catalog, &plans, &Default::default())?;
        Ok(Self { db, sources, warnings, notes })
    }

    /// `(warnings, notes)`.
    #[must_use]
    pub fn notes(&self) -> (Vec<String>, Vec<String>) {
        (self.warnings.clone(), self.notes.clone())
    }
}

impl<B: Backend> Glue<B> {
    pub(crate) fn person(&self, entry: &str) -> Option<std::sync::Arc<Person<B::Driver>>> {
        self.lock().loads.iter().find(|load| load.entry == entry && load.person.is_some())?.person.clone()
    }
}
