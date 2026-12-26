//! The `db` command: the words of `vector2 db` (`help`, `status`, `generate`,
//! `inspect`, `apply`, `migrate`, `rollback`, `dev`) on the revision files and the
//! models. Port of 1.0.0 `data/migrate/__init__.py` `_execute` and `cli/database.py`.
//! The texts that a person reads are 1.0.0 texts where they still fit.

use std::collections::BTreeMap;
use std::path::PathBuf;

use v2_db::model::Catalog;
use v2_sql::Dialect;

use crate::apply::{names_of, recorded, review, schema_after, token};
use crate::desired::build as desired;
use crate::error::Error;
use crate::history::{self, Revision};
use crate::introspect;
use crate::plan::plan;
use crate::postgres as pg;
use crate::snapshot::{Snapshot, difference, same};
use crate::sql::Sql;
use crate::step::{Risk, Step, describe};

const UNKNOWN: &str = "unknown migration action, see vector2 db --help";
const HELP: &str = "\
vector2 db WORD [options]

  status            what is applied, and how the models differ from the database
  generate [NAME]   write a migration for the changes of the models (dev only)
  inspect           show the pending migrations, their SQL and the approval digest
  apply             run the pending migrations
  migrate           generate and apply (dev only)
  rollback          undo the last migration, if no stored data is lost

  --approve DIGEST  accept exactly the plan that inspect showed
  --rename OLD=NEW  a column (table.old=new) or a table (old=new) got a new name; repeat as needed
  --database NAME   use [db.NAME] instead of [db]
  --flavor FLAVOR   dev, uat or release";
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Status,
    Generate,
    Inspect,
    Apply,
    Migrate,
    Rollback,
    Dev,
}

/// The words, read. `name` is the revision name of `generate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words {
    pub action: Action,
    pub name: String,
    pub approve: Option<String>,
    pub renames: BTreeMap<String, String>,
}

/// Reads the words of the command. Each option is allowed for the actions of 1.0.0
/// only: `--approve` for apply, migrate and rollback; `--rename` for generate and migrate.
///
/// # Errors
/// A word, option or rename is wrong. The text says what to write.
pub fn parse(words: &[String]) -> Result<Words, Error> {
    let Some((first, rest)) = words.split_first() else {
        return Err(Error::Usage(UNKNOWN.into()));
    };
    let action = match first.as_str() {
        "status" => Action::Status,
        "generate" => Action::Generate,
        "inspect" => Action::Inspect,
        "apply" => Action::Apply,
        "migrate" => Action::Migrate,
        "rollback" => Action::Rollback,
        "dev" => Action::Dev,
        _ => return Err(Error::Usage(UNKNOWN.into())),
    };
    let mut out = Words { action, name: String::new(), approve: None, renames: BTreeMap::new() };
    let mut name = None;
    let mut items = rest.iter();
    while let Some(word) = items.next() {
        let Some(flag) = word.strip_prefix("--") else {
            if name.is_some() || action != Action::Generate {
                return Err(Error::Usage(format!("unexpected {word}, see vector2 db --help")));
            }
            name = Some(word.clone());
            continue;
        };
        let (key, inline) = match flag.split_once('=') {
            Some((key, value)) => (key, Some(value.to_owned())),
            None => (flag, None),
        };
        let value = match (key, inline) {
            ("approve" | "rename", Some(value)) => value,
            ("approve" | "rename", None) => items
                .next()
                .cloned()
                .ok_or_else(|| Error::Usage(format!("--{key} needs a value")))?,
            _ => return Err(Error::Usage(format!("unknown option --{key}, see vector2 db --help"))),
        };
        match key {
            "approve" => {
                if !matches!(action, Action::Apply | Action::Migrate | Action::Rollback) {
                    return Err(Error::Usage(format!("--approve is not used by {}", word_of(action))));
                }
                out.approve = Some(value);
            }
            _ => {
                if !matches!(action, Action::Generate | Action::Migrate) {
                    return Err(Error::Usage(format!("--rename is not used by {}", word_of(action))));
                }
                let (old, new) = rename(&value)?;
                if out.renames.contains_key(&old) {
                    return Err(Error::Usage(format!("choose only one new name for {old}")));
                }
                out.renames.insert(old, new);
            }
        }
    }
    out.name = name.unwrap_or_default();
    Ok(out)
}

fn word_of(action: Action) -> &'static str {
    match action {
        Action::Status => "status",
        Action::Generate => "generate",
        Action::Inspect => "inspect",
        Action::Apply => "apply",
        Action::Migrate => "migrate",
        Action::Rollback => "rollback",
        Action::Dev => "dev",
    }
}

/// `table.old=new` for a column, `old=new` for a table. The new name is a plain name.
fn rename(text: &str) -> Result<(String, String), Error> {
    let bad = || Error::Usage("use --rename table.old=new for a column or --rename old=new for a table".into());
    let (old, new) = text.split_once('=').ok_or_else(bad)?;
    let old_ok = match old.split_once('.') {
        Some((table, column)) => plain(table) && plain(column),
        None => plain(old),
    };
    if !old_ok || !plain(new) {
        return Err(bad());
    }
    Ok((old.to_owned(), new.to_owned()))
}

/// A name of letters, digits and `_`, not starting with a digit.
fn plain(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The pending revisions with their steps, planned from the schema of the applied ones.
fn pending(d: &dyn Dialect, revisions: &[Revision], count: usize) -> Result<Vec<(Revision, Vec<Step>)>, Error> {
    let mut previous = schema_after(revisions, count);
    let mut out = Vec::new();
    for revision in &revisions[count..] {
        let steps = plan(d, &previous, &revision.body.schema, &revision.body.renames)?;
        previous.clone_from(&revision.body.schema);
        out.push((revision.clone(), steps));
    }
    Ok(out)
}

/// Checks the words before a connection is opened. Gives the help text when it is asked for.
///
/// # Errors
/// A word, option or rename is wrong.
pub fn precheck(words: &[String]) -> Result<Option<&'static str>, Error> {
    if matches!(words.first().map(String::as_str), None | Some("help" | "--help" | "-h")) {
        return Ok(Some(HELP));
    }
    parse(words).map(|_| None)
}

/// Runs one command. The text is printed as it is.
///
/// Reads the history and the live schema first: a drift is refused, except in
/// `status`, which shows it. `generate`, `migrate` and `dev` write a new revision
/// file only in the `dev` flavor. Other flavors only read, apply and roll back.
///
/// # Errors
/// The words are wrong, the schema drifted, a plan needs review, an approval is
/// missing or stale, or a step fails. Nothing is kept from a failed migration.
pub async fn run<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    catalog: &Catalog,
    call: CommandCall,
) -> Result<(i64, String), Error> {
    let words = parse(&call.words)?;
    let dev = call.flavor == FLAVORS[0];
    if !FLAVORS.contains(&call.flavor.as_str()) {
        return Err(Error::Usage("unknown flavor, use dev, uat or release".into()));
    }
    let action = words.action;
    let generating = matches!(action, Action::Generate | Action::Migrate | Action::Dev);
    if !dev && generating {
        return Err(Error::Usage("generate migrations in dev and deploy the reviewed files".into()));
    }
    if !call.entry.is_empty() && !plain(&call.entry) {
        return Err(Error::Usage(format!("the database entry {} is not a plain name", call.entry)));
    }
    let folder = if call.entry.is_empty() {
        call.folder.join("migrations")
    } else {
        call.folder.join("migrations").join(&call.entry)
    };
    if action == Action::Dev && catalog.models.is_empty() && !folder.exists() {
        return Ok((0, String::new()));
    }

    // The texts of the catalog name a table with its schema when it is not in the search
    // path. A role with a path of its own would then see a drift that is not there.
    sql.rows(pg::PATH, &[]).await.map_err(Error::Database)?;
    let target: Snapshot = desired(catalog, d)?;
    let mut revisions = history::read_dir(&folder)?;
    let count = recorded(sql, &revisions).await?;
    let current = schema_after(&revisions, count);
    let names = names_of(&revisions, &target);
    let live = introspect::read(sql, &names).await?;
    let header = format!("{}: {count} applied, {} pending", call.flavor, revisions.len() - count);

    if action == Action::Status {
        let mut text = header;
        if !same(&live, &current) {
            text.push_str("\nSchema drift from history:\n");
            text.push_str(&difference(&current, &live));
        }
        if same(&live, &target) {
            text.push_str("\nModels match the database");
        } else {
            text.push_str("\nModel changes:\n");
            text.push_str(&difference(&live, &target));
        }
        return Ok((0, text));
    }
    if !same(&live, &current) {
        return Err(Error::Drift(format!(
            "schema drift, the database differs from its history:\n{}",
            difference(&current, &live)
        )));
    }

    let mut report = header;
    if generating && !same(&schema_after(&revisions, revisions.len()), &target) {
        let latest = schema_after(&revisions, revisions.len());
        let steps = plan(d, &latest, &target, &words.renames)?;
        if action == Action::Dev && steps.iter().any(|step| step.risk != Risk::Safe) {
            return Err(Error::Plan(format!(
                "review with vector2 db generate, use --rename old=new for a rename:\n{}",
                describe(&steps)
            )));
        }
        let name = if words.name.is_empty() { "models" } else { words.name.as_str() };
        let revision = history::append(&folder, &revisions, name, target.clone(), words.renames.clone())?;
        report.push_str(&format!(
            "\nGenerated {:04}_{}\n{}",
            revision.body.version,
            revision.body.name,
            describe(&steps)
        ));
        revisions.push(revision);
    } else if generating && !words.renames.is_empty() {
        return Err(Error::Usage("no new model changes to rename, check the latest migration".into()));
    }

    if action == Action::Generate {
        return Ok((0, report));
    }
    if action == Action::Inspect {
        let changes = pending(d, &revisions, count)?;
        let pairs: Vec<(&Revision, &[Step])> = changes.iter().map(|(r, s)| (r, s.as_slice())).collect();
        if pairs.is_empty() {
            report.push_str("\nNo pending changes");
        } else {
            report.push_str(&format!(
                "\n{}\nReview for {}, confirm with --approve {}",
                review(&pairs),
                call.flavor,
                token("migrate", &pairs)
            ));
        }
        if !same(&schema_after(&revisions, revisions.len()), &target) {
            report.push_str("\nModels have changes that no revision records: run vector2 db generate in dev");
        }
        return Ok((0, report));
    }

    if action == Action::Rollback {
        let done = crate::apply::rollback(sql, d, &revisions, words.approve.as_deref())
            .await?
            .applied
            .len();
        report.push_str(&format!("\nRolled back {done} migration(s)"));
        return Ok((0, report));
    }

    // apply, migrate and dev: the models must match the revisions before anything runs.
    if !same(&schema_after(&revisions, revisions.len()), &target) {
        return Err(Error::Plan("models have unrecorded changes, run vector2 db generate in dev".into()));
    }
    if action == Action::Dev {
        let changes = pending(d, &revisions, count)?;
        if changes.iter().flat_map(|(_, steps)| steps).any(|step| step.risk != Risk::Safe) {
            let all: Vec<Step> = changes.into_iter().flat_map(|(_, steps)| steps).collect();
            return Err(Error::Plan(format!(
                "review with vector2 db generate, use --rename old=new for a rename:\n{}",
                describe(&all)
            )));
        }
    }
    let applied = crate::apply::migrate(sql, d, &revisions, &target, words.approve.as_deref(), !dev)
        .await?
        .applied
        .len();
    if applied == 0 {
        report.push_str("\nNo pending changes");
    } else {
        report.push_str(&format!("\nApplied {applied} migration(s)"));
    }
    Ok((0, report))
}
