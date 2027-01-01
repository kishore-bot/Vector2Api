//! The claims of a verified token: who it is from, whom it is for, how long it
//! holds, and who the caller is.

use std::fmt;

use serde_json::{Map, Value};

use crate::error::Refusal;

/// The most permission names of one caller (`engine/security/src/auth.rs`).
pub const MAX_PERMISSIONS: usize = 64;
/// Claims of a token that an app with `login` and `oauth` made for another program.
pub const CAP: &str = "v2_cap";
pub const HELD: &str = "v2_held";
/// The longest permission name, tenant and user.
const MAX_NAME: usize = 256;

/// Permission names are nonempty and bounded, without whitespace or controls.
#[must_use]
pub fn valid_permission(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A tenant or a user: a short text that is not blank and has no controls.
#[must_use]
pub fn valid_identifier(value: &str) -> bool {
    value.len() <= MAX_NAME && !value.trim().is_empty() && !value.chars().any(char::is_control)
}

/// Where a claim stands. One name is taken as it is, also with dots or slashes (a
/// URL); several names go down into objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimName(pub Vec<String>);

impl ClaimName {
    #[must_use]
    pub fn flat(name: &str) -> Self {
        Self(vec![name.to_owned()])
    }

    fn find<'a>(&self, claims: &'a Map<String, Value>) -> Option<&'a Value> {
        let (first, rest) = self.0.split_first()?;
        rest.iter().try_fold(claims.get(first)?, |value, name| value.get(name))
    }
}

/// Where the tenant of a caller comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TenantRule {
    /// From a claim. With a list, only these tenants are accepted.
    Claim { name: ClaimName, only: Vec<String> },
    /// Every caller of this provider has this tenant.
    Fixed(String),
}

/// The rules for one kind of token of one provider.
#[derive(Clone, Debug)]
pub struct Policy {
    pub issuer: String,
    /// The token must be for one of these.
    pub audiences: Vec<String>,
    /// The token is an ID token of this client: the OpenID Connect rules hold.
    pub client_id: Option<String>,
    /// When not empty, the `azp` claim of an access token must be one of these.
    pub parties: Vec<String>,
    /// Seconds of difference between the clocks.
    pub leeway: u64,
    pub tenant: TenantRule,
    pub user: ClaimName,
    pub permissions: ClaimName,
    /// Put before the user, so that two providers never share a user.
    pub user_prefix: String,
    /// With `user` from `email`: a token that does not say `email_verified` is refused.
    /// One that says it is not proven is refused whatever stands here.
    pub require_email_verified: bool,
}

/// Who the token says is calling.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    pub tenant: String,
    pub user: String,
    pub permissions: Vec<String>,
    /// The most that the token may do here, whatever a role gives its user: it is of a
    /// program that the person allowed some things (the module `oauth`).
    pub cap: Option<Vec<String>>,
    /// `exp` of the token, in seconds since 1970.
    pub expires: u64,
    /// `auth_time`: when the person logged in, when the issuer says it.
    pub authenticated: Option<u64>,
    /// `cnf.jkt`: the thumbprint of the key that the token is bound to (RFC 9449).
    /// Who takes the token asks for a proof of that key.
    pub key: Option<String>,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Identity(hidden)")
    }
}

/// A time claim in whole seconds. RFC 7519 allows a fraction.
fn seconds(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_f64().filter(|time| (0.0..1e15).contains(time)).map(|time| time as u64))
}

impl Policy {
    /// Checks the claims of a token whose signature was right. `None`: refused.
    pub(crate) fn identity(&self, claims: &Map<String, Value>, now: u64) -> Option<Identity> {
        if claims.get("iss")?.as_str()? != self.issuer {
            return None;
        }
        self.audience(claims)?;
        let expires = seconds(claims.get("exp")?)?;
        if now >= expires.saturating_add(self.leeway) {
            return None;
        }
        let latest = now.saturating_add(self.leeway);
        if let Some(not_before) = claims.get("nbf") {
            let not_before = seconds(not_before)?;
            if not_before > latest || not_before >= expires {
                return None;
            }
        }
        match claims.get("iat") {
            Some(issued) if seconds(issued)? > latest => return None,
            // OpenID Connect requires it in an ID token.
            None if self.client_id.is_some() => return None,
            _ => {}
        }
        let subject = claims.get("sub")?.as_str()?;
        let user = self.user.find(claims)?.as_str()?;
        // Anybody may type an address at the provider. One that it says is not proven
        // names nobody. Some providers send this claim as a text.
        let unproven = |claim: &Value| *claim != Value::Bool(true) && claim.as_str() != Some("true");
        if self.user == ClaimName::flat("email")
            && claims.get("email_verified").map_or(self.require_email_verified, unproven)
        {
            return None;
        }
        if !valid_identifier(subject) || !valid_identifier(user) {
            return None;
        }
        let user = format!("{}{user}", self.user_prefix);
        let tenant = match &self.tenant {
            TenantRule::Fixed(tenant) => tenant.clone(),
            TenantRule::Claim { name, only } => {
                let tenant = name.find(claims)?.as_str()?;
                if !valid_identifier(tenant) || !(only.is_empty() || only.iter().any(|one| one == tenant)) {
                    return None;
                }
                tenant.to_owned()
            }
        };
        if !valid_identifier(&user) {
            return None;
        }
        let authenticated = claims.get("auth_time").and_then(seconds);
        // A cap that cannot be read must not become a token without one.
        let cap = match claims.get(CAP) {
            None => None,
            Some(cap) => Some(permissions(Some(cap))?),
        };
        // Beside its cap our own server says all names of the account: a role of this app
        // is found by its name.
        let held = claims.get(HELD).filter(|_| cap.is_some() && self.permissions == ClaimName::flat("permissions"));
        let permissions = permissions(held.or_else(|| self.permissions.find(claims)))?;
        // A binding that cannot be read must not become a token without one.
        let key = match claims.get("cnf") {
            None => None,
            Some(cnf) => match cnf.as_object()?.get("jkt") {
                None => None,
                Some(jkt) => Some(jkt.as_str().filter(|jkt| v2_dpop::is_thumbprint(jkt))?.to_owned()),
            },
        };
        Some(Identity { tenant, user, permissions, cap, expires, authenticated, key })
    }

    /// Why these claims were refused: `RanOut` when they were good just before `exp`.
    pub(crate) fn why(&self, claims: &Map<String, Value>, now: u64) -> Refusal {
        let before = claims.get("exp").and_then(seconds).filter(|exp| *exp <= now).and_then(|exp| exp.checked_sub(1));
        match before.and_then(|before| self.identity(claims, before)) {
            Some(_) => Refusal::RanOut,
            None => Refusal::Unauthenticated,
        }
    }

    /// `aud` and `azp`.
    fn audience(&self, claims: &Map<String, Value>) -> Option<()> {
        let audiences: Vec<&str> = match claims.get("aud")? {
            Value::String(one) => vec![one.as_str()],
            Value::Array(many) => many.iter().map(Value::as_str).collect::<Option<_>>()?,
            _ => return None,
        };
        let known = |aud: &str| self.audiences.iter().any(|one| one == aud);
        let party = match claims.get("azp") {
            None => None,
            Some(value) => Some(value.as_str()?),
        };
        if let Some(client) = &self.client_id {
            // An ID token is for this client, and every other audience is one we trust.
            if !audiences.contains(&client.as_str()) || !audiences.iter().all(|aud| aud == client || known(aud)) {
                return None;
            }
            if party.is_some_and(|party| party != client) || (audiences.len() > 1 && party.is_none()) {
                return None;
            }
        } else {
            if !audiences.iter().any(|aud| known(aud)) {
                return None;
            }
            // In an access token `azp` names the client that asked, not the audience.
            if !self.parties.is_empty() && !party.is_some_and(|party| self.parties.iter().any(|one| one == party)) {
                return None;
            }
        }
        Some(())
    }
}

/// A list of names, or one text with names between spaces. No claim: no permission.
fn permissions(claim: Option<&Value>) -> Option<Vec<String>> {
    let names: Vec<&str> = match claim {
        None => return Some(Vec::new()),
        Some(Value::String(text)) => text.split(' ').filter(|name| !name.is_empty()).take(MAX_PERMISSIONS + 1).collect(),
        Some(Value::Array(list)) if list.len() <= MAX_PERMISSIONS => list.iter().map(Value::as_str).collect::<Option<_>>()?,
        _ => return None,
    };
    (names.len() <= MAX_PERMISSIONS && names.iter().all(|name| valid_permission(name)))
        .then(|| names.into_iter().map(str::to_owned).collect())
}
