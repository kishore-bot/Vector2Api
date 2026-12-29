//! The Google API endpoint: the access token of the service account (cached until
//! it nearly expires), and the requests with `Authorization: Bearer`.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use http::Method;
use v2_client::Request;
use v2_sdk::Error;
use v2_storage::error::{failed, forbidden};
use v2_storage::http::{Answer, Http, Step};
use v2_storage::limits::now_secs;
use v2_storage::{Bytes, Range, Reader, uri};

use crate::sign;

/// The scope of the token: read and write objects, nothing else.
const SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_write";
/// A token is renewed this many seconds before it ends.
const RENEW_BEFORE: u64 = 120;
/// After a fetch that failed, calls get its error at once for this long instead of each asking again.
const AFTER_FAILURE: Duration = Duration::from_secs(5);

/// The parts of a service account JSON key that the storage uses.
pub struct Account {
    pub email: String,
    pub der: Vec<u8>,
    pub token_uri: String,
}

pub struct Remote {
    http: Http,
    /// `https://host`, with no trailing `/`.
    pub endpoint: String,
    pub bucket: String,
    pub account: Account,
    /// The token and the second it ends.
    pub(crate) token: Mutex<Option<(String, u64)>>,
    /// Held while a token is fetched: one fetch at a time. It keeps the last failure
    /// and its time.
    fetch: tokio::sync::Mutex<Option<(Instant, Error)>>,
}

/// Scheme (`true` is https), host and port of an address, or `None` when it is not one.
pub fn origin(url: &str) -> Option<(bool, String, u16)> {
    let uri: http::Uri = url.parse().ok()?;
    let https = match uri.scheme_str()? {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let authority = uri.authority()?;
    if authority.as_str().contains('@') {
        return None;
    }
    let port = authority.port_u16().unwrap_or(if https { 443 } else { 80 });
    Some((https, authority.host().to_ascii_lowercase(), port))
}

impl Remote {
    pub fn new(endpoint: String, bucket: String, account: Account) -> Result<Self, Error> {
        let http = Http::new()?;
        Ok(Self { http, endpoint, bucket, account, token: Mutex::new(None), fetch: tokio::sync::Mutex::new(None) })
    }

    /// Whether `url` is on the endpoint's own host. The token goes nowhere else.
    pub fn is_endpoint(&self, url: &str) -> bool {
        origin(url).is_some_and(|found| Some(found) == origin(&self.endpoint))
    }

    fn cached(&self) -> Option<String> {
        let held = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        held.as_ref().filter(|(_, until)| now_secs() + RENEW_BEFORE < *until).map(|(text, _)| text.clone())
    }

    /// The access token. When the cached one is near its end, one call fetches a new
    /// one and the others wait for it.
    async fn token(&self) -> Result<String, Error> {
        if let Some(token) = self.cached() {
            return Ok(token);
        }
        let mut failure = self.fetch.lock().await;
        // Another call may have fetched it while this one waited.
        if let Some(token) = self.cached() {
            return Ok(token);
        }
        if let Some((at, error)) = failure.as_ref()
            && at.elapsed() < AFTER_FAILURE
        {
            return Err(error.clone());
        }
        match self.fetch_token().await {
            Ok((token, until)) => {
                *failure = None;
                *self.token.lock().unwrap_or_else(PoisonError::into_inner) = Some((token.clone(), until));
                Ok(token)
            }
            Err(error) => {
                *failure = Some((Instant::now(), error.clone()));
                Err(error)
            }
        }
    }

    /// Exchanges a signed JWT for a token. Returns it with the second it ends.
    async fn fetch_token(&self) -> Result<(String, u64), Error> {
        let now = now_secs();
        let header = sign::b64url(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = serde_json::json!({
            "iss": self.account.email,
            "scope": SCOPE,
            "aud": self.account.token_uri,
            "iat": now,
            "exp": now + 3600,
        })
        .to_string();
        let unsigned = format!("{header}.{}", sign::b64url(claims.as_bytes()));
        let signature = sign::rs256(&self.account.der, unsigned.as_bytes())?;
        let assertion = format!("{unsigned}.{}", sign::b64url(&signature));
        let body = format!(
            "grant_type={}&assertion={}",
            uri::encode("urn:ietf:params:oauth:grant-type:jwt-bearer", false),
            uri::encode(&assertion, false)
        );
        let sent = body.len();
        let request = Request::post(self.account.token_uri.clone())
            .header("content-type", "application/x-www-form-urlencoded")
            .map_err(|_| failed("a header is refused by the client"))?
            .body(body);
        let answer = self.http.send(Step::Read, request, sent).await?;
        if !(200..300).contains(&answer.status) {
            return Err(forbidden("the service account could not get a token"));
        }
        let parsed: serde_json::Value = serde_json::from_str(answer.text()?).map_err(|_| failed("the token answer is not JSON"))?;
        let access = parsed.get("access_token").and_then(|v| v.as_str()).ok_or_else(|| failed("the token answer has no token"))?;
        let lifetime = parsed.get("expires_in").and_then(serde_json::Value::as_u64).unwrap_or(3600);
        Ok((access.to_owned(), now.saturating_add(lifetime)))
    }

    /// A request with the token. `url` is a full URL on the endpoint's host.
    async fn request(&self, method: Method, url: String, headers: &[(String, String)], body: Bytes) -> Result<Request, Error> {
        let token = self.token().await?;
        let mut request = Request::new(method, url)
            .header("authorization", &format!("Bearer {token}"))
            .map_err(|_| failed("a header is refused by the client"))?;
        for (name, value) in headers {
            request = request.header(name, value).map_err(|_| failed("a header is refused by the client"))?;
        }
        Ok(request.body(body))
    }

    /// Sends one request and reads its whole answer.
    pub async fn call(&self, step: Step, method: Method, url: String, headers: &[(String, String)], body: Bytes) -> Result<Answer, Error> {
        let sent = body.len();
        let request = self.request(method, url, headers, body).await?;
        self.http.send(step, request, sent).await
    }

    /// The bytes of an object, from one GET.
    pub async fn download(&self, url: String, headers: &[(String, String)], range: Range) -> Result<Box<dyn Reader>, Error> {
        let request = self.request(Method::GET, url, headers, Bytes::new()).await?;
        self.http.download(request, range).await
    }

    /// The JSON API address of an object: `ENDPOINT/storage/v1/b/BUCKET/o/OBJECT`.
    pub fn object_url(&self, object: &str) -> String {
        format!("{}/storage/v1/b/{}/o/{}", self.endpoint, self.bucket, uri::encode(object, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_endpoint_host_gets_the_token() {
        let account = Account { email: String::new(), der: Vec::new(), token_uri: String::new() };
        let remote = Remote::new("https://storage.googleapis.com".to_owned(), "b".to_owned(), account).expect("remote");
        assert!(remote.is_endpoint("https://storage.googleapis.com:443/upload/x?id=1"));
        for other in ["http://storage.googleapis.com/x", "https://storage.googleapis.com.evil.example/x", "https://a@storage.googleapis.com/x", "/x"] {
            assert!(!remote.is_endpoint(other), "{other}");
        }
    }
}
