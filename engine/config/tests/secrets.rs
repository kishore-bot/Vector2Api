//! `secrets.toml`: sealed values, their keys, and that nothing shows them.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use v2_config::{Config, SectionType, Vault, redact, rules};
use v2_schema::{Data, Field, Type, Value};

const SECRET: &str = "s3cret-Value/of the shop";

fn vault(folder: &Path) -> Vault {
    Vault::open(folder, "dev").unwrap()
}

fn filled(folder: &Path) -> Vault {
    let mut vault = vault(folder);
    vault.init().unwrap();
    vault.set("shop.api_key", SECRET).unwrap();
    vault
}

fn shop(required: bool) -> SectionType {
    SectionType {
        class: "ShopSettings".into(),
        ty: Type::Object(vec![Field {
            name: "api_key".into(),
            ty: Type::Text {
                min_len: 1,
                max_len: 4096,
                rule: None,
            },
            required,
            default: (!required).then(|| b"null"[..].into()),
        }]),
        secrets: vec!["api_key".into()],
    }
}

fn error<T>(result: Result<T, v2_core::StartupError>) -> String {
    match result {
        Ok(_) => panic!("no error"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_value_is_sealed_in_the_file_and_opens_again() {
    let folder = tempfile::tempdir().unwrap();
    filled(folder.path());
    let text = fs::read_to_string(folder.path().join("secrets.toml")).unwrap();
    assert!(text.contains("[dev]\n\"shop.api_key\" = \"v2:"), "{text}");
    assert!(!text.contains(SECRET));
    assert_eq!(vault(folder.path()).get("shop.api_key").unwrap(), SECRET);
    let ignore = fs::read_to_string(folder.path().join(".vector/.gitignore")).unwrap();
    assert_eq!(ignore, "*\n");
}

#[test]
fn a_value_moved_to_another_name_or_changed_does_not_open() {
    let folder = tempfile::tempdir().unwrap();
    filled(folder.path());
    let file = folder.path().join("secrets.toml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("api_key", "other")).unwrap();
    let moved = error(vault(folder.path()).get("shop.other"));
    assert!(
        moved.contains("the key does not fit, or the data was changed"),
        "{moved}"
    );
    fs::write(&file, "[dev]\n\"shop.a\" = \"v9:abc\"\n").unwrap();
    let unknown = error(vault(folder.path()).get("shop.a"));
    assert!(unknown.contains("written in an unknown way"), "{unknown}");
}

#[test]
fn rotate_keeps_the_old_key_until_retire() {
    let folder = tempfile::tempdir().unwrap();
    let mut vault = filled(folder.path());
    let before = fs::read_to_string(folder.path().join("secrets.toml")).unwrap();
    assert_eq!(vault.rotate().unwrap().1, 1);
    assert_eq!(vault.get("shop.api_key").unwrap(), SECRET);
    // A server that still has the old file can read it with the kept key.
    fs::write(folder.path().join("secrets.toml"), before).unwrap();
    let mut old = self::vault(folder.path());
    assert_eq!(old.get("shop.api_key").unwrap(), SECRET);
    assert!(error(old.retire()).contains("still sealed with an older key"));
    old.rotate().unwrap();
    assert_eq!(old.retire().unwrap(), 2);
    assert_eq!(old.old_keys().unwrap().len(), 0);
    assert_eq!(old.get("shop.api_key").unwrap(), SECRET);
}

#[test]
fn mistakes_change_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let mut empty = vault(folder.path());
    let missing = error(empty.set("shop.api_key", "x"));
    assert!(missing.contains("the key for dev is missing"), "{missing}");
    let mut vault = filled(folder.path());
    assert!(error(vault.init()).contains("exists already. Nothing was changed"));
    assert!(error(vault.set("api_key", "x")).contains("as section.field"));
    assert!(error(vault.set("a.b\"", "x")).contains("as section.field"));
    assert!(error(vault.set("a.b", "")).contains("the value is empty"));
    assert!(error(vault.remove("a.b")).contains("there is no a.b for dev"));
    fs::remove_file(folder.path().join(".vector/keys/dev.key")).unwrap();
    assert!(error(vault.init()).contains("a new key cannot open them"));
}

#[test]
fn a_section_gets_its_secret_and_never_from_the_open_file() {
    let folder = tempfile::tempdir().unwrap();
    filled(folder.path());
    let read =
        |sealed, ty: &SectionType| Config::open(folder.path(), "dev", sealed)?.read("shop", ty);
    let key = |data| match data {
        Data::Object(mut values) => values.remove(0),
        other => panic!("{other:?}"),
    };
    // The file has no [shop], but the secret is enough for it.
    fs::write(folder.path().join("vector.toml"), "").unwrap();
    let opened = key(read(false, &shop(true)).unwrap());
    assert_eq!(opened, Some(Data::Value(Value::Text(SECRET.into()))));
    assert_eq!(redact::redact(&format!("key={SECRET}!")), "key=<REDACTED>!");
    assert_eq!(
        redact::redact("s3cret-Value%2Fof%20the%20shop"),
        "<REDACTED>"
    );
    // To look at an application nobody needs the key.
    let sealed = key(read(true, &shop(true)).unwrap());
    assert_ne!(sealed, opened);

    let open = "[shop]\napi_key = 'in-the-open'\n";
    fs::write(folder.path().join("vector.toml"), open).unwrap();
    let refused = error(read(false, &shop(true)));
    assert!(
        refused.starts_with("vector.toml has shop.api_key in the open."),
        "{refused}"
    );
    assert!(!refused.contains("in-the-open'"), "{refused}");
}

#[test]
fn a_missing_secret_says_how_to_store_it() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("vector.toml"), "[shop]\n").unwrap();
    let mut config = Config::open(folder.path(), "dev", true).unwrap();
    assert_eq!(
        error(config.read("shop", &shop(true))),
        "ShopSettings needs the secret shop.api_key. Use `vector2 secrets set shop.api_key \
         --flavor dev`"
    );
    assert!(config.for_flavor("uat").is_err());
    let mut config = Config::open(folder.path(), "dev", true).unwrap();
    config.read("shop", &shop(false)).unwrap();
}

/// A date must not stop an app that ran yesterday: its key opens every value.
#[test]
fn an_old_key_is_told_and_stops_no_flavor() {
    for flavor in ["dev", "uat", "release"] {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("vector.toml"), "[shop]\n").unwrap();
        let mut vault = Vault::open(folder.path(), flavor).unwrap();
        vault.init().unwrap();
        vault.set("shop.api_key", SECRET).unwrap();
        let old = SystemTime::now() - Duration::from_secs(400 * 86_400);
        fs::File::options().append(true).open(vault.key_file()).unwrap().set_modified(old).unwrap();
        let told = |folder: &Path| {
            let mut config = Config::open(folder, flavor, true).unwrap();
            config.read("shop", &shop(true)).unwrap();
            let found = rules::check(&mut config).unwrap();
            found.into_iter().find(|one| one.rule == "keys.old_key")
        };
        let found = told(folder.path()).expect("it is told");
        assert!(!found.refused, "{flavor}: {found:?}");
        assert!(found.message.contains(&format!("`vector2 secrets rotate --flavor {flavor}`")), "{found:?}");
        vault.rotate().unwrap();
        assert!(told(folder.path()).is_none(), "{flavor}: the new key is new");
    }
}

#[test]
fn the_rules_measure_a_secret_without_showing_it() {
    let folder = tempfile::tempdir().unwrap();
    let mut vault = filled(folder.path());
    vault.set("shop.short", "hunter2").unwrap();
    vault.set("shop.known", "ChangeMe").unwrap();
    vault.set("shop.same", &"ab".repeat(20)).unwrap();
    vault.rotate().unwrap();
    let mut config = Config::open(folder.path(), "dev", true).unwrap();
    config.read("shop", &shop(true)).unwrap();
    assert_eq!(
        config.unused_secrets(),
        ["shop.known", "shop.same", "shop.short"]
    );
    let found = rules::check(&mut config).unwrap();
    let seen: Vec<_> = found.iter().map(|one| (one.rule, &*one.setting)).collect();
    assert_eq!(
        seen,
        [
            ("keys.weak_secret", "shop.known"),
            ("keys.weak_secret", "shop.same"),
            ("keys.weak_secret", "shop.short"),
            ("secrets.old_keys_kept", "dev keys"),
        ]
    );
    let text = format!("{found:?}");
    assert!(
        !text.contains("hunter2") && !text.contains("ChangeMe"),
        "{text}"
    );
    assert!(
        config
            .rows()
            .iter()
            .all(|row| row.value == "<REDACTED>" || !row.name.starts_with("shop."))
    );
}

#[cfg(unix)]
#[test]
fn keys_are_private_and_a_linked_folder_is_refused() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let folder = tempfile::tempdir().unwrap();
    filled(folder.path());
    let mode = |name: &str| {
        let file = fs::metadata(folder.path().join(name)).unwrap();
        file.permissions().mode() & 0o777
    };
    assert_eq!(mode(".vector/keys/dev.key"), 0o600);
    assert_eq!(mode(".vector/keys"), 0o700);

    let (project, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    symlink(elsewhere.path(), project.path().join(".vector")).unwrap();
    let refused = error(vault(project.path()).init());
    assert!(refused.contains("is a link"), "{refused}");
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}
