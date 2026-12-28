//! The words of the command, read without a database.

use std::collections::BTreeMap;

use crate::error::Error;

const UNKNOWN: &str = "unknown migration action, see vector2 db --help";
const HELP: &str = "\
vector2 migrate [options]   bring every database up to the models
vector2 db WORD [options]   the details, for one database

  status            what is applied, and how the models differ from the database
  generate [NAME]   write a migration for the changes of the models (dev only)
  inspect           show the pending migrations, their SQL and the approval digest
  apply             run the pending migrations
  migrate           dev: generate and apply; uat and release: apply the files
  rollback          undo the last migration, if no stored data is lost
  turn-key          seal the Encrypted() fields again with the current encryption_key
  audit verify      check the hash chains of the audit log
  audit list        the newest entries; --tenant, --model, --key, --since, --until, --limit
  rows [TABLE] --json  the tables, or 50 rows of one (dev only, read only); --tenant=, --after=, --personal

  --approve DIGEST  accept exactly the plan that was shown
  --rename OLD=NEW  a column (table.old=new) or a table (old=new) got a new name; repeat as needed
  --database NAME   use [db.NAME]; db is [db] itself
  --flavor FLAVOR   dev, uat or release";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Status,
    Generate,
    Inspect,
    Apply,
    Migrate,
    Rollback,
    Dev,
    /// Before `vector2 run`: looks, and with `--migrate` applies the safe steps.
    Start,
    /// The audit log: `name` is `list` or `verify`.
    Audit,
}

/// The words, read. `name` is the revision name of `generate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words {
    pub action: Action,
    pub name: String,
    pub approve: Option<String>,
    pub renames: BTreeMap<String, String>,
    /// `migrate --plan`: only say what would need a yes.
    pub plan: bool,
    /// `start --migrate`.
    pub apply: bool,
    /// What `audit list` and `audit verify` ask for.
    pub filters: BTreeMap<String, String>,
}

/// Reads the words of the command. Each option is allowed only where it has a use:
/// `--approve` for apply, migrate and rollback; `--rename` for generate and migrate.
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
        "start" => Action::Start,
        "audit" => return audit(rest),
        _ => return Err(Error::Usage(UNKNOWN.into())),
    };
    let mut out = Words {
        action,
        name: String::new(),
        approve: None,
        renames: BTreeMap::new(),
        plan: false,
        apply: false,
        filters: BTreeMap::new(),
    };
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
        if flag == "plan" && action == Action::Migrate {
            out.plan = true;
            continue;
        }
        if flag == "migrate" && action == Action::Start {
            out.apply = true;
            continue;
        }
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
                    return Err(Error::Usage(format!("--approve is not used by {first}")));
                }
                out.approve = Some(value);
            }
            _ => {
                if !matches!(action, Action::Generate | Action::Migrate) {
                    return Err(Error::Usage(format!("--rename is not used by {first}")));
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

/// `audit list|verify` with its filters; `verify` takes the tenant only.
fn audit(words: &[String]) -> Result<Words, Error> {
    let bad = || Error::Usage("use vector2 db audit verify or audit list, see vector2 db --help".into());
    let (word, rest) = words.split_first().ok_or_else(bad)?;
    let allowed: &[&str] = match word.as_str() {
        "list" => &["tenant", "model", "key", "since", "until", "limit"],
        "verify" => &["tenant"],
        _ => return Err(bad()),
    };
    let mut filters = BTreeMap::new();
    let mut items = rest.iter();
    while let Some(flag) = items.next() {
        let flag = flag.strip_prefix("--").ok_or_else(bad)?;
        let (key, value) = match flag.split_once('=') {
            Some((key, value)) => (key, value.to_owned()),
            None => (flag, items.next().cloned().ok_or_else(|| Error::Usage(format!("--{flag} needs a value")))?),
        };
        if !allowed.contains(&key) || value.is_empty() {
            return Err(Error::Usage(format!("audit {word} does not take --{key}")));
        }
        if key == "limit" && !matches!(value.parse::<u32>(), Ok(1..=10_000)) {
            return Err(Error::Usage("--limit is from 1 to 10000".into()));
        }
        filters.insert(key.to_owned(), value);
    }
    Ok(Words {
        action: Action::Audit,
        name: word.clone(),
        approve: None,
        renames: BTreeMap::new(),
        plan: false,
        apply: false,
        filters,
    })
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
pub(super) fn plain(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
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
