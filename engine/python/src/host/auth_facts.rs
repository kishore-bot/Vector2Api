//! `engine.auth/1`: how one signs in to this app, for a module that describes
//! it: `{"cookie": NAME or null, "modules": [{"name", "sections": [{"entry", KEY: ..}]}]}`.
//! Only the settings that a module names in `[auth] tells` are given, so never a
//! secret.

use serde_json::{Map, Value, json};
use v2_config::Config;
use v2_loader::Loaded;

pub(super) fn of(loaded: &[Loaded], config: &mut Config) -> String {
    let entries = config.entry_kinds();
    let mut cookie = None;
    let mut modules = Vec::new();
    for module in loaded {
        let manifest = &module.manifest;
        let Some(auth) = &manifest.auth else { continue };
        cookie = cookie.or(auth.cookie.clone());
        // The section of the module, then the entries that name it, as `[oidc.NAME]`.
        // The entry "" is the section itself.
        let mut tables: Vec<_> = config.module_section(&manifest.name).map(|table| (String::new(), table)).into_iter().collect();
        let named = entries.iter().filter(|one| one.kind == manifest.name && !one.entry.is_empty());
        tables.extend(named.map(|one| (one.entry.clone(), one.table.clone())));
        let sections: Vec<Value> = tables
            .iter()
            .map(|(entry, table)| {
                let told = auth.tells.iter().filter_map(|key| {
                    let value = match table.get(key)? {
                        toml::Value::Boolean(flag) => json!(flag),
                        toml::Value::String(text) => json!(text),
                        toml::Value::Array(all) => json!(all.iter().filter_map(toml::Value::as_str).collect::<Vec<_>>()),
                        _ => return None,
                    };
                    Some((key.clone(), value))
                });
                let mut section: Map<_, _> = told.collect();
                section.insert("entry".into(), json!(entry));
                Value::Object(section)
            })
            .collect();
        modules.push(json!({"name": manifest.name, "sections": sections}));
    }
    json!({"cookie": cookie, "modules": modules}).to_string()
}
