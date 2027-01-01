//! Settings that each service of a split app has for itself. All services read one
//! `vector.toml`, so a module says with `of_service` which of its settings may be
//! written as `[NAME.KEY_of] SERVICE = [...]`. The module gets only `KEY`, with the
//! names of the service that runs here.

use std::collections::BTreeMap;

use pyo3::prelude::*;
use toml::{Table, Value};
use v2_config::{Config, Shape};
use v2_loader::Manifest;

use crate::errors::{from_core, stop};

/// The section of `module` as the service `own` has it. `own` is None when the whole
/// app runs in this process.
///
/// # Errors
/// Two services would read the same names, or the table names no service.
pub(super) fn table(config: &mut Config, module: &Manifest, own: Option<&str>) -> PyResult<Option<Table>> {
    let name = &module.name;
    let Some(mut section) = config.module_section(name) else {
        return Ok(None);
    };
    secrets(config, module, &mut section)?;
    if module.of_service.is_empty() {
        return Ok(Some(section));
    }
    let services: Vec<String> = config.services().map_err(from_core)?.into_iter().map(|one| one.name).collect();
    let split = own.is_some() || matches!(config.shape(), Ok(Some(Shape::Services)));
    for key in &module.of_service {
        if let Err(message) = resolve(&mut section, name, key, &services, split, own) {
            stop!("{message}");
        }
    }
    Ok(Some(section))
}

/// Puts the secret `NAME.X.secret` of the vault into each `[NAME.PART.X]`, under the key
/// `vault`. That key, or the secret itself, in the open file stops the start.
fn secrets(config: &Config, module: &Manifest, section: &mut Table) -> PyResult<()> {
    let name = &module.name;
    for part in &module.secrets_in {
        let Some(Value::Table(entries)) = section.get_mut(part) else { continue };
        for (entry, one) in entries {
            let Value::Table(one) = one else { continue };
            let open = one.contains_key("vault") || one.get("secret").is_some_and(Value::is_str);
            if open {
                stop!(
                    "vector.toml has a secret of [{name}.{part}.{entry}] in the open. Write secret = true there, and \
                     store it with `vector2 secrets set {name}.{entry}.secret --flavor {}`",
                    config.flavor
                );
            }
            if let Some(value) = config.secret(&format!("{name}.{entry}"), "secret").map_err(from_core)? {
                one.insert("vault".into(), Value::String(value));
            }
        }
    }
    Ok(())
}

/// Puts the names of `own` (without it: of every service) into `key`.
fn resolve(
    section: &mut Table,
    name: &str,
    key: &str,
    services: &[String],
    split: bool,
    own: Option<&str>,
) -> Result<(), String> {
    let place = format!("{name}.{key}_of");
    let example = || services.first().map_or("shop", String::as_str);
    let Some(given) = section.remove(&format!("{key}_of")) else {
        let names = section.get(key).and_then(texts).unwrap_or_default();
        return match names.first() {
            Some(first) if split && services.len() > 1 => Err(format!(
                "[{name}] {key}: \"{first}\" would be read by the services {}, which would share its messages. Write \
                 [{place}] with names of its own for each service, such as {} = [\"{first}\"]",
                services.join(" and "),
                example()
            )),
            _ => Ok(()),
        };
    };
    if section.contains_key(key) {
        return Err(format!("[{name}] has both {key} and [{place}]. Keep [{place}] and remove {key}"));
    }
    let Value::Table(given) = given else {
        return Err(format!("[{name}] {key}_of must be a section: [{place}] with {} = [\"NAME\"]", example()));
    };
    if services.is_empty() {
        return Err(format!("[{place}] is for an app with [services.NAME]. Write {key} in [{name}]"));
    }
    let mut reader: BTreeMap<String, &str> = BTreeMap::new();
    let mut mine = Vec::new();
    for (service, names) in &given {
        if !services.contains(service) {
            return Err(format!("[{place}] names {service}, but the services are {}", services.join(", ")));
        }
        let Some(names) = texts(names) else {
            return Err(format!("[{place}] {service} must be a list of texts, such as [\"NAME\"]"));
        };
        for one in names {
            if let Some(other) = reader.insert(one.clone(), service).filter(|other| other != service) {
                return Err(format!(
                    "[{place}]: \"{one}\" would be read by the services {other} and {service}, which would share \
                     its messages. Give each one a name of its own"
                ));
            }
            if own.is_none_or(|own| own == service) {
                mine.push(Value::String(one));
            }
        }
    }
    // A service without names has no such setting: it only sends.
    if !mine.is_empty() {
        section.insert(key.into(), Value::Array(mine));
    }
    Ok(())
}

fn texts(value: &Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(|item| item.as_str().map(String::from)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: &str = "servers = [\"b:1\"]\n[receive_of]\nshop = [\"shop.events\"]\nbilling = [\"bills\", \"old\"]\n";

    fn read(text: &str, split: bool, own: Option<&str>) -> Result<Table, String> {
        let mut section: Table = text.parse().expect("toml");
        let services = ["billing", "mail", "shop"].map(String::from);
        resolve(&mut section, "rabbitmq", "receive", &services, split, own)?;
        assert!(!section.contains_key("receive_of"), "the module does not know it");
        Ok(section)
    }

    fn received(text: &str, own: Option<&str>) -> Option<Vec<String>> {
        read(text, own.is_some(), own).expect("good").get("receive").map(|list| texts(list).expect("texts"))
    }

    #[test]
    fn each_service_gets_its_own_names_and_the_whole_app_all() {
        assert_eq!(received(TWO, Some("shop")), Some(vec!["shop.events".into()]));
        assert_eq!(received(TWO, Some("billing")), Some(vec!["bills".into(), "old".into()]));
        assert_eq!(received(TWO, Some("mail")), None, "it only sends");
        assert_eq!(received(TWO, None).expect("all").len(), 3);
    }

    #[test]
    fn two_services_never_read_one_name() {
        let plain = "receive = [\"events\"]\n";
        let error = read(plain, true, Some("shop")).expect_err("shared");
        assert!(error.contains("billing and mail and shop") && error.contains("[rabbitmq.receive_of]"), "{error}");
        assert!(read(plain, true, None).is_err(), "check says it too");
        assert!(read(plain, false, None).is_ok(), "one process reads them");
        assert!(read("receive = []\n", true, Some("shop")).is_ok());
        let twice = "[receive_of]\nshop = [\"a\"]\nbilling = [\"b\", \"a\"]\n";
        for own in [Some("mail"), Some("shop"), None] {
            let error = read(twice, true, own).expect_err("shared");
            assert!(error.contains("\"a\" would be read by"), "{error}");
        }
    }

    #[test]
    fn a_wrong_table_says_what_to_write() {
        for (text, word) in [
            ("[receive_of]\nshpo = [\"a\"]\n", "names shpo"),
            ("[receive_of]\nshop = \"a\"\n", "a list of texts"),
            ("[receive_of]\nshop = [1]\n", "a list of texts"),
            ("receive_of = [\"a\"]\n", "must be a section"),
            ("receive = [\"a\"]\n[receive_of]\nshop = [\"b\"]\n", "both"),
        ] {
            let error = read(text, true, Some("shop")).expect_err(text);
            assert!(error.contains(word), "{error}");
        }
        let mut alone: Table = "[receive_of]\nshop = [\"a\"]\n".parse().expect("toml");
        let error = resolve(&mut alone, "rabbitmq", "receive", &[], false, None).expect_err("not split");
        assert!(error.contains("[services.NAME]"), "{error}");
    }
}
