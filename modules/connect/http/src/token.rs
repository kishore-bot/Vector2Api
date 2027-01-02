//! The token of a profile with `issuer`: client credentials (RFC 6749 section 4.4).
//! The app asks the login server with its own id and secret, keeps the token in
//! memory and renews it before it ends. One request at a time asks for a new one.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::{Method, Uri};
use serde_json::{Map, Value};
use tokio::sync::Mutex;
use tokio::time::Instant;
use v2_sdk::Error;

use crate::send::{Outbound, Policy};

const MAX_DOCUMENT: usize = 64 * 1024;
const MAX_TOKEN: usize = 8192;
/// How long one call to the login server may take, at most.
const LIMIT: Duration = Duration::from_secs(10);
/// For a server that does not say how long its token lasts.
const UNSAID: u64 = 300;
/// A token is renewed after nine tenths of its life, at most this long before its end.
const AHEAD: Duration = Duration::from_secs(60);
/// The other service refused a token that is younger than this: a new one would not
/// help, and each call would ask the login server again.
const YOUNG: Duration = Duration::from_secs(5);
/// While the old token is still good, a call waits only so long for a new one, and after
/// a failure nobody asks again for the pause.
const SHORT: Duration = Duration::from_secs(2);
const PAUSE: Duration = Duration::from_secs(5);
const SILENT: &str = "the login server does not answer in time";

pub(crate) struct Login {
    pub(crate) issuer: String,
    pub(crate) client_id: String,
    pub(crate) secret: String,
}

struct Token {
    value: String,
    made: Instant,
    renew: Instant,
    end: Instant,
}

/// What only the one that asks may see.
#[derive(Default)]
struct Asking {
    /// Where the token comes from, and whether the id and secret go into the form.
    endpoint: Option<(String, bool)>,
    /// When the last try failed, and why.
    failed: Option<(Instant, &'static str)>,
}

pub(crate) struct Tokens {
    login: Login,
    client: Outbound,
    /// For finding the address and for the token together: less than the call itself has,
    /// so that the failure is known before the call is given up.
    limit: Duration,
    now: RwLock<Option<Arc<Token>>>,
    asking: Mutex<Asking>,
}

impl Tokens {
    pub(crate) fn new(login: Login, profile: &Policy) -> Result<Self, Error> {
        let limit = (profile.timeout / 2).min(LIMIT).max(Duration::from_millis(1));
        let policy = Policy {
            timeout: profile.timeout.min(LIMIT),
            max_response_bytes: MAX_DOCUMENT,
            max_inflight: 4,
            // The secret goes to the address that the server names, and nowhere else.
            max_redirects: 0,
            retries: 0,
            allow_private_hosts: profile.allow_private_hosts.clone(),
        };
        Ok(Self { login, client: Outbound::new(policy)?, limit, now: RwLock::default(), asking: Mutex::default() })
    }

    fn known(&self) -> Option<Arc<Token>> {
        self.now.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn keep(&self, token: Option<Arc<Token>>) {
        *self.now.write().unwrap_or_else(PoisonError::into_inner) = token;
    }

    /// The token for a call. An old one still counts while a new one cannot be had, and
    /// nobody waits behind the one call that asks for it.
    ///
    /// # Errors
    /// There is none, and the login server gives none. The text holds no secret.
    pub(crate) async fn get(&self) -> Result<String, Error> {
        let came = Instant::now();
        let Some(token) = self.known().filter(|token| came < token.end) else {
            return self.first(came).await;
        };
        if came >= token.renew
            && let Ok(mut asking) = self.asking.try_lock()
            && asking.failed.is_none_or(|(at, _)| at.elapsed() >= PAUSE)
            && let Ok(value) = self.renewed(&mut asking, SHORT.min(self.limit)).await
        {
            return Ok(value);
        }
        Ok(token.value.clone())
    }

    /// Without a token that counts every call waits for one answer.
    async fn first(&self, came: Instant) -> Result<String, Error> {
        let mut asking = self.asking.lock().await;
        // Somebody else may have asked while this call waited.
        if let Some(token) = self.known().filter(|token| Instant::now() < token.renew) {
            return Ok(token.value.clone());
        }
        let done = match asking.failed.filter(|(at, _)| *at >= came) {
            Some((_, why)) => Err(why),
            None => self.renewed(&mut asking, self.limit).await,
        };
        done.map_err(|why| Error::refused("E_UNAVAILABLE", why))
    }

    async fn renewed(&self, asking: &mut Asking, limit: Duration) -> Result<String, &'static str> {
        let asked = tokio::time::timeout(limit, self.ask(asking)).await;
        match asked.unwrap_or(Err(SILENT)) {
            Ok(token) => {
                let value = token.value.clone();
                asking.failed = None;
                self.keep(Some(Arc::new(token)));
                Ok(value)
            }
            Err(why) => {
                // The server may have moved its address.
                *asking = Asking { endpoint: None, failed: Some((Instant::now(), why)) };
                Err(why)
            }
        }
    }

    /// The service refused this token. Gives whether another try can get a new one.
    pub(crate) fn refused(&self, value: &str) -> bool {
        match self.known() {
            Some(token) if token.value == value => {
                let old = token.made.elapsed() >= YOUNG;
                if old {
                    self.keep(None);
                }
                old
            }
            // Another call has renewed it already.
            _ => true,
        }
    }

    async fn ask(&self, asking: &mut Asking) -> Result<Token, &'static str> {
        if asking.endpoint.is_none() {
            asking.endpoint = Some(self.discover().await?);
        }
        let (endpoint, in_form) = asking.endpoint.as_ref().ok_or("the login server has no address for tokens")?;
        let Login { client_id, secret, .. } = &self.login;
        let mut form = String::from("grant_type=client_credentials");
        let mut headers = vec![
            ("accept".to_owned(), "application/json".to_owned()),
            ("content-type".to_owned(), "application/x-www-form-urlencoded".to_owned()),
        ];
        // RFC 6749 section 2.3.1: both are form-encoded before base64.
        let (id, key) = (encoded(client_id), encoded(secret));
        if *in_form {
            form.push_str(&format!("&client_id={id}&client_secret={key}"));
        } else {
            headers.push(("authorization".to_owned(), format!("Basic {}", STANDARD.encode(format!("{id}:{key}")))));
        }
        let made = Instant::now();
        let (status, body) = self.call(Method::POST, endpoint, headers, form).await?;
        match status {
            200 => {}
            400 | 401 | 403 => return Err("the login server refused this app. Check client_id and the secret client_secret"),
            _ => return Err("the login server gave no token"),
        }
        let answer = object(&body).ok_or("the login server gave an answer that is no token")?;
        let bearer = answer.get("token_type").and_then(Value::as_str).is_some_and(|kind| kind.eq_ignore_ascii_case("bearer"));
        if !bearer {
            return Err("the login server gave a token that is no bearer token. This client cannot use it");
        }
        let value = answer.get("access_token").and_then(Value::as_str);
        let value = value.filter(|value| (1..=MAX_TOKEN).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic()));
        let value = value.ok_or("the login server gave an answer that is no token")?.to_owned();
        let life = Duration::from_secs(answer.get("expires_in").map_or(UNSAID, seconds).min(86_400));
        Ok(Token { value, made, renew: made + life.saturating_sub((life / 10).min(AHEAD)), end: made + life })
    }

    /// The address for tokens, from the metadata of the server (RFC 8414, or OpenID
    /// Connect Discovery when there is none).
    async fn discover(&self) -> Result<(String, bool), &'static str> {
        let issuer = self.login.issuer.trim_end_matches('/');
        let (host, path) = parted(issuer).ok_or("issuer is no address")?;
        let places = [
            format!("{host}/.well-known/oauth-authorization-server{path}"),
            format!("{issuer}/.well-known/openid-configuration"),
        ];
        let accept = || vec![("accept".to_owned(), "application/json".to_owned())];
        for place in places {
            let (status, body) = self.call(Method::GET, &place, accept(), String::new()).await?;
            if status == 404 {
                continue;
            }
            let document = object(&body).filter(|_| status == 200);
            let document = document.ok_or("the login server does not describe itself. Check issuer")?;
            if document.get("issuer").and_then(Value::as_str) != Some(&self.login.issuer) {
                return Err("the login server names another issuer. Set issuer to its exact text");
            }
            // A server may describe only its keys here and the rest at the other place.
            let Some(endpoint) = document.get("token_endpoint").and_then(Value::as_str) else {
                continue;
            };
            if issuer.starts_with("https://") && !endpoint.starts_with("https://") {
                return Err("the login server names an address for tokens without HTTPS");
            }
            let ways = document.get("token_endpoint_auth_methods_supported").and_then(Value::as_array);
            let takes = |way: &str| ways.is_some_and(|ways| ways.iter().any(|one| one.as_str() == Some(way)));
            return match ways.is_none() || takes("client_secret_basic") {
                true => Ok((endpoint.to_owned(), false)),
                false if takes("client_secret_post") => Ok((endpoint.to_owned(), true)),
                false => Err("the login server takes no client_secret"),
            };
        }
        Err("the login server has no address for tokens. Check issuer")
    }

    async fn call(
        &self,
        method: Method,
        url: &str,
        headers: Vec<(String, String)>,
        body: String,
    ) -> Result<(u16, Vec<u8>), &'static str> {
        const UNREACHED: &str = "the login server cannot be reached, or sends elsewhere. Check issuer";
        let (host, path) = parted(url).ok_or("the login server names an address that is not valid")?;
        let path = if path.is_empty() { "/" } else { &path };
        let answer = self.client.send(&host, method, path, headers, Bytes::from(body), None).await;
        answer.map(|answer| (answer.status, answer.body)).map_err(|_| UNREACHED)
    }
}

/// Scheme and host, then path and query, without a single slash.
fn parted(url: &str) -> Option<(String, String)> {
    let uri: Uri = url.parse().ok()?;
    let path = uri.path_and_query().map_or("", |path| path.as_str());
    let path = if path == "/" { "" } else { path };
    Some((format!("{}://{}", uri.scheme_str()?, uri.authority()?), path.to_owned()))
}

fn object(body: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice(body) {
        Ok(Value::Object(found)) => Some(found),
        _ => None,
    }
}

/// Some servers send the number as a text. Anything else lasts for one call.
fn seconds(value: &Value) -> u64 {
    value.as_u64().or_else(|| value.as_str()?.parse().ok()).unwrap_or(0)
}

fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'*' => out.push(char::from(byte)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[path = "token_tests.rs"]
#[cfg(test)]
mod tests;
