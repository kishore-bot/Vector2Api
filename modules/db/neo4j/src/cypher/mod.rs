//! Each `Op` as Cypher text, made once at startup.

pub mod clock;
pub mod delete;
pub mod filter;
pub mod group;
pub mod in_rows;
pub mod insert;
pub mod link;
pub mod matching;
pub mod names;
pub mod page;
pub mod prepare;
pub mod put;
pub mod read;
pub mod schema;
pub mod stmt;
pub mod update;
pub mod update_many;
