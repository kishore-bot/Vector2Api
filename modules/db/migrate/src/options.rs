//! The keys of a `[db]` entry that are about migrations. The driver reads the
//! entry; these keys are read here, so they can be tested without a database.

use std::time::Duration;

use v2_db::fixed::DdlStep;

use crate::error::Error;

/// How the migrations of one entry behave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// `check = false`: others manage this database, so `vector2 run` leaves it alone.
    pub check: bool,
    /// `migrate = "start"`: `vector2 run` applies the safe steps before it serves.
    pub at_start: bool,
    /// `migrate_wait`: how long to wait for another machine that migrates.
    pub wait: Duration,
    /// `migrate_lock_timeout`: how long one statement may wait for a lock of a table.
    pub lock_timeout: Duration,
    /// The app's user, when another user migrates: it gets rights on the new tables.
    pub grant_to: Option<String>,
    /// The schema steps of the loaded modules (`db.fixed/1`). Not a key of the
    /// entry: the command gives them.
    pub module_steps: Vec<DdlStep>,
    /// In `dev` a module step runs without `--approve`.
    pub steps_without_yes: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            check: true,
            at_start: false,
            wait: Duration::from_secs(60),
            lock_timeout: Duration::from_secs(5),
            grant_to: None,
            module_steps: Vec::new(),
            steps_without_yes: false,
        }
    }
}

impl Options {
    /// Reads the keys from the pairs of one entry (`here` is `[db]` or `[db.NAME]`).
    ///
    /// # Errors
    /// A value is wrong. The text names the key.
    pub fn read(here: &str, pairs: &[(String, String)]) -> Result<Self, Error> {
        let get = |key: &str| pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str());
        let bad = |text: String| Error::Usage(format!("{here}: {text}"));
        let mut options = Self::default();
        match get("check") {
            None | Some("true") => {}
            Some("false") => options.check = false,
            Some(other) => return Err(bad(format!("check = {other} must be true or false"))),
        }
        match get("migrate") {
            None => {}
            Some("start") => options.at_start = true,
            Some(other) => return Err(bad(format!("migrate = \"{other}\" is not known, write \"start\" or remove it"))),
        }
        let seconds = |key: &str, low: f64, high: f64| -> Result<Option<Duration>, Error> {
            let Some(text) = get(key) else { return Ok(None) };
            match text.parse::<f64>() {
                Ok(value) if value >= low && value <= high => Ok(Some(Duration::from_secs_f64(value))),
                _ => Err(bad(format!("{key} must be from {low} to {high} seconds, got {text}"))),
            }
        };
        if let Some(wait) = seconds("migrate_wait", 0.0, 3600.0)? {
            options.wait = wait;
        }
        if let Some(timeout) = seconds("migrate_lock_timeout", 0.1, 600.0)? {
            options.lock_timeout = timeout;
        }
        Ok(options)
    }
}

/// Who signs in for a command: `migrate_user` with its secret `migrate_password`,
/// so that the app's user needs no right to change anything. `None`: the app's user.
/// `local` is a server on this computer, `changes` whether the command writes.
///
/// # Errors
/// A change on another computer without the password. The text says how to store it.
pub fn migrate_user(
    pairs: &[(String, String)],
    entry: &str,
    local: bool,
    changes: bool,
    flavor: &str,
) -> Result<Option<(String, Option<String>)>, String> {
    let get = |key: &str| {
        pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str()).filter(|v| !v.is_empty())
    };
    let Some(user) = get("migrate_user") else {
        return Ok(None);
    };
    let password = get("migrate_password");
    if password.is_none() && !local {
        if changes {
            let key = if entry.is_empty() { "db".to_owned() } else { format!("db.{entry}") };
            return Err(format!(
                "no password for migrate_user. Store it: vector2 secrets set {key}.migrate_password --flavor {flavor}"
            ));
        }
        // A look needs no other user, and never its password with another name.
        return Ok(None);
    }
    Ok(Some((user.to_owned(), password.map(str::to_owned))))
}
