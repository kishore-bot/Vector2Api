//! `[format]` of `vector.format.toml`: `line` and `quotes`, and no more. It is
//! a file of its own because the engine refuses sections of `vector.toml` that
//! no part of the app reads.

use std::path::Path;

use crate::ruff::Style;

pub const FILE: &str = "vector.format.toml";

/// # Errors
/// The file is wrong. The text says what to change.
pub fn parse(text: &str) -> Result<Style, String> {
    let table: toml::Table = text.parse().map_err(|error| format!("{FILE} is not valid TOML: {error}"))?;
    let mut style = Style::default();
    for (name, value) in &table {
        let toml::Value::Table(section) = value else {
            return Err(format!("{FILE}: {name} belongs under [format]"));
        };
        if name != "format" {
            return Err(format!("{FILE}: [{name}] is unknown. Use [format]"));
        }
        for (key, value) in section {
            match (key.as_str(), value) {
                ("line", toml::Value::Integer(line)) if (40..=320).contains(line) => {
                    style.line = u16::try_from(*line).map_err(|error| error.to_string())?;
                }
                ("line", _) => return Err(format!("{FILE}: line must be a number from 40 to 320")),
                ("quotes", toml::Value::String(quotes)) => {
                    style.double_quotes = match quotes.as_str() {
                        "double" => Some(true),
                        "single" => Some(false),
                        "keep" => None,
                        _ => return Err(format!("{FILE}: quotes must be \"double\", \"single\" or \"keep\"")),
                    };
                }
                ("quotes", _) => return Err(format!("{FILE}: quotes must be a text")),
                _ => return Err(format!("{FILE}: [format] has no {key}. It has line and quotes")),
            }
        }
    }
    Ok(style)
}

/// # Errors
/// The file is there and cannot be read or is wrong.
pub fn load(root: &Path) -> Result<Style, String> {
    match std::fs::read_to_string(root.join(FILE)) {
        Ok(text) => parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Style::default()),
        Err(error) => Err(format!("{FILE} cannot be read: {error}")),
    }
}
