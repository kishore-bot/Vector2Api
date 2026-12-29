//! The `db` command: the words of `vector2 db` and the two words the engine sends
//! (`migrate` for `vector2 migrate`, `start` before `vector2 run`), on the revision
//! files and the models. Port of 1.0.0 `data/migrate/__init__.py` `_execute`.

mod audit;
mod change;
mod look;
mod start;
mod words;

use std::path::PathBuf;

use v2_db::model::Catalog;

use crate::DONE;
use crate::apply;
use crate::step::Step;
use crate::database::Database;
use crate::error::Error;
use crate::history::{self, Revision};
use crate::kept::{self, Kept};
use crate::options::Options;
use crate::snapshot::{Snapshot, difference, same};
use crate::sql::Sql;
use crate::state::{Open, names_of, recorded, schema_after, without};
use crate::takeover;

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
pub async fn run<S: Sql, D: Database>(
    sql: &mut S,
    d: &D,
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
    if action == Action::Audit {
        return audit::run(sql, &words).await;
    }
    let nothing = catalog.models.is_empty() && options.module_steps.is_empty();
    if action == Action::Dev && nothing && !call.migrations().exists() {
        return Ok((DONE, String::new()));
    }
    d.prepare(sql).await?;
    let target = d.desired(catalog)?;
    let job = Job { d, call: &call, words: &words, options, target };
    match action {
        Action::Start => start::run(sql, &job).await,
        Action::Status | Action::Inspect => look::run(sql, &job).await,
        Action::Migrate if words.plan => look::preview(sql, &job).await,
        // Answered above.
        Action::Audit => Err(Error::Usage("audit takes no models".into())),
        Action::Generate | Action::Apply | Action::Migrate | Action::Rollback | Action::Dev => {
            // Taken before anything is read, so the commit of another machine is
            // never seen as drift.
            d.lock(sql, options.wait).await?;
            let result = change::run(sql, &job).await;
            let ended = d.unlock(sql, result.is_ok()).await;
            result.and_then(|answer| ended.map(|()| answer))
        }
    }
}

/// What every word works with.
struct Job<'a, D: Database> {
    d: &'a D,
    call: &'a CommandCall,
    words: &'a Words,
    options: &'a Options,
    target: Snapshot,
}

/// The files and the database, read once.
struct Seen {
    revisions: Vec<Revision>,
    /// What the history says.
    recorded: usize,
    /// What counts as applied: more than `recorded` when a database is taken over.
    count: usize,
    /// The schema that the pending revisions start from.
    base: Snapshot,
    open: Vec<Open>,
    /// Without the indexes that are still to be built.
    current: Snapshot,
    live: Snapshot,
    /// A revision stopped half way.
    unfinished: bool,
    /// Made by hand, and left out of `live`.
    kept: Kept,
}

impl<D: Database> Job<'_, D> {
    fn revisions(&self) -> Result<Vec<Revision>, Error> {
        history::read_dir(&self.call.migrations())
    }

    async fn read<S: Sql>(&self, sql: &mut S) -> Result<Seen, Error> {
        let revisions = self.revisions()?;
        let recorded = recorded(self.d, sql, &revisions).await?;
        let open = self.d.open_indexes(sql).await?;
        let names = names_of(&revisions, &self.target);
        let waiting = |snapshot| without(snapshot, open.iter().map(|one| &one.index));
        let live = self.d.live(sql, &names).await?;
        let (live, kept) = kept::hide(self.d, sql, &revisions, &self.target, recorded, live).await?;
        let live = waiting(live);
        let place = takeover::place(true, &revisions, recorded, &live);
        // Between two revisions is where the next `migrate` goes on, not drift.
        let unfinished = self.d.unfinished(sql).await?;
        let current = if unfinished { live.clone() } else { waiting(place.base.clone()) };
        Ok(Seen { revisions, recorded, count: place.count, base: place.base, open, current, live, unfinished, kept })
    }
}

impl Seen {
    /// What `migrate` would run.
    fn changes<D: Database>(&self, d: &D) -> Result<Vec<(&Revision, Vec<Step>)>, Error> {
        let changes = apply::changes(d, &self.revisions, self.count, &self.base, &self.live, self.unfinished)?;
        let steps = changes.iter().flat_map(|(_, steps)| steps);
        let wanted = schema_after(&self.revisions, self.revisions.len());
        takeover::refuse(self.recorded, &self.live, &wanted, steps)?;
        Ok(changes)
    }

    fn header(&self, flavor: &str) -> String {
        let pending = self.revisions.len() - self.count;
        let mut text = format!("{flavor}: {} applied, {pending} pending", self.recorded);
        if self.count > self.recorded {
            text.push_str(&format!(
                "
The database has the schema of revision {}: it is recorded, and nothing of it runs",
                self.count
            ));
        } else if self.recorded == 0 && !self.base.is_empty() {
            text.push_str("
The database has tables without a history: the plan starts from what they are");
        }
        text.push_str(&kept::text(&self.kept, &self.live));
        text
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

    /// What the newest file records, or what the database has when there is none.
    fn latest(&self) -> Snapshot {
        if self.revisions.is_empty() {
            self.base.clone()
        } else {
            schema_after(&self.revisions, self.revisions.len())
        }
    }
}
