//! The settings of one provider.

use v2_identity::{Alg, Algs, ClaimName, Policy, TenantRule, checked_url, valid_identifier};
use v2_sdk::Error;
use zeroize::Zeroizing;

use super::refuse;
use super::value::Pairs;

/// The path of the callback. It is written in module.toml.
const CALLBACK: &str = "/auth/oidc/callback";

/// How the client proves who it is at the token endpoint.
pub(crate) enum ClientKey {
    /// `client_secret_basic`.
    Secret(Zeroizing<String>),
    /// `private_key_jwt`: the PEM. It is read when the module opens, not when the
    /// settings are only checked.
    Private { pem: Zeroizing<String>, kid: Option<String> },
}

/// `dpop` of a provider: tokens bound to a key of the client (RFC 9449).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dpop {
    /// No proof is read; a bound token is refused.
    Off,
    /// A bound token needs its proof; others stay bearer tokens.
    Optional,
    /// Only bound tokens are taken in a header.
    Required,
}

pub(crate) struct LoginSettings {
    pub(crate) client_id: String,
    pub(crate) redirect_uri: String,
    pub(crate) key: ClientKey,
    pub(crate) scopes: String,
}

pub(crate) struct Provider {
    /// `""` for `[oidc]` itself.
    pub(crate) name: String,
    pub(crate) issuer: String,
    /// What API tokens must be for. Empty: only the login.
    pub(crate) audiences: Vec<String>,
    pub(crate) algorithms: Algs,
    pub(crate) jwks_uri: Option<String>,
    pub(crate) ca: Option<String>,
    pub(crate) leeway: u64,
    pub(crate) refresh_interval: u64,
    pub(crate) max_age: u64,
    pub(crate) parties: Vec<String>,
    pub(crate) tenant: TenantRule,
    pub(crate) user: ClaimName,
    pub(crate) require_email_verified: bool,
    pub(crate) permissions: ClaimName,
    pub(crate) login: Option<LoginSettings>,
    pub(crate) dpop: Dpop,
}

impl Provider {
    /// The claim rules for API tokens, or with `client_id` for ID tokens.
    pub(crate) fn policy(&self, client_id: Option<String>) -> Policy {
        Policy {
            issuer: self.issuer.clone(),
            audiences: self.audiences.clone(),
            client_id,
            parties: self.parties.clone(),
            leeway: self.leeway,
            tenant: self.tenant.clone(),
            user: self.user.clone(),
            permissions: self.permissions.clone(),
            // Two providers never share a user: `sub` is unique only at one issuer.
            user_prefix: if self.name.is_empty() { String::new() } else { format!("{}:", self.name) },
            require_email_verified: self.require_email_verified,
        }
    }

    pub(crate) fn read(name: &str, mut pairs: Pairs, dev: bool) -> Result<Self, Error> {
        let place = pairs.place().to_owned();
        let fail = |message: &str| refuse(format!("[{place}] {message}"));
        pairs.take("kind");

        let issuer = pairs.text("issuer")?.ok_or_else(|| fail("needs issuer, such as https://id.example.com"))?;
        checked_url(&issuer, dev).map_err(|why| fail(&format!("issuer: {why}")))?;
        if issuer.contains('?') {
            return Err(fail("issuer cannot have a query"));
        }
        let audiences = pairs.texts("audience")?.unwrap_or_default();
        let jwks_uri = pairs.text("jwks_uri")?;
        if let Some(url) = &jwks_uri {
            checked_url(url, dev).map_err(|why| fail(&format!("jwks_uri: {why}")))?;
        }
        let algorithms = match pairs.texts("algorithms")? {
            None => Algs::ALL,
            Some(names) => names.iter().try_fold(Algs::NONE, |set, name| {
                Alg::from_name(name).map(|alg| set.with(alg)).ok_or_else(|| {
                    fail("algorithms takes RS256, RS384, RS512, PS256, PS384, PS512, ES256, ES384 or EdDSA")
                })
            })?,
        };
        let refresh_interval = pairs.number("refresh_interval", 1..=86_400, 300)?;
        let max_age = pairs.number("max_age", 2..=86_400, 900)?;
        if max_age <= refresh_interval {
            return Err(fail("max_age must be above refresh_interval"));
        }

        let claim = |pairs: &mut Pairs, key: &str| -> Result<Option<ClaimName>, Error> {
            Ok(pairs.texts(key)?.map(ClaimName))
        };
        let fixed = pairs.text("tenant")?;
        let tenant_claim = claim(&mut pairs, "tenant_claim")?;
        let only = pairs.texts("tenants")?.unwrap_or_default();
        let tenant = match fixed {
            Some(tenant) if tenant_claim.is_none() && only.is_empty() && valid_identifier(&tenant) => {
                TenantRule::Fixed(tenant)
            }
            Some(_) => return Err(fail("takes tenant alone, or tenant_claim with tenants, not both")),
            None => TenantRule::Claim { name: tenant_claim.unwrap_or_else(|| ClaimName::flat("tenant")), only },
        };
        let user = claim(&mut pairs, "user_claim")?.unwrap_or_else(|| ClaimName::flat("sub"));
        let require_email_verified = pairs.flag("require_email_verified", true)?;
        let permissions = claim(&mut pairs, "permissions_claim")?.unwrap_or_else(|| ClaimName::flat("permissions"));

        let login = Self::login(&mut pairs, &place, dev)?;
        let dpop = match pairs.text("dpop")?.as_deref() {
            None | Some("off") => Dpop::Off,
            Some("optional") => Dpop::Optional,
            Some("required") => Dpop::Required,
            Some(_) => return Err(fail("dpop is \"off\", \"optional\" or \"required\"")),
        };
        match &login {
            None if audiences.is_empty() => {
                return Err(fail("needs audience (to check tokens of an API) or client_id (to sign users in)"));
            }
            Some(login) if audiences.contains(&login.client_id) => {
                return Err(fail(
                    "audience must not be the client_id: an ID token of the login would then pass as an API token",
                ));
            }
            _ => {}
        }
        let provider = Self {
            name: name.to_owned(),
            issuer,
            audiences,
            algorithms,
            jwks_uri,
            ca: pairs.text("ca")?,
            // 30 s: a provider whose clock is a little ahead must not fail every new token.
            leeway: pairs.number("clock_skew", 0..=60, 30)?,
            refresh_interval,
            max_age,
            parties: pairs.texts("authorized_parties")?.unwrap_or_default(),
            tenant,
            user,
            require_email_verified,
            permissions,
            login,
            dpop,
        };
        match pairs.first_key() {
            None => Ok(provider),
            Some(key) => Err(fail(&format!(
                "has {key}, which is not a setting. Use issuer, audience, algorithms, jwks_uri, ca, clock_skew, \
                 refresh_interval, max_age, tenant, tenant_claim, tenants, user_claim, require_email_verified, \
                 permissions_claim, \
                 authorized_parties, client_id, redirect_uri, scopes or dpop; client_secret and client_key are secrets."
            ))),
        }
    }

    fn login(pairs: &mut Pairs, place: &str, dev: bool) -> Result<Option<LoginSettings>, Error> {
        let fail = |message: &str| refuse(format!("[{place}] {message}"));
        let client_id = pairs.text("client_id")?;
        let redirect_uri = pairs.text("redirect_uri")?;
        let secret = pairs.text("client_secret")?.map(Zeroizing::new);
        let pem = pairs.text("client_key")?.map(Zeroizing::new);
        let kid = pairs.text("client_key_id")?;
        let scopes = pairs.texts("scopes")?;
        let Some(client_id) = client_id else {
            if redirect_uri.is_some() || secret.is_some() || pem.is_some() || kid.is_some() || scopes.is_some() {
                return Err(fail("has settings of a login but no client_id. Add client_id, or remove them."));
            }
            return Ok(None);
        };
        let redirect_uri = redirect_uri.ok_or_else(|| {
            fail("a login needs redirect_uri, such as https://app.example.com/auth/oidc/callback")
        })?;
        checked_url(&redirect_uri, dev).map_err(|why| fail(&format!("redirect_uri: {why}")))?;
        let path = redirect_uri.split('?').next().unwrap_or_default();
        if !path.ends_with(CALLBACK) {
            return Err(fail("redirect_uri must end with /auth/oidc/callback (a query may follow)"));
        }
        let key = match (secret, pem) {
            (Some(secret), None) => ClientKey::Secret(secret),
            (None, Some(pem)) => ClientKey::Private { pem, kid },
            _ => {
                return Err(fail(
                    "a login needs one of the secrets client_secret or client_key: vector2 secrets set \
                     oidc.client_secret (with [oidc.NAME]: oidc.NAME.client_secret)",
                ));
            }
        };
        let mut scopes = scopes.unwrap_or_default();
        if !scopes.iter().any(|scope| scope == "openid") {
            scopes.insert(0, "openid".into());
        }
        Ok(Some(LoginSettings { client_id, redirect_uri, key, scopes: scopes.join(" ") }))
    }
}
