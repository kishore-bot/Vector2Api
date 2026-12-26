//! `@versioned`: the checks of 1.0.0 and the path prefix. The decorator only
//! leaves a mark, so every mistake is found here, at the start.

use pyo3::prelude::*;
use pyo3::types::PyInt;
use v2_runtime::Version;

use super::marks::{VERSION, VersionMark};
use super::tools::{own, type_name};
use crate::errors::stop;

const MAX_VERSION: i64 = 99;
/// `date(1970, 1, 1).toordinal()`
const EPOCH: i64 = 719_163;

/// The version of a unit.
pub(super) struct Versioned {
    number: i64,
    /// Only a version with a date changes an answer.
    pub dates: Option<Version>,
}

impl Versioned {
    /// The path of a route of the unit: `/v2/orders`, or `/v2` for `/`.
    pub fn path(&self, class: &str, unit: &str, path: &str) -> PyResult<String> {
        if starts_with_version(unit) {
            stop!("{class} has a path that already starts with a version: {unit}");
        }
        let path = if path == "/" { "" } else { path };
        Ok(format!("/v{}{path}", self.number))
    }
}

/// The version of this class itself. A subclass does not get the one of its base.
pub(super) fn of(class: &Bound<'_, PyAny>) -> PyResult<Option<Versioned>> {
    let Some(mark) = own(class, VERSION)? else {
        return Ok(None);
    };
    let mark: VersionMark = mark.extract()?;
    let name = type_name(class);
    if mark.before.is_some() {
        stop!("{name} already has a version");
    }
    let number = match mark.number.is_exact_instance_of::<PyInt>() {
        true => mark.number.extract().unwrap_or(0),
        false => 0,
    };
    if !(1..=MAX_VERSION).contains(&number) {
        stop!(
            "{name}: a version is a whole number from 1 to {MAX_VERSION}, not {}",
            mark.number.repr()?
        );
    }
    let deprecated = day(mark.deprecated, "deprecated", &name)?;
    let sunset = day(mark.sunset, "sunset", &name)?;
    match (deprecated, sunset) {
        (None, Some(_)) => {
            stop!("{name}: sunset= needs deprecated= first. Mark the version old before it stops")
        }
        (Some(from), Some(to)) if to <= from => {
            stop!("{name}: sunset= must be later than deprecated=")
        }
        _ => {}
    }
    let dates = (deprecated.is_some() || sunset.is_some())
        .then(|| Version::new(deprecated, sunset));
    Ok(Some(Versioned { number, dates }))
}

/// A `date`, not a time, as days since 1 January 1970.
fn day(value: Option<Bound<'_, PyAny>>, key: &str, name: &str) -> PyResult<Option<i64>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let datetime = value.py().import("datetime")?;
    if !value.is_instance(&datetime.getattr("date")?)?
        || value.is_instance(&datetime.getattr("datetime")?)?
    {
        stop!("{name}: {key}= needs a date, such as date(2027, 1, 1)");
    }
    let ordinal: i64 = value.call_method0("toordinal")?.extract()?;
    Ok(Some(ordinal - EPOCH))
}

/// `/v1` or `/v1/...`
fn starts_with_version(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/v") else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && matches!(rest.as_bytes().get(digits), None | Some(b'/'))
}

#[cfg(test)]
mod tests {
    use super::starts_with_version;

    #[test]
    fn a_path_that_names_a_version() {
        for path in ["/v1", "/v12/orders", "/v0/"] {
            assert!(starts_with_version(path), "{path}");
        }
        for path in ["/v", "/vans", "/v1a", "/orders/v1"] {
            assert!(!starts_with_version(path), "{path}");
        }
    }
}
