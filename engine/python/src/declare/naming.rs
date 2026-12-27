//! The names of fields and query values in JSON and in the address, at the HTTP
//! edge only: jobs, events and calls between services keep the Python names, so
//! what they stored still reads.

use std::cell::{Cell, RefCell};

use pyo3::prelude::*;

use super::tools::Tools;
use crate::errors::stop;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Naming {
    /// Not at the edge: the Python names, and `Json()` is not read.
    #[default]
    Internal,
    /// The Python names, but `Json()` on a field.
    Written,
    /// `json_names="camel"`, and `Json()` wins.
    Camel,
}

impl Naming {
    /// What `json_names=` of an app, a feature or a unit says.
    pub(crate) fn read(said: Option<&str>, place: &str) -> PyResult<Self> {
        match said {
            None | Some("python") => Ok(Self::Written),
            Some("camel") => Ok(Self::Camel),
            Some(other) => stop!("{place}: json_names is \"camel\" or \"python\", not '{other}'"),
        }
    }
}

/// The names of the handler that is read now, and what was renamed for it.
#[derive(Default)]
pub(crate) struct Names {
    /// What counts for the read that runs now. `Internal` but inside `edge`, so
    /// nothing else that is read meanwhile, such as settings, is renamed.
    pub naming: Cell<Naming>,
    /// What the route that is compiled says.
    pub route: Cell<Naming>,
    /// `(Python name, name outside)` of every field and parameter that was named.
    pub seen: RefCell<Vec<(String, String)>>,
}

/// The renames of one direction of a route.
#[derive(Debug, Default, Clone)]
pub(crate) struct Renames {
    /// Only the names that differ.
    pub pairs: Vec<(Box<str>, Box<str>)>,
    /// One Python name has two names outside, so a key alone does not say which.
    pub clash: bool,
}

impl Renames {
    pub(crate) fn of(seen: &[(String, String)]) -> Self {
        let mut made = Self::default();
        for (at, (name, outside)) in seen.iter().enumerate() {
            let other = seen[..at].iter().find(|one| one.0 == *name);
            match other {
                Some(other) => made.clash |= other.1 != *outside,
                None if name != outside => made.pairs.push((name.as_str().into(), outside.as_str().into())),
                None => {}
            }
        }
        // A name that is kept in one class and renamed in another.
        made.clash |= seen
            .iter()
            .any(|(name, outside)| made.pairs.iter().any(|one| *one.0 == **name && *one.1 != **outside));
        made
    }
}

/// `first_name` is `firstName`. Underscores at the start stay, and those at the
/// end go.
fn camel(name: &str) -> String {
    let start = name.len() - name.trim_start_matches('_').len();
    let (mut out, rest) = (name[..start].to_owned(), &name[start..]);
    let mut upper = false;
    for c in rest.chars() {
        if c == '_' {
            upper = out.len() > start;
            continue;
        }
        match upper {
            true => out.extend(c.to_uppercase()),
            false => out.push(c),
        }
        upper = false;
    }
    out
}

impl<'py> Tools<'py> {
    /// Reads something of the request or the answer, with the names of the route.
    pub(crate) fn edge<T>(&self, read: impl FnOnce() -> T) -> T {
        let before = self.names.naming.replace(self.names.route.get());
        let made = read();
        self.names.naming.set(before);
        made
    }

    /// The name outside of the Python name `key` with the type `hint`, by the
    /// naming that counts now.
    pub(super) fn outside(&self, key: &str, hint: Option<&Bound<'py, PyAny>>, here: &str) -> PyResult<String> {
        let naming = self.names.naming.get();
        if naming == Naming::Internal {
            return Ok(key.to_owned());
        }
        let written = match hint {
            Some(hint) => self.json_word(hint, 0)?,
            None => None,
        };
        let name = match written {
            Some(word) if word.is_empty() || word.chars().any(char::is_control) => {
                stop!("{here}: Json() takes a name, such as Json(\"firstName\")")
            }
            Some(word) => word,
            None if naming == Naming::Camel => camel(key),
            None => key.to_owned(),
        };
        self.names.seen.borrow_mut().push((key.to_owned(), name.clone()));
        Ok(name)
    }

    /// What `Json()` in the `Annotated` of a hint says, also behind `| None`.
    fn json_word(&self, hint: &Bound<'py, PyAny>, depth: u8) -> PyResult<Option<String>> {
        if depth > 8 {
            return Ok(None);
        }
        if let Some(value) = self.aliased(hint)? {
            return self.json_word(&value, depth + 1);
        }
        let Some(origin) = self.origin(hint)? else {
            return Ok(None);
        };
        if origin.is(&self.annotated) {
            let class = self.fields.getattr("Json")?;
            let mut args = self.args(hint)?.into_iter();
            let inner = args.next().expect("Annotated has a type");
            let mut found = None;
            for extra in args {
                if extra.is_instance(&class)? {
                    found = Some(extra.getattr("name")?.extract()?);
                }
            }
            return match found {
                Some(found) => Ok(Some(found)),
                None => self.json_word(&inner, depth + 1),
            };
        }
        if origin.is(&self.union) {
            for member in self.args(hint)? {
                if let Some(found) = self.json_word(&member, depth + 1)? {
                    return Ok(Some(found));
                }
            }
        }
        Ok(None)
    }
}
