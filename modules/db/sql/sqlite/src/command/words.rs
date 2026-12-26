//! The words of the command, and what to answer for what the database has. No
//! database here, so it is tested alone.

/// The database, as the messages name it.
const NAME: &str = "SQLite";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Word {
    /// `create` and `dev`.
    Create,
    Status,
    /// `vector2 migrate`: does what `create` does and says what it did not look at.
    Migrate,
    /// Before `vector2 run`: looks only.
    Check,
    /// Before `vector2 run --migrate`, or with `migrate = "start"`.
    Apply,
    /// Before `vector2 run` with `check = false`.
    Skip,
}

impl Word {
    pub(super) fn makes(self) -> bool {
        matches!(self, Self::Create | Self::Migrate | Self::Apply)
    }
}

/// What the models want and the database does not have, or the other way round.
#[derive(Debug, Default)]
pub(super) struct Looked {
    /// One line for each table, as `status` shows it.
    pub lines: Vec<String>,
    /// Before anything was made.
    pub missing_tables: Vec<String>,
    /// Tables that exist with other columns than their model.
    pub differing: Vec<String>,
    /// `table.column` that a model has and its table lacks.
    pub missing_columns: Vec<String>,
}

/// # Errors
/// The word is not one of this database. The text says what it takes.
pub(super) fn read(words: &[String], pairs: &[(String, String)]) -> Result<Word, String> {
    let set = |key: &str, value: &str| pairs.iter().any(|(k, v)| k == key && v == value);
    let start = |apply: bool| match () {
        () if set("check", "false") => Word::Skip,
        () if apply || set("migrate", "start") => Word::Apply,
        () => Word::Check,
    };
    for (key, value) in pairs {
        match (key.as_str(), value.as_str()) {
            ("check", "true" | "false") | ("migrate", "start") => {}
            ("check", other) => return Err(format!("check = {other} must be true or false")),
            ("migrate", other) => {
                return Err(format!("migrate = \"{other}\" is not known, write \"start\" or remove it"));
            }
            _ => {}
        }
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    Ok(match words.as_slice() {
        ["create" | "dev"] => Word::Create,
        ["status"] | ["migrate", "--plan"] => Word::Status,
        ["migrate"] => Word::Migrate,
        ["start"] => start(false),
        ["start", "--migrate"] => start(true),
        ["generate" | "apply" | "rollback" | "inspect" | "migrate", ..] => {
            return Err(format!(
                "{NAME} has no migration files yet, so --approve, --rename and the words of a plan are \
                 only for PostgreSQL. {NAME} takes: vector2 migrate, vector2 db create, status, dev"
            ));
        }
        _ => return Err("usage: vector2 db create | vector2 db status | vector2 db dev".into()),
    })
}

/// The exit code and the text. `0` done, `3` waits for the developer, `4` go on
/// with this warning.
pub(super) fn answer(word: Word, looked: &Looked, database: &str) -> (i64, String) {
    let list = |names: &[String]| names.join(", ");
    match word {
        Word::Skip => (0, "not checked: check = false".into()),
        Word::Status => (0, looked.lines.join("\n") + "\n"),
        Word::Create | Word::Migrate => {
            let mut lines = looked.lines.clone();
            lines.push("created the missing tables and indexes; existing tables were not changed".into());
            if !looked.differing.is_empty() {
                lines.push(format!(
                    "not done: existing tables are not changed, and these differ: {}. Change them by hand",
                    list(&looked.differing)
                ));
            }
            if word == Word::Migrate {
                lines.push(
                    "not looked at: column types, null rules, defaults, constraints and what the indexes \
                     of existing tables hold"
                        .into(),
                );
            }
            (i64::from(!looked.differing.is_empty()), lines.join("\n") + "\n")
        }
        Word::Check if !looked.missing_tables.is_empty() => (
            3,
            format!(
                "the database is behind. Missing tables: {}. Run: vector2 migrate --database {database}, \
                 with the --flavor of this run",
                list(&looked.missing_tables)
            ),
        ),
        Word::Check if !looked.missing_columns.is_empty() => (
            4,
            format!(
                "warning: tables lack columns of the models: {}. Add them by hand",
                list(&looked.missing_columns)
            ),
        ),
        Word::Apply if !looked.missing_columns.is_empty() => (
            1,
            format!(
                "columns are missing, and a table that exists is not changed: {}. Add them by hand",
                list(&looked.missing_columns)
            ),
        ),
        Word::Apply if !looked.differing.is_empty() => (
            4,
            format!("warning: these tables have columns that no model names: {}", list(&looked.differing)),
        ),
        Word::Apply if !looked.missing_tables.is_empty() => {
            (0, format!("created: {}", list(&looked.missing_tables)))
        }
        Word::Check | Word::Apply => (0, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(words: &[&str], pairs: &[(&str, &str)]) -> Result<Word, String> {
        let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
        let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        read(&words, &pairs)
    }

    #[test]
    fn the_words_of_the_engine_and_the_keys_of_the_entry_are_read() {
        assert_eq!(word(&["migrate"], &[]), Ok(Word::Migrate));
        assert_eq!(word(&["migrate", "--plan"], &[]), Ok(Word::Status));
        assert_eq!(word(&["start"], &[]), Ok(Word::Check));
        assert_eq!(word(&["start", "--migrate"], &[]), Ok(Word::Apply));
        assert_eq!(word(&["start"], &[("migrate", "start")]), Ok(Word::Apply));
        assert_eq!(word(&["start", "--migrate"], &[("check", "false")]), Ok(Word::Skip));
        assert!(word(&["migrate", "--approve", "x"], &[]).is_err());
        assert!(word(&["apply"], &[]).is_err());
        assert!(word(&["start"], &[("check", "no")]).is_err());
        assert!(word(&["start"], &[("migrate", "always")]).is_err());
    }

    #[test]
    fn a_table_that_differs_is_never_a_success() {
        let looked = Looked { differing: vec!["orders".into()], ..Looked::default() };
        let (code, text) = answer(Word::Migrate, &looked, "db");
        assert_eq!(code, 1);
        assert!(text.contains("these differ: orders") && text.contains("not looked at"));
    }

    #[test]
    fn a_start_is_refused_for_missing_tables_only() {
        let missing = Looked { missing_tables: vec!["orders".into()], ..Looked::default() };
        assert_eq!(answer(Word::Check, &missing, "db").0, 3);
        let column = Looked { missing_columns: vec!["orders.code".into()], ..Looked::default() };
        assert_eq!(answer(Word::Check, &column, "db").0, 4);
        assert_eq!(answer(Word::Apply, &column, "db").0, 1);
        assert_eq!(answer(Word::Check, &Looked::default(), "db"), (0, String::new()));
    }
}
