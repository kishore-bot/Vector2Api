//! `[cache]`: read and checked when the app is made, and given to the database
//! modules (`db.cache/1`) when they are open.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_abi::Cell;
use v2_config::{Config, EntryKind};
use v2_loader::{Loaded, Set};
use v2_valkey::Settings;

use crate::errors::{StartupError, from_core, stop};

const SERVICE: &str = "db.cache/1";

pub(crate) struct SharedCache {
    pairs: Vec<(String, String)>,
    flavor: String,
    /// `(entry, database)`: what tells the answers of two databases apart.
    databases: Vec<(String, String)>,
}

impl SharedCache {
    /// None without `[cache]`, or without a database module to use it.
    pub(super) fn read(
        config: &mut Config,
        loaded: &[Loaded],
        entries: &[EntryKind],
        folder: &str,
    ) -> PyResult<Option<Self>> {
        let Some(mut pairs) = config.shared_server().map_err(from_core)? else {
            return Ok(None);
        };
        for (key, value) in &mut pairs {
            if key == "ca_file" {
                *value = std::path::Path::new(folder).join(&*value).display().to_string();
            }
        }
        Settings::from_pairs(&pairs).map_err(StartupError::new_err)?;
        if !loaded.iter().any(gives) {
            return Ok(None);
        }
        config.claim_shared();
        let databases = entries
            .iter()
            .filter(|entry| entry.section == "db")
            .map(|entry| (entry.entry.clone(), database(entry, folder)))
            .collect();
        Ok(Some(Self { pairs, flavor: config.flavor.clone(), databases }))
    }

    pub(super) fn give(&self, set: &Arc<Set>, loaded: &[Loaded]) -> PyResult<()> {
        for module in loaded.iter().filter(|one| gives(one)) {
            let target = set
                .target_of(&module.manifest.name, SERVICE)
                .map_err(|error| StartupError::new_err(error.to_string()))?;
            let pairs: Vec<[Cell<'_>; 2]> = cells(&self.pairs)?;
            let databases: Vec<[Cell<'_>; 2]> = cells(&self.databases)?;
            let pairs: Vec<Cell<'_>> = pairs.iter().map(|pair| list(pair)).collect::<PyResult<_>>()?;
            let databases: Vec<Cell<'_>> = databases.iter().map(|pair| list(pair)).collect::<PyResult<_>>()?;
            let items = [list(&pairs)?, text(&self.flavor)?, list(&databases)?];
            if let Err(error) = set.call_now(target, &list(&items)?) {
                stop!("the module {} cannot use [cache]: {}", module.manifest.name, error.message);
            }
        }
        Ok(())
    }
}

fn gives(module: &Loaded) -> bool {
    module.manifest.gives.iter().any(|service| service == SERVICE)
}

fn text(value: &str) -> PyResult<Cell<'_>> {
    Cell::text(value).map_err(|_| StartupError::new_err("a value of [cache] is too long"))
}

fn list<'a>(items: &'a [Cell<'a>]) -> PyResult<Cell<'a>> {
    Cell::list(items).map_err(|_| StartupError::new_err("[cache] is too large"))
}

fn cells(pairs: &[(String, String)]) -> PyResult<Vec<[Cell<'_>; 2]>> {
    pairs.iter().map(|(name, value)| Ok([text(name)?, text(value)?])).collect()
}

/// The database behind an entry: where it is, and for one that is on this
/// computer alone also which computer and app folder.
fn database(entry: &EntryKind, folder: &str) -> String {
    let value = |key: &str| entry.table.get(key).map(ToString::to_string).unwrap_or_default();
    let host = entry.table.get("host").and_then(|host| host.as_str()).unwrap_or("");
    let mut text = [&*entry.kind, &value("host"), &value("port"), &value("name"), &value("user")].join("|");
    if entry.kind == "sqlite" || matches!(host, "" | "localhost" | "127.0.0.1" | "::1") || host.starts_with('/') {
        let machine = std::fs::read_to_string("/etc/machine-id");
        let machine = machine.or_else(|_| std::fs::read_to_string("/proc/sys/kernel/hostname")).unwrap_or_default();
        text = [&*text, folder, machine.trim()].join("|");
    }
    let hash = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    hash.as_ref().iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}
