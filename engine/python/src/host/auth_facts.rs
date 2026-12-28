//! `engine.auth/1`: how one signs in to this app, for a module that describes
//! it: `{"cookie": NAME or null, "modules": [{"name", "sections": [{KEY: ..}]}]}`.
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
        // The section of the module, or the entries that name it, as `[oidc.NAME]`.
        let mut tables: Vec<_> = entries.iter().filter(|one| one.kind == manifest.name).map(|one| one.table.clone()).collect();
        tables.extend(config.module_section(&manifest.name));
        let sections: Vec<Value> = tables
            .iter()
            .map(|table| {
                let told = auth.tells.iter().filter_map(|key| {
                    let value = match table.get(key)? {
                        toml::Value::Boolean(flag) => json!(flag),
                        toml::Value::String(text) => json!(text),
                        _ => return None,
                    };
                    Some((key.clone(), value))
                });
                Value::Object(told.collect::<Map<_, _>>())
            })
            .collect();
        modules.push(json!({"name": manifest.name, "sections": sections}));
    }
    json!({"cookie": cookie, "modules": modules}).to_string()
}
