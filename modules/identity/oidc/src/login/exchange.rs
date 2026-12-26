//! The call of the token endpoint: the code and the PKCE verifier for an ID token.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use v2_client::Request;
use v2_identity::{strict_object, unix_now};
use zeroize::Zeroizing;

use super::form::{encode, join};
use super::{Login, Secret};

const MAX_ANSWER: usize = 64 * 1024;
const ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// The request. The error is a fixed text for the log.
pub(crate) fn request(login: &Login, endpoint: &str, code: &str, verifier: &str) -> Result<Request, &'static str> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", login.redirect_uri.as_str()),
        ("code_verifier", verifier),
    ];
    let assertion;
    let mut basic = None;
    match &login.secret {
        // RFC 6749 section 2.3.1: id and secret are form-encoded before base64.
        Secret::Basic(secret) => {
            let pair = Zeroizing::new(format!("{}:{}", encode(&login.client_id), encode(secret)));
            basic = Some(Zeroizing::new(format!("Basic {}", STANDARD.encode(pair.as_bytes()))));
        }
        Secret::Key(signer) => {
            assertion = Zeroizing::new(signer.assertion(&login.client_id, endpoint, unix_now()).map_err(|why| why.0)?);
            form.push(("client_id", login.client_id.as_str()));
            form.push(("client_assertion_type", ASSERTION_TYPE));
            form.push(("client_assertion", assertion.as_str()));
        }
    }
    let bad = "the request for the token could not be made";
    let mut request = Request::post(endpoint)
        .header("content-type", "application/x-www-form-urlencoded")
        .and_then(|request| request.header("accept", "application/json"))
        .map_err(|_| bad)?
        .body(join(&form).into_bytes());
    if let Some(basic) = basic {
        request = request.header("authorization", &basic).map_err(|_| bad)?;
    }
    Ok(request)
}

/// The ID token for a code. Not yet verified.
pub(crate) async fn id_token(login: &Login, endpoint: &str, code: &str, verifier: &str) -> Result<Zeroizing<String>, &'static str> {
    let request = request(login, endpoint, code, verifier)?;
    let mut response = login.client.send(request).await.map_err(|_| "the token endpoint cannot be reached")?;
    if response.status() != 200 {
        return Err("the token endpoint refused the code. Check client_id, the secret and redirect_uri");
    }
    let body = Zeroizing::new(
        response.body().read_all(MAX_ANSWER).await.map_err(|_| "the answer of the token endpoint broke off")?,
    );
    strict_object(&body)
        .and_then(|answer| answer.get("id_token").and_then(|token| token.as_str()).map(str::to_owned))
        .map(Zeroizing::new)
        .ok_or("the token endpoint gave no id_token. Keep openid in scopes")
}
