//! Azure Blob Storage. Requests go through the shared client (`v2-client`), signed with
//! Shared Key (HMAC-SHA256) or sent with a SAS token from the credential. No SDK of the
//! provider is used.
//!
//! Not verified against a live account: the tests are compiled only, not run.

mod backend;
mod remote;
mod sign;
mod upload;
mod xml;

pub use backend::AzureBackend;

// The module: `azure`, serving the entries of `kind = "azure"`.
v2_storage::export_storage!(AzureModule, AzureBackend);
