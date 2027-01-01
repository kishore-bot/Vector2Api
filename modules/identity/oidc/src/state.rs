//! One instance: the gate for API tokens, the login of each provider, and the
//! thread that keeps the keys fresh.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use v2_client::{Client, Options};
use v2_identity::{ClaimName, Gate, KeyStore, Refresher, Signer, Source, Verifier};
use v2_sdk::{Error, Host, Level};

use crate::login::{Login, LoginState, Secret};
use crate::settings::{ClientKey, Config, Dpop, Provider, refuse};

pub struct State {
    pub(crate) api: Gate,
    /// `dpop` of each issuer.
    pub(crate) dpop: Vec<(String, Dpop)>,
    /// `None` when no provider has a login.
    pub(crate) login: Option<LoginState>,
    pub(crate) host: Host,
    /// Dropped with the state, which stops and joins its thread.
    _refresher: Refresher,
}

fn options(provider: &Provider, folder: &str) -> Options {
    Options {
        connect: Duration::from_secs(5),
        first_byte: Duration::from_secs(10),
        total: Duration::from_secs(15),
        ca_file: provider.ca.as_ref().map(|ca| Path::new(folder).join(ca)),
        ..Options::default()
    }
}

/// Said at each start, so that nobody forgets that the switch is off.
fn unproven_warning(name: &str) -> String {
    let place = if name.is_empty() { "oidc".to_owned() } else { format!("oidc.{name}") };
    format!(
        "oidc: [{place}] takes a token that does not say the e-mail address was proven \
         (require_email_verified = false). Use it only if the provider lets nobody choose an address"
    )
}

impl State {
    pub(crate) fn open(config: Config, host: Host) -> Result<Self, Error> {
        let mut api = Vec::new();
        let mut logins = Vec::new();
        let mut jobs = Vec::new();
        for provider in &config.providers {
            if !provider.require_email_verified && provider.user == ClaimName::flat("email") {
                host.log(Level::Warn, &unproven_warning(&provider.name));
            }
            let keys = Arc::new(KeyStore::new(Duration::from_secs(provider.max_age)));
            let source = Source {
                issuer: provider.issuer.clone(),
                jwks_uri: provider.jwks_uri.clone(),
                discover: provider.login.is_some(),
                dev: config.dev,
            };
            let interval = Duration::from_secs(provider.refresh_interval);
            jobs.push((source, keys.clone(), interval, options(provider, &config.folder)));
            if !provider.audiences.is_empty() {
                let policy = provider.policy(None);
                api.push(Verifier { policy, algorithms: provider.algorithms, keys: keys.clone() });
            }
            if let Some(settings) = &provider.login {
                let secret = match &settings.key {
                    ClientKey::Secret(secret) => Secret::Basic(secret.clone()),
                    ClientKey::Private { pem, kid } => {
                        Secret::Key(Signer::from_pem(pem, kid.clone()).map_err(|why| refuse(why.0))?)
                    }
                };
                let client = Client::new(options(provider, &config.folder))
                    .map_err(|_| refuse("the ca file or the system certificates cannot be read. Check ca."))?;
                let policy = provider.policy(Some(settings.client_id.clone()));
                logins.push(Login {
                    name: provider.name.clone(),
                    client_id: settings.client_id.clone(),
                    redirect_uri: settings.redirect_uri.clone(),
                    scopes: settings.scopes.clone(),
                    secret,
                    client,
                    verifier: Verifier { policy, algorithms: provider.algorithms, keys },
                });
            }
        }
        let login = match &config.cookie_key {
            Some(key) if !logins.is_empty() => Some(LoginState::new(
                logins,
                key.as_bytes(),
                config.after_login.clone(),
                config.session_seconds,
            )?),
            _ => None,
        };
        let refresher = Refresher::start(jobs, move |why| host.log(Level::Warn, &format!("oidc: {why}")))
            .map_err(|why| Error::failed("oidc", why.0))?;
        let dpop = config.providers.iter().map(|one| (one.issuer.clone(), one.dpop)).collect();
        Ok(Self { api: Gate::new(api), dpop, login, host, _refresher: refresher })
    }
}
