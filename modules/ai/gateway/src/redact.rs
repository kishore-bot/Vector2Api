//! Replaces emails and phone numbers before text leaves the process, and puts them
//! back in the answer. The placeholder is an HMAC of the tenant, the kind and the
//! value, so the same value gives the same placeholder and provider caches stay
//! valid. The key is `redact_key`, never the provider's key.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use hmac::{Hmac, KeyInit, Mac};
use regex::Regex;
use sha2::Sha256;
use v2_sdk::Error;

use crate::error::refused;
use crate::secret::Secret;

/// The most values that one request may hide.
const MAX_MAPPED: usize = 4096;
/// The longest a placeholder can be. A stream holds back at most this much.
const MAX_PLACEHOLDER: usize = 24;
const PLACEHOLDER: &str = r"\[(?:EMAIL|PHONE|TEXT)_(?:[0-9]{1,6}|[0-9a-f]{16})\]";
const EMAIL: &str = r"[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(?:\.[A-Za-z0-9-]{1,63}){1,4}";
/// Digits with one separator between them, and an area code in brackets whole.
const PHONE: &str = r"\+?(?:\([0-9]{1,5}\)[ ./-]?)?[0-9](?:(?:\)[ ./-]?|[ ./-]?\(|[ ./-])?[0-9]){6,14}";

type HmacSha256 = Hmac<Sha256>;

/// The patterns, made once for the process: building one costs more than using it.
struct Patterns {
    /// By what is on: nothing, emails, phone numbers, both.
    hide: [Regex; 4],
    restore: Regex,
}

static PATTERNS: LazyLock<Option<Patterns>> = LazyLock::new(|| {
    let hide = |email: bool, phone: bool| {
        let mut text = format!("({PLACEHOLDER})");
        for (on, part) in [(email, EMAIL), (phone, PHONE)] {
            if on {
                text.push_str(&format!("|({part})"));
            }
        }
        Regex::new(&text).ok()
    };
    Some(Patterns {
        hide: [hide(false, false)?, hide(true, false)?, hide(false, true)?, hide(true, true)?],
        restore: Regex::new(PLACEHOLDER).ok()?,
    })
});

/// The state of one request. Make one per call; do not share it.
pub(crate) struct Redaction {
    pattern: &'static Regex,
    restore_re: &'static Regex,
    key: Vec<u8>,
    tenant: String,
    /// Placeholder to original value, for this request only.
    original: HashMap<String, String>,
}

impl Redaction {
    /// `None` when no kind is on. Otherwise a state for one call of one tenant.
    pub(crate) fn new(email: bool, phone: bool, key: Option<&Secret>, tenant: &str) -> Result<Option<Self>, Error> {
        if !email && !phone {
            return Ok(None);
        }
        let key = key.ok_or_else(|| refused("E_UNAVAILABLE", "redaction needs its key; check redact_key"))?;
        let patterns = PATTERNS.as_ref().ok_or_else(|| refused("E_UNAVAILABLE", "redaction pattern is not valid"))?;
        let pattern = &patterns.hide[usize::from(email) + 2 * usize::from(phone)];
        Ok(Some(Self { pattern, restore_re: &patterns.restore, key: key.expose().as_bytes().to_vec(), tenant: tenant.to_owned(), original: HashMap::new() }))
    }

    /// Replaces every match with its placeholder. A text that already looks like a
    /// placeholder is itself hidden as TEXT, so restoring gives back what was typed.
    /// A match never starts inside an escape such as `\n`: a tool result is often
    /// JSON, and the value must be the address alone, as a tool gets it back.
    pub(crate) fn redact(&mut self, text: &str) -> Result<String, Error> {
        let mut out = String::with_capacity(text.len());
        let (mut last, mut from) = (0, 0);
        let pattern = self.pattern;
        while let Some(captures) = pattern.captures_at(text, from) {
            let Some(found) = captures.get(0) else { break };
            if let Some(end) = escape_end(text.as_bytes(), found.start()) {
                from = end;
                continue;
            }
            let whole = found.as_str();
            let label = if captures.get(1).is_some() {
                "TEXT"
            } else if whole.contains('@') {
                "EMAIL"
            } else {
                "PHONE"
            };
            out.push_str(&text[last..found.start()]);
            out.push_str(&self.placeholder(label, whole)?);
            last = found.end();
            from = last;
        }
        out.push_str(&text[last..]);
        Ok(out)
    }

    /// Puts the originals back, in one pass over the text.
    pub(crate) fn restore(&self, text: &str) -> String {
        match self.restore_re.replace_all(text, |captures: &regex::Captures<'_>| {
            let key = captures.get(0).map_or("", |m| m.as_str());
            self.original.get(key).cloned().unwrap_or_else(|| key.to_owned())
        }) {
            Cow::Borrowed(same) => same.to_owned(),
            Cow::Owned(owned) => owned,
        }
    }

    fn placeholder(&mut self, label: &str, value: &str) -> Result<String, Error> {
        let mut mac = HmacSha256::new_from_slice(&self.key).map_err(|_| refused("E_UNAVAILABLE", "redaction key is not valid"))?;
        mac.update(format!("{}\0{label}\0{value}", self.tenant).as_bytes());
        let digest = mac.finalize().into_bytes();
        let hex: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
        let placeholder = format!("[{label}_{hex}]");
        match self.original.get(&placeholder) {
            Some(known) if known != value => Err(refused("E_VALIDATION", "two values share one placeholder; use a different value")),
            Some(_) => Ok(placeholder),
            None if self.original.len() >= MAX_MAPPED => Err(refused("E_VALIDATION", "too many values to redact in one request")),
            None => {
                self.original.insert(placeholder.clone(), value.to_owned());
                Ok(placeholder)
            }
        }
    }
}

/// Where the escape ends that holds the byte at `at`: `\n`, `\t`, `\r`, `\b`,
/// `\f` or `\uXXXX`. `None`: the byte is in no escape.
fn escape_end(text: &[u8], at: usize) -> Option<usize> {
    let slash = (at.saturating_sub(5)..at).rev().find(|&place| text[place] == b'\\')?;
    // An even run of backslashes is backslashes, and escapes nothing.
    if text[..=slash].iter().rev().take_while(|&&byte| byte == b'\\').count() % 2 == 0 {
        return None;
    }
    let length = match text.get(slash + 1)? {
        b'n' | b't' | b'r' | b'b' | b'f' => 2,
        b'u' if text.get(slash + 2..slash + 6).is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)) => 6,
        _ => return None,
    };
    (slash + length > at).then_some(slash + length)
}

/// Restores placeholders in streamed text. A placeholder cut by a piece border is
/// held back until it completes.
#[derive(Default)]
pub(crate) struct Restorer {
    held: String,
}

impl Restorer {
    pub(crate) fn push(&mut self, redaction: &Redaction, piece: &str) -> String {
        let mut text = std::mem::take(&mut self.held);
        text.push_str(piece);
        if let Some(cut) = text.rfind('[') {
            let tail = &text[cut..];
            if !tail.contains(']') && tail.len() < MAX_PLACEHOLDER {
                self.held = tail.to_owned();
                text.truncate(cut);
            }
        }
        redaction.restore(&text)
    }

    /// The end of the stream: the held tail, restored as it is.
    pub(crate) fn end(&mut self, redaction: &Redaction) -> String {
        let held = std::mem::take(&mut self.held);
        redaction.restore(&held)
    }
}
