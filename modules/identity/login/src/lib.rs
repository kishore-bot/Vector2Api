//! The module `login`: accounts, passwords, sessions, access and refresh tokens,
//! API keys, two-step login, passkeys and password reset. See `module.toml`.
//!
//! ```toml
//! [login]
//! sign_up = true                 # anybody may make an account ...
//! tenant = "acme"                # ... in this tenant
//! permissions = ["orders:read"]  # ... with these permissions
//! cookie = true                  # tokens in __Host- cookies, for a website
//! origins = ["https://shop.example.com"]
//! api_keys = true
//! totp = true                    # needs the secret login.data
//! passkeys = "shop.example.com"
//! change_mails = true            # tell the owner when the login changes
//! reset_url = "https://shop.example.com/reset"      # needs mail
//! confirm_mail = true            # with confirm_url; needs mail
//! access = "15m"
//! idle = "7d"                    # a session not refreshed for so long ends
//! refresh = "30d"                # the longest a session lives at all
//! issuer = "https://login.example.com"   # the public address, and the `iss`
//! publish = true                 # public keys under /.well-known/
//! dpop = "optional"              # tokens bound to a key of the client (RFC 9449)
//! ```
//!
//! The tables are described in `store/db/tables.rs`.
//!
//! When sessions end. Logging out, a password reset, a password change, "log out
//! everywhere", switching an account off and deleting it end access tokens too: every
//! worker refuses them within at most 10 seconds and the time of two reads of the
//! database (5 until it reads the ended accounts, 5 that the engine may keep an
//! answer, and an end that just missed a read waits for the next one). While that table cannot be read, a token ends by its own time
//! (`access`), and the log says so.
//!
//! A password reset also removes every API key of the account, in the same step
//! as the new password. Passkeys stay: the answer and a mail list them.
//!
//! Changes from 1.0.0: passwords are hashed with argon2id (old scrypt hashes are
//! read and renewed at the next login); the lock is in the database, by address
//! and account, and grows; permissions are stored on the account, there is no
//! `Membership` class; reset mails are sent after the answer, without a job
//! queue; a reset confirms the account; `DELETE` takes `?id=`; a website with
//! cookies refreshes and logs out at `/auth/web/refresh` and `/auth/web/logout`,
//! while `/auth/refresh` and `/auth/logout` take the token in the body. A website
//! on another host must be in `[cors] origins` as well as in `[login] origins`.

mod crypto;
mod ended;
mod fault;
mod flows;
mod hashing;
mod keys;
mod mail;
mod members;
mod rules;
mod secret;
mod services;
mod settings;
mod state;
mod store;
#[cfg(test)]
mod tests;
mod web;

use std::sync::Arc;

use v2_sdk::{Error, Host, Level, Module, Service};

pub use settings::Config;
pub use state::State;

/// The places of `mail.send/1?`, `db.load/1` and `roles.forget/1?` in `uses` of
/// module.toml.
const MAIL: usize = 0;
const DATABASE: usize = 1;
const ROLES: usize = 5;

/// The module. Its settings are the section `[login]`.
pub struct Login;

impl Module for Login {
    type Settings = Config;
    type Instance = Arc<State>;

    const NAME: &'static str = "login";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // Logins wait for a password hash; other requests must not wait behind them.
    const RUNNING: usize = 256;
    const WAITING: usize = 1024;
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::now("identity.verify/1", services::verify::verify),
        Service::later("auth.rights/1", services::rights::rights),
        Service::later("login.http/1", services::http::http),
        Service::later("login.load/1", services::http::load),
        Service::later("login.ready/1", services::http::ready),
        Service::later("login.command/1", services::command::command),
        Service::later("login.create/1", services::app::create),
        Service::later("login.user/1", services::app::user),
        Service::later("login.set_permissions/1", services::app::set_permissions),
        Service::later("login.set_enabled/1", services::app::set_enabled),
        Service::later("login.delete/1", services::app::delete),
        Service::later("login.person_export/1", services::person::person_export),
        Service::later("login.person_erase/1", services::person::person_erase),
        Service::later("login.remove_keys/1", services::app::remove_keys),
        Service::later("login.stop_two_step/1", services::app::stop_two_step),
        Service::later("login.remove_passkeys/1", services::app::remove_passkeys),
        Service::later("login.passkeys/1", services::app::passkeys),
        Service::later("login.oauth/1", services::outside::told),
        Service::later("login.oauth_account/1", services::outside::account),
        Service::later("login.oauth_token/1", services::outside::token),
        Service::later("login.oauth_program/1", services::outside::program),
        Service::later("login.oauth_end/1", services::outside::end),
    ];

    fn open(settings: Config, host: &Host) -> Result<Arc<State>, Error> {
        let uses = host.uses();
        let outbox = uses
            .maybe_ask(MAIL)?
            .map(|ask| Box::new(mail::Mailer(ask)) as Box<dyn mail::Outbox>);
        let store = Arc::new(store::db::DbStore::open(uses, DATABASE, &settings.database)?);
        let members = uses.maybe_ask(ROLES)?.map(|ask| {
            Box::new(members::Roles { ask, entry: settings.database.clone() }) as Box<dyn members::Memberships>
        });
        let writer = *host;
        let log: state::Log = Arc::new(move |level, line: &str| writer.log(level, line));
        let (state, warning) = State::new(settings, store, outbox, members, state::system_clock(), log)
            .map_err(|why| Error::refused("E_VALIDATION", why))?;
        if let Some(warning) = warning {
            host.log(Level::Warn, warning);
        }
        Ok(Arc::new(state))
    }
}

v2_sdk::export_module!(Login);
