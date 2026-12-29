//! Google Cloud Storage. Requests go through the shared client (`v2-client`) with
//! a token from a service account JWT (RS256, `ring`). No SDK of the provider is used.
//!
//! Not verified against a live server: the tests run in the test phase only.

mod backend;
mod remote;
mod sign;
mod upload;

pub use backend::GcsBackend;

// The module: `gcs`, serving the entries of `kind = "gcs"`.
v2_storage::export_storage!(GcsModule, GcsBackend);
