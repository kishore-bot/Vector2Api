//! `[[provides]]` of a module.toml: classes whose objects the engine gives to the
//! units and handlers that ask for them, as if the application provided them.

use crate::error::LoadError;

/// Keys that a `[[provides]]` table may have. Any other key is refused.
const KEYS: &[&str] = &["type", "entry"];

/// One class that a module provides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provides {
    /// The Python module that has the class, for example `vector2.mail`.
    pub python: String,
    /// The name of the class in it, for example `Mailer`.
    pub class: String,
    /// `entry = true`: one object for each entry of the module, and the class is
    /// given the entry name. Otherwise one object, made without arguments.
    pub entry: bool,
}

/// Reads the `[[provides]]` tables of a module.toml.
///
/// # Errors
/// A table has a wrong key or value, `type` is not `module:Class`, or a class is
/// listed twice.
pub fn parse(root: &toml::Table, place: &str) -> Result<Vec<Provides>, LoadError> {
    let fail = |message: String| LoadError::Manifest {
        place: place.into(),
        message,
    };
    let Some(value) = root.get("provides") else {
        return Ok(Vec::new());
    };
    let tables = value
        .as_array()
        .ok_or_else(|| fail("provides must be [[provides]] tables".into()))?;
    let mut found: Vec<Provides> = Vec::new();
    for item in tables {
        let table = item
            .as_table()
            .ok_or_else(|| fail("each [[provides]] must be a table".into()))?;
        if let Some(key) = table.keys().find(|key| !KEYS.contains(&key.as_str())) {
            return Err(fail(format!("[[provides]] has the key {key}, which is not one of {}", KEYS.join(", "))));
        }
        let text = table
            .get("type")
            .and_then(|value| value.as_str())
            .ok_or_else(|| fail("a [[provides]] table needs type = \"module:Class\"".into()))?;
        let entry = match table.get("entry") {
            None => false,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| fail("provides entry must be true or false".into()))?,
        };
        let name = |part: &str| {
            !part.is_empty()
                && !part.starts_with(|c: char| c.is_ascii_digit())
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        let parts = text
            .split_once(':')
            .filter(|(python, class)| python.split('.').all(name) && name(class));
        let Some((python, class)) = parts else {
            return Err(fail(format!(
                "provides type {text} is not module:Class, such as vector2.mail:Mailer"
            )));
        };
        if found.iter().any(|seen| seen.python == python && seen.class == class) {
            return Err(fail(format!("provides lists {text} twice. Keep one.")));
        }
        found.push(Provides {
            python: python.into(),
            class: class.into(),
            entry,
        });
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{Provides, parse};

    fn read(text: &str) -> Result<Vec<Provides>, crate::error::LoadError> {
        parse(&text.parse().expect("toml"), "module.toml")
    }

    #[test]
    fn reads_the_class_and_whether_it_takes_an_entry() {
        let found = read("[[provides]]\ntype = \"vector2.mail:Mailer\"\n[[provides]]\ntype = \"vector2.ai:AI\"\nentry = true\n");
        let found = found.expect("valid");
        assert_eq!((found[0].python.as_str(), found[0].class.as_str(), found[0].entry), ("vector2.mail", "Mailer", false));
        assert!(found[1].entry);
        assert_eq!(read("").expect("none"), []);
    }

    #[test]
    fn refuses_a_wrong_table() {
        for text in [
            "[[provides]]\n",
            "[[provides]]\ntype = \"vector2.mail\"\n",
            "[[provides]]\ntype = \"vector2.mail:\"\n",
            "[[provides]]\ntype = \"a..b:C\"\n",
            "[[provides]]\ntype = \"a:C\"\nentry = 1\n",
            "[[provides]]\ntype = \"a:C\"\nscope = \"app\"\n",
            "[[provides]]\ntype = \"a:C\"\n[[provides]]\ntype = \"a:C\"\n",
            "provides = \"a:C\"\n",
        ] {
            assert!(read(text).is_err(), "{text}");
        }
    }
}
