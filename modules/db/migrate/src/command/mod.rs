//! The `db` command: the words of `vector2 db` and the two words the engine sends
//! (`migrate` for `vector2 migrate`, `start` before `vector2 run`), on the revision
//! files and the models. Port of 1.0.0 `data/migrate/__init__.py` `_execute`.

mod change;
mod look;
mod start;
mod words;

use std::path::PathBuf;

use v2_db::model::Catalog;
use v2_sql::Dialect;

use crate::DONE;
use crate::error::Error;
use crate::history::{self, Revision};
use crate::introspect;
use crate::lock;
use crate::options::Options;
use crate::postgres as pg;
use crate::snapshot::{Snapshot, difference, same};
use crate::sql::Sql;
use crate::state::{Open, names_of, open_indexes, recorded, schema_after, without};

pub use words::{Action, Words, parse, precheck};

const FLAVORS: [&str; 3] = ["dev", "uat", "release"];

/// What the engine gives the command: the folder of the app, the entry (`""` for
/// `[db]`), the words after `db`, and the flavor (`dev`, `uat` or `release`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandCall {
    pub folder: PathBuf,
    pub entry: String,
    pub words: Vec<String>,
    pub flavor: String,
}

impl CommandCall {
    /// The options that name this database again, as a message tells them.
    pub(crate) fn at(&self) -> String {
        let name = if self.entry.is_empty() { "db" } else { &self.entry };
        format!("--database {name} --flavor {}", self.flavor)
    }

    fn migrations(&self) -> PathBuf {
        let folder = self.folder.join("migrations");
        if self.entry.is_empty() { folder } else { folder.join(&self.entry) }
    }
}

/// The answer to `start` that needs no database: it is switched off, or `dev`
/// runs without `--migrate`. None: the database is looked at.
#[must_use]
pub fn quiet_start(words: &Words, flavor: &str, options: &Options) -> Option<(i64, String)> {
    if words.action != Action::Start {
        return None;
    }
    if !options.check {
        return Some((DONE, "not checked: check = false".into()));
    }
    (flavor == FLAVORS[0] && !words.apply && !options.at_start).then(|| (DONE, String::new()))
}

/// Runs one command. The text is printed as it is. `3` means that something waits
/// for the developer and `4` that the app may start with a warning.
///
/// # Errors
/// The words are wrong, the schema drifted, a plan needs review, an approval is
/// stale, or a step fails. A failing revision keeps nothing.
pub async fn run<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    catalog: &Catalog,
    call: CommandCall,
    options: &Options,
) -> Result<(i64, String), Error> {
    let words = parse(&call.words)?;
    if !FLAVORS.contains(&call.flavor.as_str()) {
        return Err(Error::Usage("unknown flavor, use dev, uat or release".into()));
    }
    if !call.entry.is_empty() && !words::plain(&call.entry) {
        return Err(Error::Usage(format!("the database entry {} is not a plain name", call.entry)));
    }
    if let Some(answer) = quiet_start(&words, &call.flavor, options) {
        return Ok(answer);
    }
    let action = words.action;
    let nothing = catalog.models.is_empty() && options.module_steps.is_empty();
    if action == Action::Dev && nothing && !call.migrations().exists() {
        return Ok((DONE, String::new()));
    }
    // The texts of the catalog name a table with its schema when it is not in the search
    // path. A role with a path of its own would then see a drift that is not there.
    sql.rows(pg::PATH, &[]).await.map_err(Error::Database)?;
    let target = crate::desired::build(catalog, d)?;
    let job = Job { d, call: &call, words: &words, options, target };
    match action {
        Action::Start => start::run(sql, &job).await,
        Action::Status | Action::Inspect => look::run(sql, &job).await,
        Action::Migrate if words.plan => look::preview(sql, &job).await,
        Action::Generate | Action::Apply | Action::Migrate | Action::Rollback | Action::Dev => {
            // Taken before anything is read, so the commit of another machine is
            // never seen as drift.
            lock::acquire(sql, options.wait).await?;
            let result = change::run(sql, &job).await;
            lock::release(sql).await;
            result
        }
    }
}

/// What every word works with.
struct Job<'a> {
    d: &'a dyn Dialect,
    call: &'a CommandCall,
    words: &'a Words,
    options: &'a Options,
    target: Snapshot,
}

/// The files and the database, read once.
struct Seen {
    revisions: Vec<Revision>,
    count: usize,
    open: Vec<Open>,
    /// Without the indexes that are still to be built.
    current: Snapshot,
    live: Snapshot,
}

impl Job<'_> {
    fn revisions(&self) -> Result<Vec<Revision>, Error> {
        history::read_dir(&self.call.migrations())
    }

    async fn read<S: Sql>(&self, sql: &mut S) -> Result<Seen, Error> {
        let revisions = self.revisions()?;
        let count = recorded(sql, &revisions).await?;
        let open = open_indexes(sql).await?;
        let names = names_of(&revisions, &self.target);
        let waiting = |snapshot| without(snapshot, open.iter().map(|one| &one.index));
        let current = waiting(schema_after(&revisions, count));
        let live = waiting(introspect::read(sql, &names).await?);
        Ok(Seen { revisions, count, open, current, live })
    }
}

impl Seen {
    fn header(&self, flavor: &str) -> String {
        let pending = self.revisions.len() - self.count;
        format!("{flavor}: {} applied, {pending} pending", self.count)
    }

    /// The line about the indexes that an earlier run left, or nothing.
    fn still_open(&self) -> String {
        if self.open.is_empty() {
            return String::new();
        }
        let names: Vec<&str> = self.open.iter().map(|one| one.index.name.as_str()).collect();
        format!("\nStill to be built: {}", names.join(", "))
    }

    fn drift(&self) -> Option<String> {
        (!same(&self.live, &self.current)).then(|| difference(&self.current, &self.live))
    }

    /// The models differ from what the newest file records.
    fn unrecorded(&self, target: &Snapshot) -> bool {
        !same(&schema_after(&self.revisions, self.revisions.len()), target)
    }
}
