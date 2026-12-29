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
mod log;
mod marks;
mod notes;
mod plans;
mod walk;

use v2_sdk::{Error, Val};

use crate::audit::Audit;
use crate::db::Db;
use crate::fixed::Statement;
use crate::driver::Driver;
use crate::glue::{Glue, TokioPause};
use crate::backend::Backend;
use crate::model::{Catalog, FieldId, Kind, ModelId};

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
    /// With audited models: the plans that blank and that show the entries of a
    /// person, and the kind of the tenant in them.
    pub(crate) log: Option<Log>,
    /// The models with a mark of personal data.
    pub(crate) marked: std::collections::BTreeSet<ModelId>,
}

/// The statements of the audit log for one person.
pub(crate) struct Log {
    pub(crate) forget: usize,
    pub(crate) export: usize,
    /// The name of the log in the answers, such as `db.v2_audit`.
    pub(crate) table: String,
}

/// The `Person` fields whose rows an erase removes or empties: the audit log
/// keeps their users beside each entry, to find the entries at an erase.
pub(crate) fn removed_fields(catalog: &Catalog, raw: &Val) -> Result<Vec<(ModelId, FieldId)>, Error> {
    let marks = marks::decode(catalog, raw)?;
    let found = marks.owners.iter().flat_map(|(model, owners)| {
        owners.iter().filter(|owner| owner.mode != Mode::Keep).map(|owner| (*model, owner.field))
    });
    Ok(found.collect())
}

impl<D: Driver> Person<D> {
    /// Checks the marks and makes every statement ready.
    ///
    /// # Errors
    /// A mark cannot work. The message says what to change.
    pub fn build(db: &Db<D, TokioPause>, entry: &str, raw: &Val) -> Result<Self, Error> {
        Self::build_audited(db, entry, raw, None)
    }

    /// [`Person::build`] for an app with audited models.
    pub(crate) fn build_audited(db: &Db<D, TokioPause>, entry: &str, raw: &Val, audit: Option<&Audit>) -> Result<Self, Error> {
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
        // What an erase removes does not go into the log.
        let audit = audit.map(Audit::for_erase);
        let mut db = db.join_audited(catalog, &plans, &Default::default(), audit.as_ref())?;
        let log = match audit {
            Some(_) => {
                let first = db.plan_count();
                let text = |sql: &str, kinds: Vec<Kind>| Statement { sql: sql.into(), kinds, tenant: false };
                db.add_fixed(
                    "userdata",
                    &[
                        text("SELECT public.v2_audit_forget($1::text, $2::text)", vec![Kind::Int]),
                        text("SELECT id, entry FROM public.v2_audit_of_person($1::text, $2::text, $3::bigint)", vec![Kind::Int, Kind::Text]),
                    ],
                )?;
                let dot = if entry.is_empty() { "" } else { "." };
                Some(Log { forget: first, export: first + 1, table: format!("db.{entry}{dot}v2_audit") })
            }
            None => None,
        };
        let marked = marks.owners.keys().copied().chain(marks.personal.iter().map(|one| one.0)).collect();
        Ok(Self { db, sources, warnings, notes, log, marked })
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
