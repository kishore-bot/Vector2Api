//! `[oidc]` and `[oidc.NAME]` of vector.toml, checked. Every refusal says what to
//! change. A secret is never part of a message.

mod provider;
mod value;

use std::collections::HashSet;

use v2_identity::TenantRule;
use v2_sdk::{Args, Error, Settings, Val};
use zeroize::Zeroizing;

pub(crate) use provider::{ClientKey, Dpop, Provider};
pub(crate) use value::Pairs;

use crate::login::decode_query;

/// The most providers of one app.
const MAX_PROVIDERS: usize = 8;
const MIN_COOKIE_KEY: usize = 32;

/// The checked settings.
pub struct Config {
    pub(crate) providers: Vec<Provider>,
    /// Present when some provider has a login.
    pub(crate) cookie_key: Option<Zeroizing<String>>,
    /// The page after a login that names none.
    pub(crate) after_login: String,
    pub(crate) session_seconds: u64,
    pub(crate) folder: String,
    pub(crate) dev: bool,
}

pub(crate) fn refuse(message: impl Into<String>) -> Error {
    Error::refused("bad_settings", message)
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let Val::List(items) = args.to_val() else {
            return Err(refuse("the settings of [oidc] must be a list of pairs"));
        };
        Self::from_pairs(Pairs::read("oidc", items)?)
    }
}

/// A local path to send a browser to: never another host.
pub(crate) fn local_path(path: &str) -> bool {
    path.len() <= 512
        && path.starts_with('/')
        && !path.starts_with("//")
        && path.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
}

fn provider_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Config {
    pub(crate) fn from_pairs(mut pairs: Pairs) -> Result<Self, Error> {
        let folder = pairs.text("folder")?.unwrap_or_default();
        let dev = pairs.text("flavor")?.as_deref() == Some("dev");
        let entries = pairs.entries()?;
        let cookie_key = pairs.text("cookie_key")?.map(Zeroizing::new);
        let after_login = pairs.text("after_login")?.unwrap_or_else(|| "/".into());
        let session_seconds = pairs.number("session_seconds", 60..=86_400, 3600)?;
        if !local_path(&after_login) {
            return Err(refuse("[oidc] after_login must be a path of this app, such as /home"));
        }

        let mut providers = Vec::new();
        // The entry "" is the section itself, which the top pairs hold already.
        let named: Vec<_> = entries.into_iter().filter(|(name, _)| !name.is_empty()).collect();
        for (name, _) in &named {
            // The engine also sends each sub-table among the top pairs, as text.
            pairs.take(name);
        }
        if let Some(name) = pairs.a_table() {
            return Err(refuse(format!("[oidc.{name}] needs the line kind = \"oidc\", so that its secrets are read")));
        }
        if named.is_empty() {
            providers.push(Provider::read("", pairs, dev)?);
        } else {
            pairs.take("kind");
            if let Some(key) = pairs.first_key() {
                return Err(refuse(format!(
                    "[oidc] has {key} beside [oidc.NAME] providers. Move it into one of them."
                )));
            }
            for (name, own) in named {
                if !provider_name(&name) {
                    return Err(refuse(format!("[oidc.{name}]: a name has at most 32 of a-z, 0-9 and _")));
                }
                providers.push(Provider::read(&name, own, dev)?);
            }
        }
        let config = Self { providers, cookie_key, after_login, session_seconds, folder, dev };
        config.check_together()?;
        Ok(config)
    }

    /// The rules between the providers.
    fn check_together(&self) -> Result<(), Error> {
        if self.providers.len() > MAX_PROVIDERS {
            return Err(refuse(format!("[oidc] takes at most {MAX_PROVIDERS} providers")));
        }
        let several_logins = self.providers.iter().filter(|one| one.login.is_some()).count() > 1;
        let mut issuers = HashSet::new();
        let mut redirects = HashSet::new();
        for provider in &self.providers {
            if !issuers.insert(&provider.issuer) {
                return Err(refuse("two providers of [oidc] have the same issuer. Keep one of them."));
            }
            // Else one provider could claim the tenant of another one.
            if self.providers.len() > 1
                && matches!(&provider.tenant, TenantRule::Claim { only, .. } if only.is_empty())
            {
                return Err(refuse(format!(
                    "[oidc.{0}] needs tenant = \"...\" or tenants = [...]: with several providers, each one may \
                     only speak for its own tenants",
                    provider.name
                )));
            }
            if let Some(login) = &provider.login {
                // Against a mix-up of providers: the answer says which login it is for.
                let named = login.redirect_uri.split_once('?').and_then(|(_, query)| decode_query(query));
                let named = named.is_some_and(|query| {
                    query.iter().any(|(key, value)| key == "provider" && *value == provider.name)
                });
                if several_logins && !named {
                    return Err(refuse(format!(
                        "[oidc.{0}] redirect_uri must end with ?provider={0}, because several providers sign users in",
                        provider.name
                    )));
                }
                redirects.insert(&login.redirect_uri);
            }
        }
        if !redirects.is_empty() && self.cookie_key.as_ref().is_none_or(|key| key.len() < MIN_COOKIE_KEY) {
            return Err(refuse(
                "a login needs the secret cookie_key of at least 32 characters: vector2 secrets set oidc.cookie_key",
            ));
        }
        Ok(())
    }
}
