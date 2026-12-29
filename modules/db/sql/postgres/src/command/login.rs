//! Who signs in for a command: the app's user, or `migrate_user` with its secret
//! `migrate_password`, so that the app's user needs no right to change tables.

use v2_migrate::Error;

use crate::settings::{Secret, Settings};

/// The keys of an entry that are about migrations. The driver of requests takes
/// them and does nothing with them.
pub const KEYS: [&str; 6] = [
    "check",
    "migrate",
    "migrate_wait",
    "migrate_lock_timeout",
    "migrate_user",
    "migrate_password",
];

/// The settings of the command, and the app's user when another one migrates.
/// `changes` says whether the command writes to the database.
pub(super) fn settings(
    entry: &str,
    pairs: &[(String, String)],
    changes: bool,
    flavor: &str,
) -> Result<(Settings, Option<String>), Error> {
    let get = |key: &str| {
        pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str()).filter(|v| !v.is_empty())
    };
    let own: Vec<(String, String)> =
        pairs.iter().filter(|(name, _)| !KEYS.contains(&name.as_str())).cloned().collect();
    let mut settings = Settings::parse(entry, &own).map_err(Error::Usage)?;
    let Some(user) = get("migrate_user") else {
        return Ok((settings, None));
    };
    let password = get("migrate_password");
    if password.is_none() && !settings.is_local() {
        if changes {
            let key = if entry.is_empty() { "db".to_owned() } else { format!("db.{entry}") };
            return Err(Error::Usage(format!(
                "no password for migrate_user. Store it: vector2 secrets set {key}.migrate_password \
                 --flavor {flavor}"
            )));
        }
        // A look needs no other user, and never its password with another name.
        return Ok((settings, None));
    }
    let app = (settings.user != user).then(|| settings.user.clone());
    user.clone_into(&mut settings.user);
    settings.password = password.map(Secret::new);
    Ok((settings, app))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(extra: &[(&str, &str)]) -> Vec<(String, String)> {
        let base = [("name", "app"), ("user", "web"), ("password", "a"), ("host", "db.example")];
        base.iter().chain(extra).map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn the_migration_user_takes_its_own_password_and_leaves_rights_to_the_app() {
        let given = pairs(&[("migrate_user", "owner"), ("migrate_password", "b"), ("check", "false")]);
        let (settings, grant) = settings("", &given, true, "release").expect("valid");
        assert_eq!((settings.user.as_str(), grant.as_deref()), ("owner", Some("web")));
        assert_eq!(settings.password.expect("set").expose(), "b");
    }

    #[test]
    fn without_its_password_a_change_is_refused_and_a_look_uses_the_app_user() {
        let given = pairs(&[("migrate_user", "owner")]);
        let error = settings("logs", &given, true, "uat").expect_err("refused");
        assert!(error.to_string().contains("vector2 secrets set db.logs.migrate_password --flavor uat"));
        let (look, grant) = settings("logs", &given, false, "uat").expect("valid");
        assert_eq!((look.user.as_str(), grant), ("web", None));
    }
}
