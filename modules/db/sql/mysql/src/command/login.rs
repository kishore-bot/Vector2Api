//! Who signs in for a command: the app's user, or `migrate_user` with its secret
//! `migrate_password`, so that the app's user needs no right to change tables. Its
//! rights are of the database (`GRANT ... ON name.*`), so new tables are covered.

use crate::settings::{Secret, Settings};

/// The keys of an entry that are about migrations. The driver of requests takes
/// them and does nothing with them.
pub(crate) const KEYS: [&str; 6] = [
    "check",
    "migrate",
    "migrate_wait",
    "migrate_lock_timeout",
    "migrate_user",
    "migrate_password",
];

/// Puts `migrate_user` into the settings. `changes` says whether the command writes.
pub(super) fn apply(
    settings: &mut Settings,
    entry: &str,
    pairs: &[(String, String)],
    changes: bool,
    flavor: &str,
) -> Result<(), String> {
    let local = settings.host.starts_with('/') || matches!(settings.host.as_str(), "127.0.0.1" | "localhost" | "::1");
    if let Some((user, password)) = v2_migrate::migrate_user(pairs, entry, local, changes, flavor)? {
        settings.user = user;
        settings.password = password.as_deref().map(Secret::new);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_migration_user_takes_its_own_password() {
        let pairs: Vec<(String, String)> =
            [("name", "app"), ("user", "web"), ("password", "a"), ("host", "db.example"), ("migrate_user", "owner")]
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .into();
        let mut settings = Settings::parse("", &pairs, Path::new("/app"), "uat").expect("valid");
        assert!(apply(&mut settings, "", &pairs, true, "uat").expect_err("refused").contains("migrate_password"));
        apply(&mut settings, "", &pairs, false, "uat").expect("a look");
        assert_eq!(settings.user, "web");
        let mut with = pairs.clone();
        with.push(("migrate_password".into(), "b".into()));
        apply(&mut settings, "", &with, true, "uat").expect("set");
        assert_eq!((settings.user.as_str(), settings.password.expect("set").expose()), ("owner", "b"));
    }
}
