//! What the two cookies hold.

use serde_json::{Value, json};
use v2_identity::strict_object;
use v2_sdk::Error;
use zeroize::Zeroizing;

use super::LoginState;

/// The longest cookie value that browsers keep for sure.
pub(crate) const MAX_COOKIE: usize = 4000;

/// A signed-in user.
pub(crate) struct Session {
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
    pub(crate) until: u64,
    /// The provider that signed the user in.
    pub(crate) issuer: String,
}

/// A login in progress, bound to the browser by its cookie.
pub(crate) struct Pending {
    pub(crate) provider: String,
    pub(crate) state: String,
    pub(crate) nonce: Zeroizing<String>,
    pub(crate) verifier: Zeroizing<String>,
    pub(crate) return_to: String,
    pub(crate) until: u64,
}

fn text(map: &serde_json::Map<String, Value>, name: &str) -> Option<String> {
    map.get(name).and_then(Value::as_str).map(str::to_owned)
}

impl LoginState {
    pub(crate) fn seal_session(&self, session: &Session) -> Result<String, Error> {
        let body = json!({
            "t": session.tenant, "u": session.user, "p": session.permissions,
            "e": session.until, "i": session.issuer,
        });
        self.sessions.seal(body.to_string().into_bytes())
    }

    /// The session of a cookie value without its prefix. `None`: forged, changed,
    /// expired, or of a provider that is no longer configured.
    pub(crate) fn session(&self, sealed: &[u8], now: u64) -> Option<Session> {
        let map = strict_object(&self.sessions.open(sealed)?)?;
        let until = map.get("e")?.as_u64().filter(|until| *until > now)?;
        let issuer = text(&map, "i")?;
        self.providers.iter().find(|one| one.verifier.policy.issuer == issuer)?;
        let permissions = map.get("p")?.as_array()?;
        let permissions = permissions.iter().map(|name| name.as_str().map(str::to_owned)).collect::<Option<_>>()?;
        Some(Session { tenant: text(&map, "t")?, user: text(&map, "u")?, permissions, until, issuer })
    }

    pub(crate) fn seal_pending(&self, pending: &Pending) -> Result<String, Error> {
        let body = json!({
            "p": pending.provider, "s": pending.state, "n": pending.nonce.as_str(),
            "v": pending.verifier.as_str(), "r": pending.return_to, "e": pending.until,
        });
        self.pending.seal(body.to_string().into_bytes())
    }

    pub(crate) fn pending(&self, sealed: &[u8], now: u64) -> Option<Pending> {
        let map = strict_object(&self.pending.open(sealed)?)?;
        let until = map.get("e")?.as_u64().filter(|until| *until > now)?;
        Some(Pending {
            provider: text(&map, "p")?,
            state: text(&map, "s")?,
            nonce: Zeroizing::new(text(&map, "n")?),
            verifier: Zeroizing::new(text(&map, "v")?),
            return_to: text(&map, "r")?,
            until,
        })
    }
}
