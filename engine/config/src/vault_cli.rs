//! `vector2 secrets`: make the key of a flavor, set, list and remove its secrets, and
//! give it a new key.
//!
//! It uses the vault of `vault.rs`: the names are in `secrets.toml`, the values
//! are sealed, and the key of the flavor is in `.vector/keys/`. Only names are
//! ever printed. A value is never an argument, because other users and the
//! shell history can read those.

mod terminal;

use std::path::Path;

use crate::vault::secret_name;
use crate::{FLAVORS, SECRETS_FILE, Vault};

/// One action of `vector2 secrets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Makes the key of the flavor, once.
    Init { flavor: String },
    Set { name: String, flavor: String },
    List { flavor: String },
    Remove { name: String, flavor: String },
    /// A new key for the flavor. The old one stays for reading until `Retire`.
    Rotate { flavor: String },
    /// Removes the old keys.
    Retire { flavor: String },
    /// The certificates of `[services.NAME]`. The caller of `run` makes them:
    /// this crate has no certificate library.
    Services { flavor: String },
}

/// Runs one action in `folder`, the app folder. Gives the text to print on
/// success (it may be empty), or the message for `error: ...`.
pub fn run(action: &Action, folder: &Path) -> Result<String, String> {
    match action {
        Action::Init { flavor } => init(folder, flavor),
        Action::Set { name, flavor } => set(folder, name, flavor),
        Action::List { flavor } => list(folder, flavor),
        Action::Remove { name, flavor } => remove(folder, name, flavor),
        Action::Rotate { flavor } => rotate(folder, flavor),
        Action::Retire { flavor } => retire(folder, flavor),
        Action::Services { .. } => Err("secrets services is run by vector2 itself".into()),
    }
}

fn set(folder: &Path, name: &str, flavor: &str) -> Result<String, String> {
    check_flavor(flavor)?;
    check_name(name)?;
    // Checked before the value is asked for, so nobody types a secret for nothing.
    let vault = open(folder, flavor)?;
    let key = vault.key_file();
    if !key.exists() {
        return Err(no_key(&vault, flavor));
    }
    let prompt = format!("{name} for {flavor}: ");
    let value = terminal::read_value(&prompt)
        .map_err(|error| format!("cannot read the value: {error}. Nothing was changed"))?;
    store(folder, name, flavor, &value)
}

/// Why nothing can be stored yet, with what to do. A new key is offered only while
/// the flavor has no secret: it could not open the values that are there.
fn no_key(vault: &Vault, flavor: &str) -> String {
    let path = vault.key_file();
    let todo = match vault.names().next() {
        None => format!("Make it with `vector2 secrets init --flavor {flavor}`"),
        Some(_) => format!("{SECRETS_FILE} has secrets for {flavor}, so put the key that your team uses there"),
    };
    format!("the key for {flavor} is missing: {}. {todo}, then run this again. Nothing was changed", path.display())
}

/// Says where the key is, never what it is.
fn init(folder: &Path, flavor: &str) -> Result<String, String> {
    check_flavor(flavor)?;
    let path = open(folder, flavor)?.init().map_err(|error| error.to_string())?;
    Ok(format!(
        "made the key for {flavor}: {}\nKeep a copy in a safe place: without it the secrets of {flavor} are lost. \
         Never commit it",
        path.display()
    ))
}

/// Says which files the servers need, and in which order.
fn rotate(folder: &Path, flavor: &str) -> Result<String, String> {
    check_flavor(flavor)?;
    let mut vault = open(folder, flavor)?;
    if !vault.key_file().exists() {
        return Err(no_key(&vault, flavor));
    }
    let (path, count) = vault.rotate().map_err(|error| error.to_string())?;
    Ok(format!(
        "made a new key for {flavor}: {}\nIt seals {count} secret(s) of {SECRETS_FILE} again. The old key still opens \
         them: {}\nKeep a copy of both files and never commit them. Bring both, with {SECRETS_FILE}, to every server \
         and start it again. Then run `vector2 secrets retire --flavor {flavor}`",
        path.display(),
        vault.old_keys_file().display()
    ))
}

fn retire(folder: &Path, flavor: &str) -> Result<String, String> {
    check_flavor(flavor)?;
    let vault = open(folder, flavor)?;
    if !vault.key_file().exists() {
        return Err(no_key(&vault, flavor));
    }
    Ok(match vault.retire().map_err(|error| error.to_string())? {
        0 => format!("there is no old key for {flavor}. Nothing was changed"),
        count => format!(
            "removed {count} old key(s) of {flavor} here: {}\nRemove that file on every server too",
            vault.old_keys_file().display()
        ),
    })
}

/// Seals `value` under `name` in the vault of `flavor`. Split from `set`, so
/// a test can store a value without a terminal.
fn store(folder: &Path, name: &str, flavor: &str, value: &str) -> Result<String, String> {
    let mut vault = open(folder, flavor)?;
    vault.set(name, value).map_err(|error| error.to_string())?;
    Ok(format!("stored {name} for {flavor} in {SECRETS_FILE}"))
}

fn list(folder: &Path, flavor: &str) -> Result<String, String> {
    check_flavor(flavor)?;
    let vault = open(folder, flavor)?;
    // Names only: the values stay sealed and are never read here.
    let names: Vec<&str> = vault.names().collect();
    Ok(names.join("\n"))
}

fn remove(folder: &Path, name: &str, flavor: &str) -> Result<String, String> {
    check_flavor(flavor)?;
    check_name(name)?;
    let mut vault = open(folder, flavor)?;
    vault.remove(name).map_err(|error| error.to_string())?;
    Ok(format!("removed {name} for {flavor}"))
}

fn open(folder: &Path, flavor: &str) -> Result<Vault, String> {
    Vault::open(folder, flavor).map_err(|error| error.to_string())
}

fn check_flavor(flavor: &str) -> Result<(), String> {
    if FLAVORS.contains(&flavor) {
        return Ok(());
    }
    Err(format!(
        "flavor must be one of {}, not {flavor:?}. Use --flavor with one of them",
        FLAVORS.join(", ")
    ))
}

/// The same rule as `Vault::set`.
fn check_name(name: &str) -> Result<(), String> {
    if secret_name(name) {
        return Ok(());
    }
    Err(format!(
        "{name:?} is not a secret name. Write it as section.field, for example mail.password, \
         or section.entry.field, for example db.logs.password"
    ))
}

#[cfg(test)]
mod tests {
    use super::{Action, check_flavor, check_name, list, remove, run, set, store};
    use crate::Vault;

    #[test]
    fn names_must_be_section_and_field() {
        assert!(check_name("mail.password").is_ok());
        assert!(check_name("shop.api_key").is_ok());
        assert!(check_name("password").is_err());
        assert!(check_name("db.logs.password").is_ok());
        assert!(check_name("webhooks.my-shop.secret").is_ok());
        assert!(check_name("a.b.c.d").is_err());
        assert!(check_name("a..c").is_err());
        assert!(check_name("mail.").is_err());
        assert!(check_name(".password").is_err());
        assert!(check_name("security.password").is_err());
    }

    #[test]
    fn only_known_flavors_pass() {
        assert!(check_flavor("dev").is_ok());
        assert!(check_flavor("uat").is_ok());
        assert!(check_flavor("release").is_ok());
        let message = check_flavor("prod").unwrap_err();
        assert!(message.contains("dev, uat, release"));
    }

    #[test]
    fn list_of_an_empty_folder_is_empty() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(list(folder.path(), "dev").unwrap(), "");
    }

    #[test]
    fn remove_of_a_missing_name_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let message = remove(folder.path(), "mail.password", "dev").unwrap_err();
        assert!(message.contains("there is no mail.password"));
    }

    #[test]
    fn a_stored_value_opens_and_shows_only_its_name() {
        let folder = tempfile::tempdir().unwrap();
        Vault::open(folder.path(), "dev").unwrap().init().unwrap();
        let text = store(folder.path(), "mail.password", "dev", "a-long-test-value").unwrap();
        assert!(!text.contains("a-long-test-value"));
        let vault = Vault::open(folder.path(), "dev").unwrap();
        assert_eq!(vault.get("mail.password").unwrap(), "a-long-test-value");
        assert_eq!(list(folder.path(), "dev").unwrap(), "mail.password");
        remove(folder.path(), "mail.password", "dev").unwrap();
        assert_eq!(list(folder.path(), "dev").unwrap(), "");
    }

    #[test]
    fn a_new_key_opens_the_values_and_the_old_one_goes_at_the_end() {
        let folder = tempfile::tempdir().unwrap();
        let go = |action| run(&action, folder.path());
        let (rotate, retire) = (Action::Rotate { flavor: "dev".into() }, Action::Retire { flavor: "dev".into() });
        assert!(go(rotate.clone()).unwrap_err().contains("vector2 secrets init --flavor dev"));
        assert!(go(retire.clone()).unwrap_err().contains("vector2 secrets init --flavor dev"));
        init_dev(folder.path()).unwrap();
        store(folder.path(), "mail.password", "dev", "a-long-test-value").unwrap();
        let (key, old) = (folder.path().join(".vector/keys/dev.key"), folder.path().join(".vector/keys/dev.retired"));
        let before = std::fs::read_to_string(&key).unwrap();
        let text = go(rotate).unwrap();
        let after = std::fs::read_to_string(&key).unwrap();
        assert_ne!(before, after);
        for secret in [&before, &after] {
            assert!(!text.contains(secret.trim().rsplit(':').next().unwrap()), "a key is never shown");
        }
        assert!(text.contains("1 secret(s)") && text.contains("vector2 secrets retire --flavor dev"), "{text}");
        assert!(old.exists());
        assert!(go(retire.clone()).unwrap().contains("removed 1 old key(s)"));
        assert!(!old.exists());
        assert_eq!(Vault::open(folder.path(), "dev").unwrap().get("mail.password").unwrap(), "a-long-test-value");
        assert!(go(retire).unwrap().contains("Nothing was changed"));
    }

    fn init_dev(folder: &std::path::Path) -> Result<String, String> {
        run(&Action::Init { flavor: "dev".into() }, folder)
    }

    #[test]
    fn init_makes_the_key_and_says_where_not_what() {
        let folder = tempfile::tempdir().unwrap();
        let text = init_dev(folder.path()).unwrap();
        let path = folder.path().join(".vector/keys/dev.key");
        let key = std::fs::read_to_string(&path).unwrap();
        let secret = key.trim().rsplit(':').next().unwrap();
        assert!(text.contains(&path.display().to_string()) && text.contains("Never commit"), "{text}");
        assert!(!text.contains(secret), "{text}");
        // Git does not see it, also without a .gitignore of the project.
        assert_eq!(std::fs::read_to_string(folder.path().join(".vector/.gitignore")).unwrap(), "*\n");
        store(folder.path(), "mail.password", "dev", "a-long-test-value").unwrap();
    }

    #[test]
    fn init_never_writes_over_a_key() {
        let folder = tempfile::tempdir().unwrap();
        init_dev(folder.path()).unwrap();
        let path = folder.path().join(".vector/keys/dev.key");
        let before = std::fs::read(&path).unwrap();
        let message = init_dev(folder.path()).unwrap_err();
        assert!(message.contains("exists already"), "{message}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn init_makes_no_key_beside_the_values_of_another_one() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("secrets.toml"), "[dev]\n\"mail.password\" = \"v2:00:AAAA\"\n").unwrap();
        let message = init_dev(folder.path()).unwrap_err();
        assert!(message.contains("Copy the key"), "{message}");
        assert!(!folder.path().join(".vector/keys/dev.key").exists());
        let message = set(folder.path(), "mail.other", "dev").unwrap_err();
        assert!(message.contains("your team") && !message.contains("secrets init"), "{message}");
    }

    #[test]
    fn set_without_any_secret_names_init() {
        let folder = tempfile::tempdir().unwrap();
        // The values of another flavor do not count.
        std::fs::write(folder.path().join("secrets.toml"), "[uat]\n\"mail.password\" = \"v2:00:AAAA\"\n").unwrap();
        let message = set(folder.path(), "mail.password", "dev").unwrap_err();
        assert!(message.contains("vector2 secrets init --flavor dev"), "{message}");
    }

    #[test]
    fn a_value_is_not_stored_without_a_key() {
        let folder = tempfile::tempdir().unwrap();
        assert!(store(folder.path(), "mail.password", "dev", "a-long-test-value").is_err());
        assert!(!folder.path().join("secrets.toml").exists());
    }
}
