//! `module.toml`: what an installed module is called, and what it needs and gives.

use std::fs;
use std::path::Path;

use crate::error::LoadError;

/// The file that describes an installed module, next to its library.
pub const FILE: &str = "module.toml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The install name, which is also the folder name.
    pub name: String,
    pub about: String,
    /// `planned`, `trial` or `ready`.
    pub state: String,
    /// Module names, or services such as `db.execute/1`.
    pub needs: Vec<String>,
    /// Services this module gives, such as `db.execute/1`.
    pub gives: Vec<String>,
    /// Names of settings that are secrets. Each one is read from the vault, under
    /// the name of its section (`db.password`), and never from `vector.toml`.
    pub secrets: Vec<String>,
}

/// Reads `module.toml` in `folder`. The name must be the name of the folder.
pub fn read(folder: &Path) -> Result<Manifest, LoadError> {
    let place = folder.join(FILE).display().to_string();
    let text = fs::read_to_string(folder.join(FILE)).map_err(|error| LoadError::Manifest {
        place: place.clone(),
        message: format!("cannot be read ({error}). The module is broken; install it again."),
    })?;
    let folder_name = folder
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let manifest = parse(&text, &place)?;
    if manifest.name != folder_name {
        return Err(LoadError::Manifest {
            place,
            message: format!(
                "the name is {}, but the folder is {folder_name}. Rename one of them.",
                manifest.name
            ),
        });
    }
    Ok(manifest)
}

/// Reads the text of `module.toml`. `place` is only used in messages.
pub fn parse(text: &str, place: &str) -> Result<Manifest, LoadError> {
    let fail = |message: String| LoadError::Manifest {
        place: place.into(),
        message,
    };
    let table: toml::Table = text
        .parse()
        .map_err(|error| fail(format!("is not valid TOML: {error}")))?;
    let string = |key: &str| -> Result<Option<String>, LoadError> {
        match table.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_str()
                .map(|text| Some(text.to_owned()))
                .ok_or_else(|| fail(format!("{key} must be a text"))),
        }
    };
    let list = |key: &str| -> Result<Vec<String>, LoadError> {
        let Some(value) = table.get(key) else {
            return Ok(Vec::new());
        };
        let items = value
            .as_array()
            .ok_or_else(|| fail(format!("{key} must be a list of texts")))?;
        items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| fail(format!("{key} must be a list of texts")))
            })
            .collect()
    };
    let name = string("name")?.ok_or_else(|| fail("has no name. Add name = \"...\".".into()))?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(fail(format!(
            "the name {name} must be lowercase letters, digits or _"
        )));
    }
    let state = string("state")?.unwrap_or_else(|| "ready".into());
    if !matches!(state.as_str(), "planned" | "trial" | "ready") {
        return Err(fail(format!(
            "state {state} is not planned, trial or ready"
        )));
    }
    Ok(Manifest {
        about: string("about")?.unwrap_or_default(),
        state,
        needs: list("needs")?,
        gives: list("gives")?,
        secrets: list("secrets")?,
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_the_fields_and_refuses_a_missing_name() {
        let text = "name = \"csv\"\nabout = \"Rows\"\nneeds = [\"db.execute/1\"]\ngives = [\"csv.read/1\"]\n";
        let manifest = parse(text, "module.toml").expect("valid");
        assert_eq!(manifest.name, "csv");
        assert_eq!(manifest.needs, ["db.execute/1"]);
        assert_eq!(manifest.state, "ready");
        assert!(parse("about = \"x\"\n", "module.toml").is_err());
    }
}
