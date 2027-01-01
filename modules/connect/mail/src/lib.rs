//! Mail over SMTP: one service, `mail.send/1`. See `module.toml`.
//!
//! Changes from 1.0.0 (`python/vector2/mail`), all on purpose:
//! - a send is one call that answers the Message-ID; there is no outbox yet, so a
//!   relay that is down gives `relay_unavailable` at once (the outbox comes with jobs);
//! - `tls = "none"` only for an IP literal on loopback, never with a login (1.0.0 allowed
//!   plain text anywhere outside release);
//! - no login is allowed only for a relay on loopback (1.0.0 refused it in release);
//! - `verify_certificates = false` is refused always;
//! - no CRAM-MD5; AUTH PLAIN or LOGIN, both only over TLS;
//! - the EHLO name is the address literal of the socket;
//! - `key` only shapes the Message-ID (a hash of it); the relay does not get a dedupe;
//! - the connection is not kept for reuse yet (1.0.0 opened one per send, too);
//! - `after=` (delay), `render()` and the inbound gateway are not in this module yet.
//!
//! Errors are REFUSED answers, because the engine hides the code of a FAILED answer
//! from Python. A bad message or setting is E_VALIDATION and names the field (nothing
//! sent). `relay_refused` (nothing sent, E_VALIDATION), with the text starting with its name;
//! `relay_unavailable` (nothing sent, E_UNAVAILABLE), `relay_unknown` (may be sent,
//! E_UNCERTAIN). Python gets `Invalid`, `Unavailable` or `Uncertain` with that text.

mod address;
mod deliver;
mod encode;
mod fault;
mod ids;
mod kept;
mod kinds;
mod message;
mod mime;
mod reply;
mod secret;
mod send;
mod session;
mod settings;
mod tls;
mod wire;
mod words;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::send::{Mailer, send};
use crate::settings::{MailSettings, Tls};

/// The module. Its settings are the `[mail]` section.
pub struct Mail;

impl Module for Mail {
    type Settings = MailSettings;
    type Instance = Mailer;

    const NAME: &'static str = "mail";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Mailer>] = &[
        Service::later("mail.send/1", send),
        Service::later("mail.sent/1", kept::sent),
    ];

    fn open(settings: MailSettings, host: &Host) -> Result<Mailer, Error> {
        // A plain connection has no TLS setup at all; the others load the roots once here.
        let config = match settings.tls {
            Tls::Plain => None,
            Tls::Starttls | Tls::Implicit => Some(tls::client_config(settings.ca_file.as_deref())?),
        };
        Ok(Mailer {
            settings: Arc::new(settings),
            tls: config,
            host: Some(*host),
            kept: kept::Kept::default(),
            places: Default::default(),
        })
    }
}

v2_sdk::export_module!(Mail);
