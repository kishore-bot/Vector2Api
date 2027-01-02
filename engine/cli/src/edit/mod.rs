//! Edits of `pyproject.toml` and `vector.toml` that keep every byte that is
//! not ours. Nothing here parses TOML into a tree: a tree would not keep the
//! layout, the comments or the line breaks.

pub mod array;
pub mod file;
pub mod project;
pub mod requirements;
pub mod spot;
pub mod text;
