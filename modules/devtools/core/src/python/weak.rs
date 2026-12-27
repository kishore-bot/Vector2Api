//! Checks of TLS or of a token that a value or a name switches off.

use ruff_python_ast::Expr;

/// Keywords, keys, attributes and defaults that switch a check off when `False`.
const CHECKS: [&str; 6] = [
    "verify", "verify_ssl", "check_hostname", "verify_signature", "verify_aud", "verify_iss",
];

/// Names of `ssl` that mean no check wherever they are read: called, handed on
/// or imported under this name.
pub(super) const NAMES: [&str; 2] = ["CERT_NONE", "_create_unverified_context"];

fn text(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::StringLiteral(one) => Some(one.value.to_str()),
        _ => None,
    }
}

/// `"none"`, or a list that holds it.
fn names_none(expr: &Expr) -> bool {
    let none = |one: &Expr| text(one).is_some_and(|text| text.eq_ignore_ascii_case("none"));
    match expr {
        Expr::List(list) => list.elts.iter().any(none),
        Expr::Tuple(tuple) => tuple.elts.iter().any(none),
        other => none(other),
    }
}

pub(super) fn switches_off(name: &str, value: &Expr) -> bool {
    let no = matches!(value, Expr::BooleanLiteral(one) if !one.value);
    (no && CHECKS.contains(&name))
        || (matches!(name, "algorithm" | "algorithms") && names_none(value))
        || (matches!(name, "cert_reqs" | "verify_mode") && text(value) == Some("CERT_NONE"))
}
