//! Whether two services mean the same by a contract. A field that one side adds
//! as optional is fine where the other side is the sender; a removed or changed
//! one is refused with its name.

use serde_json::Value;

/// `mine` are the contracts of this service (the caller); `theirs` is what the
/// peer says: `{"access": TEXT, "contracts": {...}}`.
pub fn check(contract: &str, access: &str, mine: &Value, theirs: &Value) -> Result<(), String> {
    if theirs.get("access").and_then(Value::as_str) != Some(access) {
        return Err("Access(roles=..., rules=...) is not the same in both".into());
    }
    let mine = mine.get(contract).and_then(Value::as_object);
    let mine = mine.ok_or_else(|| format!("{contract} is not known here"))?;
    let theirs = theirs.get("contracts").and_then(|all| all.get(contract));
    let theirs = theirs.ok_or_else(|| format!("it does not give {contract}"))?;
    for (name, mine) in mine {
        let place = format!("{contract}.{name}");
        let theirs = theirs.get(name).ok_or_else(|| format!("{place} is gone there"))?;
        if mine.get("writes") != theirs.get("writes") {
            return Err(format!("{place} is a @query on one side and a @command on the other"));
        }
        // I send the arguments, they send the answer.
        fits(&mine["args"], &theirs["args"], &place)?;
        fits(&theirs["answer"], &mine["answer"], &format!("{place} answers"))?;
        if mine["flow"].is_null() != theirs["flow"].is_null() {
            return Err(format!("{place} answers a Flow on one side and not on the other"));
        }
        fits(&theirs["flow"], &mine["flow"], &format!("{place} gives"))?;
    }
    Ok(())
}

/// Whether what a sender writes by the schema `sent` is read by `read`.
fn fits(sent: &Value, read: &Value, place: &str) -> Result<(), String> {
    if sent == read {
        return Ok(());
    }
    let changed = || format!("{place} is not the same type on both sides");
    let (Some(sent), Some(read)) = (sent.as_object(), read.as_object()) else {
        let (Some(sent), Some(read)) = (sent.as_array(), read.as_array()) else {
            return Err(changed());
        };
        if sent.len() != read.len() {
            return Err(changed());
        }
        return sent.iter().zip(read).try_for_each(|(sent, read)| fits(sent, read, place));
    };
    let fields = |side: &serde_json::Map<String, Value>| side.get("properties").and_then(Value::as_object).cloned();
    let required = |side: &serde_json::Map<String, Value>| {
        let list = side.get("required").and_then(Value::as_array);
        list.cloned().unwrap_or_default()
    };
    let keys = sent.keys().chain(read.keys());
    for key in keys.filter(|key| !["properties", "required", "title", "description"].contains(&key.as_str())) {
        match (sent.get(key), read.get(key)) {
            (Some(sent), Some(read)) => fits(sent, read, place)?,
            _ => return Err(changed()),
        }
    }
    match (fields(sent), fields(read)) {
        (None, None) => Ok(()),
        (Some(sent_fields), Some(read_fields)) => {
            for (name, one) in &sent_fields {
                let here = format!("{place}.{name}");
                let other = read_fields.get(name).ok_or_else(|| format!("{here} is not read on the other side"))?;
                fits(one, other, &here)?;
            }
            let always = required(sent);
            match required(read).iter().find(|name| !always.contains(name)) {
                Some(name) => Err(format!("{place}: {name} is needed by one side and not sent by the other")),
                None => Ok(()),
            }
        }
        _ => Err(changed()),
    }
}
