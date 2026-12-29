//! One fault has one id. OSV lists a fault once for each database that knows it
//! (GHSA, PYSEC), and names the others in `aliases`.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::packages::Package;

/// The question that gives the whole records of one package: the same name and
/// version that were sent already.
pub(super) fn question((name, version): &Package) -> Vec<u8> {
    json!({"package": {"ecosystem": "PyPI", "name": name}, "version": version}).to_string().into_bytes()
}

/// Takes from `ids` each one that is another name of an id before it, so of a
/// group the first in the order stays: `GHSA-...` before `PYSEC-...`. A record
/// that the answer does not hold keeps its id.
pub(super) fn merge(ids: &mut BTreeSet<String>, answer: &[u8]) -> Result<(), String> {
    let wrong = || "the answer of the server is not what OSV says it sends".to_owned();
    let answer: Value = serde_json::from_slice(answer).map_err(|_| wrong())?;
    let records = match answer.get("vulns") {
        Some(records) => records.as_array().ok_or_else(wrong)?.as_slice(),
        None => &[],
    };
    let mut groups: Vec<BTreeSet<&str>> = Vec::new();
    for record in records {
        let id = record.get("id").and_then(Value::as_str).ok_or_else(wrong)?;
        let aliases = record.get("aliases").and_then(Value::as_array).into_iter().flatten();
        let mut group: BTreeSet<&str> = aliases.filter_map(Value::as_str).chain([id]).collect();
        groups.retain(|other| {
            let same = !other.is_disjoint(&group);
            if same {
                group.extend(other.iter().copied());
            }
            !same
        });
        groups.push(group);
    }
    for group in groups {
        let mut listed: Vec<&str> = group.into_iter().filter(|id| ids.contains(*id)).collect();
        listed.sort_unstable();
        for other in listed.into_iter().skip(1) {
            ids.remove(other);
        }
    }
    Ok(())
}
