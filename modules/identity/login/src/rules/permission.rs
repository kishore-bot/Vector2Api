//! Permission names, by the rule of the engine.

/// The most names on one account or key.
pub(crate) const MOST: usize = 64;

pub(crate) fn valid(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}
