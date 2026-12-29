//! How each sender signs. Every signature is HMAC-SHA256 over the raw bytes, and
//! is compared in constant time with both secrets.

use aws_lc_rs::{constant_time, hmac};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value};

/// Signatures of one header that are compared.
const MOST_SIGNATURES: usize = 8;
/// The longest event id of a sender, and the longest kind that is kept.
const MOST_ID: usize = 512;
const MOST_KIND: usize = 200;

#[derive(Clone, Copy)]
pub(crate) enum Encoding {
    Hex,
    Base64,
}

/// A sender of the app's own (`class Acme(Hmac)`). It only declares.
#[derive(Clone)]
pub(crate) struct Own {
    pub(crate) signature_header: String,
    /// "" when the sender signs no time.
    pub(crate) timestamp_header: String,
    pub(crate) prefix: String,
    pub(crate) encoding: Encoding,
    pub(crate) id_field: String,
    pub(crate) kind_field: String,
}

#[derive(Clone)]
pub(crate) enum Scheme {
    Stripe,
    GitHub,
    /// Standard Webhooks with one secret of the app.
    Standard,
    /// Standard Webhooks with the secret of a row of each tenant.
    Stored,
    Hmac(Own),
}

/// One secret. No `Debug`, so that it cannot reach a log.
pub(crate) struct Key {
    bytes: Vec<u8>,
    real: bool,
}

impl Key {
    pub(crate) fn of(bytes: Vec<u8>) -> Self {
        Self { bytes, real: true }
    }

    /// Stands where there is no secret, so that the work is the same. It is
    /// known to everybody, so a signature made with it never counts.
    pub(crate) fn none() -> Self {
        Self { bytes: vec![0; 32], real: false }
    }
}

/// The new secret and the one before.
pub(crate) type Keys = [Key; 2];

/// The headers of a call. One that came twice counts as not given.
#[derive(Default)]
pub(crate) struct Headers(Vec<(String, Option<String>)>);

impl Headers {
    pub(crate) fn add(&mut self, name: &str, value: &str) {
        match self.0.iter_mut().find(|(known, _)| known == name) {
            Some((_, slot)) => *slot = None,
            None => self.0.push((name.to_owned(), Some(value.to_owned()))),
        }
    }

    fn get(&self, name: &str) -> &str {
        let found = self.0.iter().find(|(known, _)| known == name);
        found.and_then(|(_, value)| value.as_deref()).unwrap_or("")
    }
}

impl Scheme {
    /// The headers that the route of this sender is given.
    pub(crate) fn headers(&self) -> Vec<&str> {
        match self {
            Self::Stripe => vec!["stripe-signature"],
            Self::GitHub => vec!["x-hub-signature-256", "x-github-delivery", "x-github-event"],
            Self::Standard | Self::Stored => vec!["webhook-id", "webhook-timestamp", "webhook-signature"],
            Self::Hmac(own) => [own.signature_header.as_str(), own.timestamp_header.as_str()]
                .into_iter()
                .filter(|name| !name.is_empty())
                .collect(),
        }
    }

    /// False: the signature does not cover the event id, so the body is
    /// remembered too.
    pub(crate) fn signs_id(&self) -> bool {
        !matches!(self, Self::GitHub)
    }

    /// Whether the signature over the raw body is right, and not too old.
    pub(crate) fn verify(&self, keys: &Keys, headers: &Headers, body: &[u8], now: i64, tolerance: i64) -> bool {
        let fresh = |stamp: &str| recent(stamp, now, tolerance);
        match self {
            Self::Stripe => {
                let pairs = || headers.get("stripe-signature").split(',').filter_map(|part| part.split_once('='));
                let stamp = pairs().find(|(name, _)| *name == "t").map_or("", |(_, value)| value);
                let given = pairs().filter(|(name, _)| *name == "v1").filter_map(|(_, value)| unhex(value));
                let good = signed(keys, &[stamp.as_bytes(), b".", body], &first(given));
                good && fresh(stamp)
            }
            Self::GitHub => {
                let given = headers.get("x-hub-signature-256").strip_prefix("sha256=").and_then(unhex);
                signed(keys, &[body], &first(given.into_iter()))
            }
            Self::Standard | Self::Stored => {
                let (id, stamp) = (headers.get("webhook-id"), headers.get("webhook-timestamp"));
                let given = headers.get("webhook-signature").split(' ');
                let given = given.filter_map(|part| STANDARD.decode(part.strip_prefix("v1,")?).ok());
                let good = signed(keys, &[id.as_bytes(), b".", stamp.as_bytes(), b".", body], &first(given));
                good && fresh(stamp) && !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic())
            }
            Self::Hmac(own) => {
                let value = headers.get(&own.signature_header).strip_prefix(own.prefix.as_str());
                let given = value.and_then(|text| match own.encoding {
                    Encoding::Hex => unhex(text),
                    Encoding::Base64 => STANDARD.decode(text).ok(),
                });
                let given = first(given.into_iter());
                if own.timestamp_header.is_empty() {
                    return signed(keys, &[body], &given);
                }
                let stamp = headers.get(&own.timestamp_header);
                signed(keys, &[stamp.as_bytes(), b".", body], &given) && fresh(stamp)
            }
        }
    }

    /// The id and the kind of the event, read after the signature. None: the
    /// call has no id.
    pub(crate) fn event(&self, headers: &Headers, data: &Map<String, Value>) -> Option<(String, String)> {
        let field = |name: &str| data.get(name).and_then(Value::as_str).unwrap_or("");
        let (id, kind) = match self {
            Self::Stripe => (field("id"), field("type")),
            Self::GitHub => (headers.get("x-github-delivery"), headers.get("x-github-event")),
            Self::Standard | Self::Stored => (headers.get("webhook-id"), field("type")),
            Self::Hmac(own) => (field(&own.id_field), field(&own.kind_field)),
        };
        let good = !id.is_empty() && id.len() <= MOST_ID && !id.contains('\0');
        good.then(|| (id.to_owned(), kind.chars().filter(|c| *c != '\0').take(MOST_KIND).collect()))
    }
}

fn first(given: impl Iterator<Item = Vec<u8>>) -> Vec<Vec<u8>> {
    given.take(MOST_SIGNATURES).collect()
}

/// Every key is used, and only a real one can say yes.
fn signed(keys: &Keys, message: &[&[u8]], given: &[Vec<u8>]) -> bool {
    let mut good = false;
    for key in keys {
        let mut context = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, &key.bytes));
        for part in message {
            context.update(part);
        }
        let wanted = context.sign();
        for one in given {
            let same = constant_time::verify_slices_are_equal(one, wanted.as_ref()).is_ok();
            good |= same & key.real;
        }
    }
    good
}

fn recent(stamp: &str, now: i64, tolerance: i64) -> bool {
    let digits = (1..=12).contains(&stamp.len()) && stamp.bytes().all(|b| b.is_ascii_digit());
    digits && stamp.parse::<i64>().is_ok_and(|at| now.saturating_sub(at).saturating_abs() <= tolerance)
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| char::from(b).to_digit(16).map(|value| value as u8);
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) || bytes.len() > 128 {
        return None;
    }
    bytes.as_chunks::<2>().0.iter().map(|[high, low]| Some(digit(*high)? << 4 | digit(*low)?)).collect()
}
