//! `vector2 call` for an app with bound tokens (DPoP, RFC 9449): the key of this
//! developer and a proof for each request. The key is made at the first use.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use v2_dpop::{Claims, ClientKey};

/// The file of the key. Set: every call carries a proof.
pub(super) const KEY: &str = "VECTOR2_DPOP_KEY";

/// Reads the key of `file`, or makes one and keeps it there for this user alone.
pub(super) fn key(file: &Path) -> Result<ClientKey, String> {
    let shown = file.display();
    let broken = || format!("{KEY}: {shown} holds no key of this command. Remove it, or name another file");
    match std::fs::read_to_string(file) {
        Ok(text) => return ClientKey::from_text(&text).ok_or_else(broken),
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(format!("{KEY}: {shown}: {error}")),
        Err(_) => {}
    }
    let key = ClientKey::new().ok_or("the system gives no random numbers")?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(file).and_then(|mut out| out.write_all(key.to_text().as_bytes()));
    written.map_err(|error| format!("{KEY}: cannot write {shown}: {error}"))?;
    Ok(key)
}

/// The proof of one request. `url` is the address as it is sent.
pub(super) fn proof(
    key: &ClientKey,
    method: &str,
    url: &str,
    token: Option<&str>,
    nonce: Option<&str>,
) -> Result<String, String> {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let claims = Claims {
        method,
        url: url.split(['?', '#']).next().unwrap_or(url),
        token: token.map(str::as_bytes),
        nonce,
        now: since.map_or(0, |past| i64::try_from(past.as_secs()).unwrap_or(i64::MAX)),
    };
    key.proof(&claims).ok_or_else(|| "the proof could not be signed".to_owned())
}
