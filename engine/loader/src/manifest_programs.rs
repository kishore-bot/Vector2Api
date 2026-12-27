//! `[[programs]]` of a module.toml: programs of the module that `vector2 NAME ARGS`
//! starts as they are, without the app. The command line reads them from its
//! catalog; here they are only checked, so a wrong one is refused at the start.

use crate::error::LoadError;
use crate::manifest_commands::{CommandSpec, RESERVED};

const KEYS: [&str; 3] = ["name", "about", "program"];

/// Checks the `[[programs]]` tables. `commands` are those of the same module.
///
/// # Errors
/// A table has a wrong key or value, or a name that is taken.
pub fn check(root: &toml::Table, commands: &[CommandSpec], place: &str) -> Result<(), LoadError> {
    let fail = |message: String| LoadError::Manifest { place: place.into(), message };
    let Some(value) = root.get("programs") else {
        return Ok(());
    };
    let tables = value.as_array().ok_or_else(|| fail("programs must be [[programs]] tables".into()))?;
    let mut seen: Vec<&str> = Vec::new();
    for item in tables {
        let table = item.as_table().ok_or_else(|| fail("each [[programs]] must be a table".into()))?;
        if let Some(key) = table.keys().find(|key| !KEYS.contains(&key.as_str())) {
            return Err(fail(format!("[[programs]] has the key {key}, which is not one of {}", KEYS.join(", "))));
        }
        let text = |key: &str| {
            let found = table.get(key).and_then(toml::Value::as_str).filter(|text| !text.trim().is_empty());
            found.ok_or_else(|| fail(format!("[[programs]] needs {key} as a text")))
        };
        let (name, about, program) = (text("name")?, text("about")?, text("program")?);
        let word = |text: &str| {
            text.starts_with(|c: char| c.is_ascii_lowercase())
                && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        if !word(name) || !word(program) || about.contains('\n') {
            return Err(fail(format!(
                "the program {name} needs a name and a program of lowercase letters, digits or -, and a one-line about"
            )));
        }
        if RESERVED.contains(&name) || commands.iter().any(|command| command.name == name) || seen.contains(&name) {
            return Err(fail(format!("the program name {name} is taken by vector2, a command or another program. Rename it.")));
        }
        seen.push(name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn a_program_has_a_free_name_and_three_texts() {
        let read = |text: &str| check(&text.parse().expect("toml"), &[], "module.toml");
        let table = |name: &str| format!("[[programs]]\nname = \"{name}\"\nabout = \"x\"\nprogram = \"v2-guard\"\n");
        assert!(read(&table("guard")).is_ok());
        assert!(read(&table("run")).is_err(), "a word of vector2");
        assert!(read(&table("../x")).is_err());
        assert!(read(&format!("{}{}", table("guard"), table("guard"))).is_err(), "twice");
        assert!(read("[[programs]]\nname = \"guard\"\n").is_err());
    }
}
