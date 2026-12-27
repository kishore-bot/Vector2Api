//! The access token of a Google service account:
//! https://developers.google.com/identity/protocols/oauth2/service-account

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use tokio::sync::Mutex;
use v2_client::Client;
use v2_sdk::Error;

use super::http;

const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
/// A token is renewed this long before it ends.
const EARLY: u64 = 60;

pub(crate) struct Account {
    email: String,
    key: RsaKeyPair,
    url: String,
    /// The token and until when it is used. Held during a fetch: one at a time.
    held: Mutex<Option<(String, Instant)>>,
}

fn bad_key() -> Error {
    Error::failed("not_ready", "notify: push_private_key is not an RSA key in PEM form (PKCS#8)")
}

impl Account {
    pub(crate) fn new(email: String, pem: &str, url: String) -> Result<Self, Error> {
        // A secret may carry the two letters `\n` in place of line ends.
        let body: String = pem
            .replace("\\n", "\n")
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .map(str::trim)
            .collect();
        let der = STANDARD.decode(body).map_err(|_| bad_key())?;
        let key = RsaKeyPair::from_pkcs8(&der).map_err(|_| bad_key())?;
        Ok(Self { email, key, url, held: Mutex::new(None) })
    }

    /// The signed claim that is exchanged for a token.
    fn assertion(&self) -> Option<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let claims = serde_json::json!({
            "iss": self.email, "scope": SCOPE, "aud": self.url, "iat": now, "exp": now + 3600,
        });
        let head = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let text = format!("{head}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), text.as_bytes(), &mut signature).ok()?;
        Some(format!("{text}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }

    /// `None` when there is no token: then nothing was sent to a device.
    pub(crate) async fn token(&self, client: &Client) -> Option<String> {
        let mut held = self.held.lock().await;
        if let Some((token, until)) = held.as_ref()
            && Instant::now() < *until
        {
            return Some(token.clone());
        }
        let body = http::form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", &self.assertion()?),
        ]);
        let started = Instant::now();
        let kind = "application/x-www-form-urlencoded";
        let answer = http::post(client, &self.url, None, kind, body).await.ok().filter(|a| a.status == 200)?;
        let json = answer.json();
        let token = json["access_token"].as_str()?.to_owned();
        let lifetime = json["expires_in"].as_u64().unwrap_or(0).min(3600);
        *held = Some((token.clone(), started + Duration::from_secs(lifetime.saturating_sub(EARLY))));
        Some(token)
    }

    /// The provider said that this token is not good.
    pub(crate) async fn forget(&self, token: &str) {
        let mut held = self.held.lock().await;
        if held.as_ref().is_some_and(|(have, _)| have == token) {
            *held = None;
        }
    }
}
