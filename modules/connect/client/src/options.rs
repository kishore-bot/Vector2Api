//! The limits of one client. Every value has a range; a wrong one is refused at
//! start with the name of the value.

use std::path::PathBuf;
use std::time::Duration;

use crate::error::{Error, Kind};

/// The limits and rules of a client.
#[derive(Clone, Debug)]
pub struct Options {
    /// Name lookup, TCP and TLS together.
    pub connect: Duration,
    /// From the send until the status line has come.
    pub first_byte: Duration,
    /// The whole request, including the reading of the body.
    pub total: Duration,
    /// Requests at once for one host. Each one holds a connection or a stream.
    pub max_per_host: usize,
    /// HTTP/1.1 connections kept idle for one host.
    pub max_idle_per_host: usize,
    /// An idle connection is closed after this time.
    pub idle: Duration,
    /// Hosts the client talks to at once. A new host beyond this is refused as busy.
    pub max_hosts: usize,
    /// A PEM file with the CA certificates to trust. Without it the system's list is used.
    pub ca_file: Option<PathBuf>,
    /// Refuse private, loopback and link-local addresses, checked after name lookup,
    /// and connect only to the checked address. Set it for calls to addresses that
    /// users can name (webhooks).
    pub refuse_private: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            first_byte: Duration::from_secs(20),
            total: Duration::from_secs(30),
            max_per_host: 16,
            max_idle_per_host: 4,
            idle: Duration::from_secs(60),
            max_hosts: 256,
            ca_file: None,
            refuse_private: false,
        }
    }
}

impl Options {
    /// Checks every value against its range.
    ///
    /// # Errors
    /// A value is outside its range. The text names the field.
    pub fn validate(&self) -> Result<(), Error> {
        for (value, name) in [(self.connect, "connect"), (self.first_byte, "first_byte"), (self.total, "total"), (self.idle, "idle")] {
            if value.is_zero() || value > Duration::from_secs(600) {
                return Err(Error::new(Kind::Refused, range_text(name)));
            }
        }
        if !(1..=256).contains(&self.max_per_host) {
            return Err(Error::new(Kind::Refused, range_text("max_per_host")));
        }
        if self.max_idle_per_host > 64 {
            return Err(Error::new(Kind::Refused, range_text("max_idle_per_host")));
        }
        if !(1..=4096).contains(&self.max_hosts) {
            return Err(Error::new(Kind::Refused, range_text("max_hosts")));
        }
        Ok(())
    }
}

/// The message for a value out of range. It names the field, never a value.
fn range_text(name: &'static str) -> &'static str {
    match name {
        "connect" => "connect must be from 1 ms to 600 s",
        "first_byte" => "first_byte must be from 1 ms to 600 s",
        "total" => "total must be from 1 ms to 600 s",
        "idle" => "idle must be from 1 ms to 600 s",
        "max_per_host" => "max_per_host must be from 1 to 256",
        "max_idle_per_host" => "max_idle_per_host must be from 0 to 64",
        _ => "max_hosts must be from 1 to 4096",
    }
}
