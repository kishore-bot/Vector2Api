//! `[auth]`: provider tokens, checked by the same verifier as the
//! Python-hosted server (`v2-python/src/jwt.rs`, compiled into this crate
//! too), with the signing keys fetched and refreshed as `vector2/config/oidc.py`
//! does.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use tokio::time::Instant;
use tokio_rustls::TlsConnector;
use v2_core::{Identity, IdentityAuthenticator};

use crate::fetch::{self, Endpoint};
use crate::jwt::Verifier;
use crate::manifest::OidcSpec;

const POLL: Duration = Duration::from_millis(100);

pub struct Oidc(Verifier);

impl IdentityAuthenticator for Oidc {
    fn verify(&self, token: &[u8]) -> Option<Identity> {
        self.0.verify(token)
    }
}

/// A verifier with keys, and the endpoint to refresh them from.
pub struct Started {
    pub verifier: Arc<Oidc>,
    endpoint: Endpoint,
    tls: TlsConnector,
    interval: Duration,
}

/// Finds the key endpoint and installs the first key set.
///
/// # Errors
/// The same message as the Python side, with the reason after it.
pub async fn start(spec: &OidcSpec, folder: &Path) -> Result<Started, String> {
    check(spec)?;
    let failed = |why: String| {
        format!("OIDC startup failed. Check the issuer, TLS trust and signing keys. ({why})")
    };
    let verifier = Verifier::new(
        spec.issuer.clone(),
        spec.audience.clone(),
        spec.algorithms.clone(),
        spec.clock_skew,
        spec.max_age,
        [
            spec.tenant_claim.clone(),
            spec.user_claim.clone(),
            spec.permissions_claim.clone(),
        ],
    )
    .map_err(|e| failed(e.into()))?;
    let ca = spec.ca.as_ref().map(|ca| folder.join(ca));
    let tls = fetch::connector(ca.as_deref()).map_err(failed)?;
    let endpoint = match &spec.jwks_uri {
        Some(uri) => Endpoint::parse(uri, "jwks_uri").map_err(failed)?,
        None => {
            let url = format!(
                "{}/.well-known/openid-configuration",
                spec.issuer.strip_suffix('/').unwrap_or(&spec.issuer)
            );
            let discovery = fetch::get(&tls, &Endpoint::parse(&url, "issuer").map_err(failed)?)
                .await
                .map_err(failed)?;
            let discovery: Json = serde_json::from_slice(&discovery)
                .map_err(|_| failed("the discovery document is not JSON".into()))?;
            if discovery.get("issuer").and_then(Json::as_str) != Some(spec.issuer.as_str()) {
                return Err(failed("OIDC discovery issuer mismatch".into()));
            }
            let uri = discovery
                .get("jwks_uri")
                .and_then(Json::as_str)
                .unwrap_or_default();
            Endpoint::parse(uri, "jwks_uri").map_err(failed)?
        }
    };
    let keys = fetch::get(&tls, &endpoint).await.map_err(failed)?;
    verifier.replace(&keys).map_err(|e| failed(e.into()))?;
    Ok(Started {
        verifier: Arc::new(Oidc(verifier)),
        endpoint,
        tls,
        interval: Duration::from_secs(spec.refresh_interval),
    })
}

/// The ranges of `AuthSettings` in `vector2/config/settings.py`. A refresh
/// interval of 0 would ask the provider for its keys without a pause.
///
/// # Errors
/// The first time that is out of its range.
pub fn check(spec: &OidcSpec) -> Result<(), String> {
    let ranges = [
        ("clock_skew", spec.clock_skew, 0, 60),
        ("refresh_interval", spec.refresh_interval, 1, 86400),
        ("max_age", spec.max_age, 2, 86400),
    ];
    for (name, value, low, high) in ranges {
        if !(low..=high).contains(&value) {
            return Err(format!(
                "auth.{name} is {value}, but must be from {low} to {high}"
            ));
        }
    }
    if spec.max_age <= spec.refresh_interval {
        return Err("Set max_age above refresh_interval".into());
    }
    Ok(())
}

impl Started {
    /// Refreshes the keys every `refresh_interval`, and early when a token
    /// names a key that is not known, at most every 10 seconds. A failed
    /// fetch keeps the last good set until it is too old.
    pub async fn watch(self) {
        let mut early_at = Instant::now();
        let mut next_refresh = early_at + self.interval;
        loop {
            let now = Instant::now();
            if now < early_at {
                tokio::time::sleep_until(early_at).await;
            } else {
                tokio::time::sleep(POLL.min(next_refresh.saturating_duration_since(now))).await;
            }
            let unknown_key = self.verifier.0.take_refresh();
            let now = Instant::now();
            if now < next_refresh && !(unknown_key && now >= early_at) {
                continue;
            }
            if let Ok(keys) = fetch::get(&self.tls, &self.endpoint).await {
                let _ = self.verifier.0.replace(&keys);
            }
            let now = Instant::now();
            early_at = now + self.interval.min(Duration::from_secs(10));
            next_refresh = now + self.interval;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(clock_skew: u64, refresh_interval: u64, max_age: u64) -> OidcSpec {
        OidcSpec {
            issuer: "https://issuer.example".into(),
            audience: "api".into(),
            algorithms: vec!["RS256".into()],
            jwks_uri: None,
            ca: None,
            clock_skew,
            refresh_interval,
            max_age,
            tenant_claim: "tenant".into(),
            user_claim: "sub".into(),
            permissions_claim: "permissions".into(),
        }
    }

    #[test]
    fn times_in_the_ranges_of_python() {
        assert!(check(&spec(0, 300, 900)).is_ok());
        assert!(check(&spec(60, 1, 2)).is_ok());
        for (wrong, message) in [
            (spec(0, 0, 900), "auth.refresh_interval is 0"),
            (spec(61, 300, 900), "auth.clock_skew is 61"),
            (spec(0, 300, 86401), "auth.max_age is 86401"),
            (spec(0, 900, 900), "max_age above refresh_interval"),
        ] {
            let error = check(&wrong).unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }
}
