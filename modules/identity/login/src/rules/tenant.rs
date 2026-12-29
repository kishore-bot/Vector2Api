//! A tenant name, by the rule of the engine.

pub(crate) fn valid(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}
