//! The requests and the answers. A program gets JSON in the words of the RFC, a person
//! a page, and a browser that goes back to a client a 303.

use v2_sdk::{Args, Error, Reply, Val};

use crate::pages;
use crate::settings::Secret;

/// The names and values of a query or of a form, in order.
pub(crate) struct Params(Vec<(String, String)>);

/// A name stands there twice.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Twice;

fn decoded(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'+' => out.push(b' '),
            b'%' => {
                let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
                let (high, low) = (digit(bytes.next())?, digit(bytes.next())?);
                out.push((high * 16 + low) as u8);
            }
            _ => out.push(byte),
        }
    }
    String::from_utf8(out).ok().filter(|text| !text.chars().any(char::is_control))
}

/// For a query or a form.
pub(crate) fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(char::from(byte)),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

impl Params {
    /// None: it is not form-encoded text.
    pub(crate) fn read(text: &str) -> Option<Self> {
        let pairs = text.split('&').filter(|part| !part.is_empty()).map(|part| {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            Some((decoded(name)?, decoded(value)?))
        });
        pairs.collect::<Option<Vec<_>>>().map(Self)
    }

    /// The value of a name. One without a value counts as not sent (RFC 6749, 3.1).
    pub(crate) fn one(&self, name: &str) -> Result<Option<&str>, Twice> {
        let mut all = self.all(name);
        let first = all.next();
        if all.next().is_some() { Err(Twice) } else { Ok(first.filter(|value| !value.is_empty())) }
    }

    pub(crate) fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        self.0.iter().filter(move |(have, _)| have == name).map(|(_, value)| value.as_str())
    }

    /// A name that stands there twice, other than `but`.
    pub(crate) fn doubled(&self, but: &str) -> bool {
        self.0.iter().enumerate().any(|(at, (name, _))| name != but && self.0[..at].iter().any(|(have, _)| have == name))
    }
}

/// The person in the browser, as the engine verified it.
#[derive(Clone)]
pub(crate) struct Person {
    pub(crate) tenant: String,
    pub(crate) user: String,
    /// An API key or a program: it allows nothing.
    pub(crate) limited: bool,
    /// When the person signed in. 0: not known.
    pub(crate) signed_in: i64,
}

pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) query: String,
    form: bool,
    /// What follows `Basic` in `Authorization`.
    basic: Option<String>,
    /// The key that the request proved (DPoP).
    pub(crate) proven: Option<String>,
    pub(crate) person: Option<Person>,
    body: Vec<u8>,
}

impl Request {
    /// `[method, path, query, headers, asker, body]`.
    pub(crate) fn read(args: Args<'_>) -> Result<Self, Error> {
        let (mut form, mut basic, mut proven, mut signed_in) = (false, None, None, 0);
        let headers = args.list(3)?;
        for at in 0..headers.len() {
            let pair = headers.list(at)?;
            let value = pair.text(1)?;
            match pair.text(0)? {
                "content-type" => {
                    let kind = value.split(';').next().unwrap_or_default().trim();
                    form = kind.eq_ignore_ascii_case("application/x-www-form-urlencoded");
                }
                "vector-basic" => basic = Some(value.to_owned()),
                "vector-login-time" => signed_in = value.parse().unwrap_or(0),
                "dpop:jkt" => proven = Some(value.to_owned()),
                _ => {}
            }
        }
        let person = match args.is_null(4) {
            true => None,
            false => {
                let cell = args.list(4)?;
                let limited = cell.bool(4).unwrap_or(true);
                Some(Person { tenant: cell.text(1)?.to_owned(), user: cell.text(2)?.to_owned(), limited, signed_in })
            }
        };
        let body = if args.is_null(5) { Vec::new() } else { args.bytes(5)?.to_vec() };
        let text = |at| args.text(at).map(str::to_owned);
        Ok(Self { method: text(0)?, path: text(1)?, query: text(2)?, form, basic, proven, person, body })
    }

    /// The form of the body. None: it is none.
    pub(crate) fn form(&self) -> Option<Params> {
        if !self.form {
            return None;
        }
        Params::read(std::str::from_utf8(&self.body).ok()?)
    }

    /// Id and secret of `Authorization: Basic`, both form-encoded (RFC 6749, 2.3.1).
    /// `Err`: there is such a header, and it cannot be read.
    pub(crate) fn basic(&self) -> Result<Option<(String, String)>, ()> {
        use base64::Engine as _;
        let Some(sent) = &self.basic else { return Ok(None) };
        let text = base64::engine::general_purpose::STANDARD.decode(sent).map_err(drop)?;
        let text = String::from_utf8(text).map_err(drop)?;
        let (id, secret) = text.split_once(':').ok_or(())?;
        Ok(Some((decoded(id).ok_or(())?, decoded(secret).ok_or(())?)))
    }
}

pub(crate) struct Web {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Option<Vec<u8>>,
}

impl Web {
    fn new(status: u16, body: Option<Vec<u8>>) -> Self {
        Self { status, headers: vec![("cache-control", "no-store".into()), ("pragma", "no-cache".into())], body }
    }

    pub(crate) fn json(status: u16, value: &serde_json::Value) -> Self {
        let mut web = Self::new(status, Some(value.to_string().into_bytes()));
        web.headers.push(("content-type", "application/json".into()));
        web
    }

    pub(crate) fn empty(status: u16) -> Self {
        Self::new(status, None)
    }

    /// 303: the browser asks the new address with GET, and sends no form on.
    pub(crate) fn go(url: String) -> Self {
        let mut web = Self::new(303, None);
        web.headers.push(("location", url));
        web.headers.push(("referrer-policy", "no-referrer".into()));
        web
    }

    /// A page for the person. Nothing from elsewhere, no script, in no frame. Without
    /// `form-action`: some browsers would hold the way back to the client for a break.
    pub(crate) fn page(status: u16, page: String) -> Self {
        let mut web = Self::new(status, Some(page.into_bytes()));
        web.headers.extend([
            ("content-type", "text/html; charset=utf-8".to_owned()),
            (
                "content-security-policy",
                format!("default-src 'none'; style-src '{}'; base-uri 'none'; frame-ancestors 'none'", pages::style_hash()),
            ),
            ("x-frame-options", "DENY".to_owned()),
            // Not `no-referrer`: the form would come with `Origin: null`.
            ("referrer-policy", "same-origin".to_owned()),
        ]);
        web
    }

    fn with(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }

    pub(crate) fn into_reply(self) -> Reply {
        let headers = self.headers.into_iter().map(|(name, value)| Val::list([Val::from(name), Val::from(value)]));
        Reply::Value(Val::list([Val::Int(self.status.into()), Val::list(headers), self.body.map_or(Val::Null, Val::Bytes)]))
    }
}

/// What a program is told, in the words of RFC 6749 section 5.2 and RFC 8628 section 3.5.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refusal(pub(crate) &'static str, pub(crate) &'static str);

impl Refusal {
    pub(crate) fn into_web(self) -> Web {
        let Self(error, text) = self;
        let body = serde_json::json!({ "error": error, "error_description": text });
        match error {
            "invalid_client" => Web::json(401, &body).with("www-authenticate", "Basic realm=\"oauth\""),
            "temporarily_unavailable" => Web::json(503, &body),
            _ => Web::json(400, &body),
        }
    }
}

/// Compares a secret without telling where it differs.
pub(crate) fn fits(secret: &Secret, given: &str) -> bool {
    crate::rules::same(&crate::rules::hash(secret.expose()), &crate::rules::hash(given))
}
