//! Tells `v2-faults` about an error that nobody caught: its kind and where it
//! came from, seen from the package of the engine. Nothing of the app goes along.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_faults::{Fault, PLACES, Whose, note};

/// The folder that holds the package `vector2`.
fn home(py: Python<'_>) -> Option<&'static Path> {
    static HOME: OnceLock<Option<PathBuf>> = OnceLock::new();
    HOME.get_or_init(|| {
        let file: PathBuf = py.import("vector2").ok()?.getattr("__file__").ok()?.extract().ok()?;
        Some(file.parent()?.parent()?.to_owned())
    })
    .as_deref()
}

/// `ValueError` or `vector2.errors.Invalid`. A class of somebody else has a name
/// that may say something about the app.
fn kind(class: &Bound<'_, PyType>) -> String {
    let word = |name: &str| class.getattr(name).ok()?.extract::<String>().ok();
    match (word("__module__"), word("__qualname__")) {
        (Some(module), Some(name)) if module == "builtins" => name,
        (Some(module), Some(name)) if module == "vector2" || module.starts_with("vector2.") => format!("{module}.{name}"),
        _ => "an error class of the app or a library".into(),
    }
}

fn place(file: &Path, line: u32, function: &str, home: Option<&Path>) -> (Whose, String) {
    let own = home.and_then(|home| file.strip_prefix(home).ok()).filter(|own| own.starts_with("vector2"));
    if let Some(own) = own {
        let own = own.to_string_lossy().replace('\\', "/");
        return (Whose::Engine, format!("{own}:{line} {function}"));
    }
    let library = file.components().any(|part| part.as_os_str() == "site-packages") || file.starts_with("<") || !file.is_absolute();
    match library || file.components().any(|part| part.as_os_str().to_string_lossy().starts_with("python3")) {
        true => (Whose::Library, "library".into()),
        false => (Whose::App, "app".into()),
    }
}

pub(super) fn of_error(py: Python<'_>, error: &PyErr) {
    let mut places: Vec<(Whose, String)> = Vec::new();
    let mut walk = error.traceback(py).map(|trace| trace.into_any());
    while let Some(current) = walk {
        let found = || -> PyResult<(PathBuf, u32, String)> {
            let code = current.getattr("tb_frame")?.getattr("f_code")?;
            Ok((code.getattr("co_filename")?.extract()?, current.getattr("tb_lineno")?.extract()?, code.getattr("co_name")?.extract()?))
        };
        if let Ok((file, line, function)) = found() {
            let one = place(&file, line, &function, home(py));
            // Ten calls inside the app are one place.
            if one.0 == Whose::Engine || places.last() != Some(&one) {
                places.push(one);
            }
        }
        walk = current.getattr("tb_next").ok().filter(|next| !next.is_none());
    }
    let whose = places.last().map_or(Whose::Engine, |one| one.0);
    let from = places.len().saturating_sub(PLACES);
    note(Fault {
        kind: kind(&error.get_type(py)),
        whose,
        places: places.split_off(from).into_iter().map(|one| one.1).collect(),
        version: env!("CARGO_PKG_VERSION").into(),
    });
}

/// An error line of a module, on any thread.
pub(super) fn of_line(line: &str) {
    note(Fault {
        kind: v2_faults::kind_of_line(line),
        whose: Whose::Module,
        places: Vec::new(),
        version: env!("CARGO_PKG_VERSION").into(),
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use v2_faults::Whose;

    use super::place;

    #[test]
    fn only_places_of_the_engine_are_named() {
        let home = Some(Path::new("/a/.venv/lib/python3.15/site-packages"));
        let of = |file: &str| place(Path::new(file), 7, "f", home);
        assert_eq!(of("/a/.venv/lib/python3.15/site-packages/vector2/jobs/run.py"), (Whose::Engine, "vector2/jobs/run.py:7 f".into()));
        assert_eq!(of("/a/.venv/lib/python3.15/site-packages/secretlib/x.py"), (Whose::Library, "library".into()));
        assert_eq!(of("/usr/lib/python3.15/json/decoder.py").0, Whose::Library);
        assert_eq!(of("/home/ann/shop/features/orders/unit.py"), (Whose::App, "app".into()));
    }
}
