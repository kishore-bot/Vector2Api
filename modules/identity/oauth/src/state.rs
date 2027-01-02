//! What one instance holds.

use std::sync::{Arc, OnceLock};

use v2_sdk::{Error, Level};

use crate::ask::{Login, Server};
use crate::rules::{hash, name, public, token};
use crate::settings::{Client, Config};
use crate::store::{Grant, Store};
use crate::web::Refusal;

pub(crate) type Log = Arc<dyn Fn(Level, &str) + Send + Sync>;

pub struct State {
    pub(crate) config: Config,
    pub(crate) store: Store,
    pub(crate) login: Login,
    /// What `login` said at the start. A command that only makes tables has none.
    pub(crate) server: OnceLock<Server>,
    pub(crate) log: Log,
}

/// Why something did not work: what the other side is told, or a fault of ours.
pub(crate) enum Fault {
    Told(Refusal),
    Ours(Error),
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        Self::Ours(error)
    }
}

impl From<Refusal> for Fault {
    fn from(refusal: Refusal) -> Self {
        Self::Told(refusal)
    }
}

/// A new refresh token of a grant: `GRANT.SECRET`, and the hash to store.
pub(crate) fn refresh_token(grant: &str) -> Result<(String, String), Error> {
    let secret = token::<32>()?;
    Ok((format!("{grant}.{secret}"), hash(&secret)))
}

/// The grant and the hash of the secret of a refresh token.
pub(crate) fn refresh_parts(token: &str) -> Option<(&str, String)> {
    let (grant, secret) = token.split_once('.').filter(|_| token.len() <= 128 && token.is_ascii())?;
    let good = grant.len() == 32 && grant.bytes().all(|b| b.is_ascii_hexdigit()) && !secret.is_empty();
    good.then(|| (grant, hash(secret)))
}

impl State {
    pub(crate) fn now(&self) -> i64 {
        let since = v2_sdk::test::now().duration_since(std::time::UNIX_EPOCH);
        since.map_or(0, |past| i64::try_from(past.as_secs()).unwrap_or(i64::MAX))
    }

    pub(crate) fn server(&self) -> Result<&Server, Error> {
        self.server.get().ok_or_else(|| Error::failed("not_ready", "oauth: the start has not ended"))
    }

    pub(crate) fn client(&self, name: &str) -> Option<&Client> {
        self.config.clients.get(name)
    }

    /// A grant and every token of it end. The access tokens first: when that fails, the
    /// grant is still there and the next try ends both.
    pub(crate) async fn end_grant(&self, id: &str) -> Result<(), Error> {
        self.login.end(&public(id)).await?;
        self.store.end(id).await
    }

    /// A new grant for a person, which is not stored yet, and its refresh token.
    #[allow(clippy::too_many_arguments)] // The parts of one row.
    pub(crate) fn new_grant(
        &self,
        id: Option<String>,
        client: &str,
        who: (&str, &str, i64),
        scope: String,
        jkt: Option<String>,
        signed_in: i64,
        now: i64,
    ) -> Result<(Grant, String), Error> {
        let server = self.server()?;
        let id = id.map_or_else(name, Ok)?;
        let (refresh, digest) = refresh_token(&id)?;
        let (user, tenant, epoch) = who;
        let grant = Grant {
            id,
            client: client.to_owned(),
            user: user.to_owned(),
            tenant: tenant.to_owned(),
            epoch,
            scope,
            jkt,
            signed_in,
            digest,
            expires: now + server.idle.min(server.longest),
            ends: now + server.longest,
        };
        Ok((grant, refresh))
    }
}
