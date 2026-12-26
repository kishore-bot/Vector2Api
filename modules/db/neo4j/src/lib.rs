//! Neo4j for Vector2API: the driver of `v2-db`. Each `Op` becomes one Cypher
//! text (or a few) at startup; a run only binds parameters. The stored form is
//! the one of 1.0.0: a table is a label, a `Ref` field is also a relationship.

mod backend;
mod command;
mod migrate;
mod cypher;
mod run;
mod server;
mod value;

pub use backend::{Neo4jBackend, Neo4jSettings};
pub use cypher::prepare::Prepared;
pub use cypher::schema::{Rule, RuleKind, wanted};
pub use run::rows::NeoRows;
pub use server::driver::NeoDriver;
pub use server::settings::{Secret, Settings, Tls};
pub use server::tx::NeoTx;

v2_db::export_db!(Neo4jModule, Neo4jBackend);
