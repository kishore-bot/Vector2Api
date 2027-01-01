//! What one instance holds, and how it is made.

use std::sync::Arc;

use tokio::sync::Semaphore;
use v2_sdk::Level;

use crate::ended::EndedTable;
use crate::flows::outside::Outside;
use crate::hashing::Hashing;
use crate::keys::KeyTable;
use crate::mail::Outbox;
use crate::members::Memberships;
use crate::rules::access::{self, Signer};
use crate::rules::password::Cost;
use crate::rules::seal::Sealer;
use crate::settings::Config;
use crate::store::Store;

/// Seconds since 1970. A test gives its own.
pub(crate) type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Writes a line to the log of the app. Never a secret.
pub(crate) type Log = Arc<dyn Fn(Level, &str) + Send + Sync>;

/// Mails and other work that waits behind an answer, at most this much at once.
const BEHIND: usize = 64;

pub struct State {
    pub(crate) config: Config,
    pub(crate) store: Arc<dyn Store>,
    pub(crate) signer: Signer,
    pub(crate) sealer: Option<Sealer>,
    pub(crate) hashing: Hashing,
    pub(crate) keys: KeyTable,
    pub(crate) ended: EndedTable,
    /// What the module `oauth` said, when the app has it.
    pub(crate) outside: Outside,
    pub(crate) outbox: Option<Box<dyn Outbox>>,
    /// The module `roles`, when the app has it.
    pub(crate) members: Option<Box<dyn Memberships>>,
    pub(crate) behind: Arc<Semaphore>,
    pub(crate) clock: Clock,
    pub(crate) log: Log,
}

pub(crate) fn system_clock() -> Clock {
    Arc::new(|| {
        let since = v2_sdk::test::now().duration_since(std::time::UNIX_EPOCH);
        since.map_or(0, |past| i64::try_from(past.as_secs()).unwrap_or(i64::MAX))
    })
}

/// The signer, and the warning when it uses a key of this run only.
fn signer(config: &Config) -> Result<(Signer, Option<&'static str>), String> {
    let made;
    let mut warning = None;
    let key = match &config.keys.key {
        Some(key) => key,
        None if config.flavor == "dev" => {
            made = access::new_key().map_err(|_| "no random numbers".to_owned())?;
            warning = Some(
                "login: no login.key is set, so each worker signs with a key of its own. Its tokens stop working when the app stops, and with several workers the others refuse them: set login.key",
            );
            &made
        }
        None => {
            return Err(format!(
                "the login needs a signing key: `vector2 secrets set login.key --flavor {}`. Make one with `openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -outform DER | base64 -w0`",
                config.flavor
            ));
        }
    };
    let signer = Signer::new(key, config.keys.previous.as_ref(), config.access, &config.name, config.issuer.as_deref())
        .map_err(|name| format!("the secret {name} is not a P-256 private key in DER (PKCS#8 or SEC 1), base64"))?;
    Ok((signer, warning))
}

/// For TOTP secrets and for the signing keys of `rotate-key`.
fn sealer(config: &Config) -> Result<Option<Sealer>, String> {
    let Some(data) = &config.keys.data else {
        if !config.totp {
            return Ok(None);
        }
        return Err(format!(
            "[login] totp = true needs a key: `vector2 secrets set login.data --flavor {}`. Make one with `openssl rand -base64 32`",
            config.flavor
        ));
    };
    Sealer::new(data, config.keys.previous_data.as_ref())
        .map(Some)
        .map_err(|name| format!("the secret {name} is not 32 bytes in base64. Make one with `openssl rand -base64 32`"))
}

impl State {
    /// `Err` says what to change. The second value is a warning for the log.
    pub(crate) fn new(
        config: Config,
        store: Arc<dyn Store>,
        outbox: Option<Box<dyn Outbox>>,
        members: Option<Box<dyn Memberships>>,
        clock: Clock,
        log: Log,
    ) -> Result<(Self, Option<&'static str>), String> {
        if outbox.is_none() && (config.confirm_mail || config.reset_url.is_some()) {
            return Err("[login] confirm_mail and reset_url need mail. Run: vector2 install mail".into());
        }
        let (signer, warning) = signer(&config)?;
        let state = Self {
            sealer: sealer(&config)?,
            hashing: Hashing::new(config.hashes_at_once),
            keys: KeyTable::default(),
            ended: EndedTable::default(),
            outside: Outside::default(),
            behind: Arc::new(Semaphore::new(BEHIND)),
            signer,
            store,
            outbox,
            members,
            clock,
            log,
            config,
        };
        Ok((state, warning))
    }

    pub(crate) fn now(&self) -> i64 {
        (self.clock)()
    }

    pub(crate) fn cost(&self) -> Cost {
        Cost { memory_kib: self.config.argon_memory_kib, rounds: self.config.argon_rounds }
    }
}
