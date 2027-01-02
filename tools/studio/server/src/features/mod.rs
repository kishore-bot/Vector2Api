//! What the editor shows, made from the answers of `vector2`. No state and no
//! input or output: the same answer always gives the same result.

pub mod agent;
pub mod body;
pub mod change;
pub mod circle;
pub mod curl;
pub mod goto;
pub mod hover;
pub mod ignore;
pub mod lenses;
pub mod makers;
pub mod names;
pub mod problems;
pub mod suggestions;
pub mod tree;

#[cfg(test)]
pub mod sample;
