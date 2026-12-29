//! DPoP (RFC 9449) at the door: whether the token of a request, the way it was
//! sent and its proof fit together. It runs before anything else of a route.
//!
//! - A token with `cnf.jkt` is taken only as `Authorization: DPoP` with a proof
//!   of that key (sections 7.1 and 7.2), also on a route that asks for no caller.
//! - A token without it is never taken with the scheme `DPoP`.
//! - A request for tokens (a module route with `dpop = true`) may bring a proof;
//!   the module then binds what it gives to that key (section 5).

use http::header::WWW_AUTHENTICATE;
use http::{HeaderName, HeaderValue, StatusCode};
use v2_core::error::refusal;
use v2_core::{Error, Response};
use v2_dpop::{Address, Class, Expect, Fault, NonceKey, Replay, Seen, check};
use v2_security::Binding;

use crate::request::Head;

const PROOF: &str = "dpop";
const NONCE: HeaderName = HeaderName::from_static("dpop-nonce");

/// What the app checks proofs with.
pub struct Dpop {
    origins: Option<Vec<String>>,
    nonce: Option<NonceKey>,
    replay: Replay,
}

/// How a token came.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    Bearer,
    Dpop,
    Cookie,
}

/// Why a proof is not taken.
enum No {
    Fault(Fault),
    Words(&'static str),
    Full,
}

impl Dpop {
    /// `origins`: the public addresses of the server in normal form
    /// ([`v2_dpop::normal_origin`]), where clients send their requests; `None`, for
    /// dev only: any address of this computer. A nonce key makes every proof hold a
    /// nonce of this server (section 8).
    pub fn new(origins: Option<Vec<String>>, nonce: Option<NonceKey>, replay: Replay) -> Self {
        Self { origins, nonce, replay }
    }

    fn take(
        &self,
        head: &Head<'_>,
        token: Option<&[u8]>,
        bound: Option<&str>,
        now: i64,
    ) -> Result<Box<str>, No> {
        let mut proofs = head.headers.get_all(PROOF).iter();
        let (Some(proof), None) = (proofs.next(), proofs.next()) else {
            return Err(No::Words("send exactly one DPoP header with a proof"));
        };
        let expect = Expect {
            method: head.method.as_str(),
            address: self.origins.as_deref().map_or(Address::ThisComputer, Address::Public),
            path: head.path,
            token,
            bound,
            now,
            nonce: self.nonce.as_ref(),
        };
        let accepted = check(proof.as_bytes(), &expect).map_err(No::Fault)?;
        // Last: a proof that fails a check is never remembered.
        let class = if token.is_some() { Class::Caller } else { Class::Asking };
        match self.replay.once(class, &accepted.once, accepted.until, now) {
            Ok(()) => Ok(accepted.jkt.into()),
            Err(Seen::Before) => Err(No::Words("this proof was used before: make a new one for every request")),
            Err(Seen::Full) => Err(No::Full),
        }
    }

    fn nonce_of(&self, response: Response, now: i64) -> Response {
        match self.nonce.as_ref().and_then(|key| HeaderValue::from_str(&key.make(now)).ok()) {
            Some(value) => response.header(NONCE, value),
            None => response,
        }
    }

    /// The 401 of a protected route (section 7.1).
    fn unauthorized(&self, code: &str, words: &str, now: i64) -> Response {
        let response = plain_401(code, words);
        match code {
            "use_dpop_nonce" => self.nonce_of(response, now),
            _ => response,
        }
    }

    /// The token of a request that was verified: may it be used like this? Gives the
    /// thumbprint of the key that was proven. `opened`: a session that checks its
    /// caller again; its proof was checked when it opened.
    pub(crate) fn bound(
        dpop: Option<&Self>,
        head: &Head<'_>,
        token: &[u8],
        scheme: Scheme,
        binding: &Binding,
        now: i64,
        opened: bool,
    ) -> Result<Option<Box<str>>, Response> {
        match binding {
            Binding::Free if scheme == Scheme::Dpop => {
                Err(plain_401("invalid_token", "this token is not bound to a key: send it as Bearer"))
            }
            Binding::CookieOnly if scheme != Scheme::Cookie => Err(plain_401(
                "invalid_token",
                "this app takes only tokens that are bound to a key: log in with a DPoP proof",
            )),
            Binding::Free | Binding::CookieOnly => Ok(None),
            Binding::Key(jkt) => {
                let Some(dpop) = dpop.filter(|_| scheme == Scheme::Dpop) else {
                    return Err(plain_401(
                        "invalid_token",
                        "this token is bound to a key: send it as Authorization: DPoP with a proof",
                    ));
                };
                if opened {
                    return Ok(Some(jkt.clone()));
                }
                dpop.take(head, Some(token), Some(jkt), now).map(Some).map_err(|no| match no {
                    No::Fault(fault) => dpop.unauthorized(fault.code(), fault.words(), now),
                    No::Words(words) => dpop.unauthorized("invalid_dpop_proof", words, now),
                    No::Full => Error::Busy.into(),
                })
            }
        }
    }

    /// The proof of a request that asks for tokens, when it has one. Its refusal
    /// is the answer of a token endpoint (sections 5 and 8).
    pub(crate) fn asking(&self, head: &Head<'_>, now: i64) -> Result<Option<Box<str>>, Response> {
        if !head.headers.contains_key(PROOF) {
            return Ok(None);
        }
        self.take(head, None, None, now).map(Some).map_err(|no| match no {
            No::Fault(fault @ Fault::Nonce) => self.nonce_of(bad_request(fault.code(), fault.words()), now),
            No::Fault(fault) => bad_request("invalid_dpop_proof", fault.words()),
            No::Words(words) => bad_request("invalid_dpop_proof", words),
            No::Full => Error::Busy.into(),
        })
    }

    /// A challenge that was written for `Bearer`, for a request that sent its
    /// token as `DPoP` (RFC 9449, section 7.1).
    pub(crate) fn asks_again(mut response: Response) -> Response {
        for (name, value) in &mut response.headers {
            if *name != WWW_AUTHENTICATE {
                continue;
            }
            let rest = value.to_str().ok().and_then(|text| text.strip_prefix("Bearer "));
            let other = rest.and_then(|rest| HeaderValue::from_str(&format!("DPoP {rest}, algs=\"ES256\"")).ok());
            if let Some(other) = other {
                *value = other;
            }
        }
        response
    }

    /// The 401 of a request without a usable token also names this scheme.
    pub(crate) fn also_offered(mut response: Response) -> Response {
        for (name, value) in &mut response.headers {
            if *name == WWW_AUTHENTICATE && value.as_bytes() == b"Bearer" {
                *value = HeaderValue::from_static("Bearer, DPoP algs=\"ES256\"");
            }
        }
        response
    }
}

fn plain_401(code: &str, words: &str) -> Response {
    let challenge = format!("DPoP error=\"{code}\", error_description=\"{words}\", algs=\"ES256\"");
    let mut response = refusal(Error::UnknownCaller, &format!("{code}: {words}"));
    response.headers.retain(|(name, _)| *name != WWW_AUTHENTICATE);
    match HeaderValue::from_str(&challenge) {
        Ok(value) => response.header(WWW_AUTHENTICATE, value),
        Err(_) => response,
    }
}

fn bad_request(code: &str, words: &str) -> Response {
    let body = format!(r#"{{"error":"{code}","error_description":"{words}"}}"#);
    let mut response = Response::json(body.into_bytes());
    response.status = StatusCode::BAD_REQUEST;
    response
}
