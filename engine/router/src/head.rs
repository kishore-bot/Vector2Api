//! The values of a request that come from its headers and cookies.

use http::HeaderMap;
use v2_schema::{Data, Place, Problem};
use v2_core::cookies::{Twice, cookie_value};

use crate::cells::take;
use crate::param::{Origin, Param};

/// Fills the cell of one header or cookie parameter.
pub(crate) fn read(
    param: &Param,
    cell: &mut Option<Data>,
    headers: &HeaderMap,
    problems: &mut Vec<Problem>,
) {
    match &param.origin {
        Origin::Header(name) => {
            for value in headers.get_all(name) {
                match std::str::from_utf8(value.as_bytes()) {
                    Ok(text) => take(param, cell, Place::Header, text, problems),
                    Err(_) => problems.push(param.problem(Place::Header, "type", "must be UTF-8 text")),
                }
            }
        }
        Origin::Cookie => match cookie_value(headers, &param.name) {
            Ok(Some(value)) => match std::str::from_utf8(unquoted(value)) {
                Ok(text) => take(param, cell, Place::Cookie, text, problems),
                Err(_) => problems.push(param.problem(Place::Cookie, "type", "must be UTF-8 text")),
            },
            Ok(None) => {}
            Err(Twice) => problems.push(param.problem(Place::Cookie, "duplicate", "is given twice")),
        },
        Origin::Query | Origin::Group(_) => {}
    }
}

/// A cookie value may stand in double quotes (RFC 6265, 4.1.1).
fn unquoted(value: &[u8]) -> &[u8] {
    value.strip_prefix(b"\"").and_then(|inner| inner.strip_suffix(b"\"")).unwrap_or(value)
}
