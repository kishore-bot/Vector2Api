//! The path of a route: from the names of the unit and of the method.

use pyo3::prelude::*;

use crate::errors::stop;
use super::Handler;
use super::super::tools::type_name;

impl Handler<'_, '_> {
    pub(super) fn path(&self) -> PyResult<String> {
        let own = |path: &Option<String>, name: &str| match path {
            Some(path) => path.clone(),
            None => format!("/{}", kebab(name)),
        };
        let base = own(&self.unit.path, &type_name(self.class));
        let last = own(&self.mark.path, &self.name);
        for part in [&base, &last] {
            if !part.starts_with('/') {
                stop!("{}: path '{part}' must start with /", self.place);
            }
        }
        let path = format!("{}/{}", base.trim_end_matches('/'), last.trim_matches('/'));
        let path = path.trim_end_matches('/');
        let path = if path.is_empty() { "/" } else { path };
        match self.version {
            Some(version) => version.path(&type_name(self.class), &base, path),
            None => Ok(path.into()),
        }
    }
}

/// The names in `/orders/{id}`.
pub(super) fn placeholders(path: &str) -> Vec<String> {
    let inside = |part: &str| part.split_once('}').map(|(name, _)| name.to_string());
    path.split('{').skip(1).filter_map(inside).collect()
}

/// The path without its names.
pub(super) fn shown(path: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in path.chars() {
        inside &= c != '}';
        if !inside {
            out.push(c);
        }
        inside |= c == '{';
    }
    out
}

/// `OrderItems` and `order_items` both become `order-items`.
fn kebab(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (at, c) in letters.iter().enumerate() {
        let before = at.checked_sub(1).map(|at| letters[at]);
        let after = letters.get(at + 1);
        if c.is_ascii_uppercase()
            && before.is_some_and(|before| {
                before.is_ascii_lowercase()
                    || before.is_ascii_digit()
                    || (before.is_ascii_uppercase() && after.is_some_and(char::is_ascii_lowercase))
            })
        {
            out.push('-');
        }
        out.push(if *c == '_' {
            '-'
        } else {
            c.to_ascii_lowercase()
        });
    }
    out.trim_matches('-').into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_paths() {
        for (name, path) in [
            ("Orders", "orders"),
            ("HTTPLogs", "http-logs"),
            ("get_all", "get-all"),
            ("V2Api", "v2-api"),
        ] {
            assert_eq!(kebab(name), path);
        }
        assert_eq!(placeholders("/a/{id}/b/{name}"), ["id", "name"]);
        assert_eq!(shown("/a/{id}/b/{name}"), "/a/{}/b/{}");
    }
}
