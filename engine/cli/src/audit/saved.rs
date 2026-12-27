//! A kept answer. It holds the names and versions that were asked about, so it
//! can never be read against other ones: what it does not hold is not checked.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::osv::{Faults, plain_id};
use super::packages::text;

pub(crate) fn save(path: &Path, faults: &Faults) -> Result<(), String> {
    let checked: Vec<Value> = faults
        .iter()
        .map(|((name, version), ids)| json!({"name": name, "version": version, "faults": ids}))
        .collect();
    let body = json!({"vector2_audit": 1, "checked": checked}).to_string();
    fs::write(path, body).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

pub(crate) fn load(path: &Path) -> Result<Faults, String> {
    let wrong = || format!("{} is not an answer of `vector2 audit --save`", path.display());
    let body: Value = serde_json::from_str(&text(path)?).map_err(|_| wrong())?;
    if body.get("vector2_audit").and_then(Value::as_u64) != Some(1) {
        return Err(wrong());
    }
    let checked = body.get("checked").and_then(Value::as_array).ok_or_else(wrong)?;
    let mut faults = Faults::new();
    for one in checked {
        let text = |key: &str| one.get(key).and_then(Value::as_str).ok_or_else(wrong);
        let ids = one.get("faults").and_then(Value::as_array).ok_or_else(wrong)?;
        let ids: BTreeSet<String> = ids
            .iter()
            .map(|id| id.as_str().filter(|id| plain_id(id)).map(str::to_owned).ok_or_else(wrong))
            .collect::<Result<_, _>>()?;
        faults.insert((text("name")?.to_owned(), text("version")?.to_owned()), ids);
    }
    Ok(faults)
}
