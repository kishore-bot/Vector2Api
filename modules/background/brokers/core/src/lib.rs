//! What the four brokers share. A broker module gives a [`Driver`]; the rest is
//! here:
//!
//! - **out**: stored events are taken with `events.take/1`, sent, and ended as
//!   done only after the broker said yes. A broker that cannot be reached ends
//!   them as "wait", which uses no try.
//! - **in**: each message is stored once (tenant, CloudEvents source and id) in
//!   one transaction with `events.publish/1`, and settled at the broker only
//!   after the commit.
//! - the tenant of a message from outside comes from a signature of this app or
//!   from the fixed map in the settings, never from the message alone.
//!
//! At least once out, once in. Nothing here logs data, a secret or the error
//! text of a broker library (it may hold an address with a password).

mod accept;
mod inbox;
mod intake;
mod link;
mod module;
mod receive;
mod run;
mod send;
mod settings;
mod sign;

/// The table and functions of a broker, for the tests.
///
/// # Errors
/// They do not fit each other.
#[doc(hidden)]
pub fn schema(owner: &str, table: &'static str) -> Result<(), v2_sdk::Error> {
    v2_db_use::Schema::new(owner, &inbox::tables(table), &inbox::functions(table)).map(drop)
}

pub use intake::{Intake, Taken, Taking};
pub use link::{Driver, Fault, Link, Outgoing, Received, headers, unique_name};
pub use module::BrokerModule;
pub use run::Core;
pub use sign::{fingerprint, good_parts, sign_parts};
pub use settings::{Config, Secret};
