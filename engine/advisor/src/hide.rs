//! Secrets that stand in a text, taken out before it is sent: private keys, passwords
//! in addresses, what stands behind a secret name (`named.rs`) and long random words.
//! Every search goes forward or a few steps far, so a large text stays fast. When
//! unsure, hidden.

use crate::named::named;

/// For a whole value, and inside a string or an address.
pub(crate) const VALUE: &str = "\"<HIDDEN>\"";
pub(crate) const INNER: &str = "<HIDDEN>";

/// `code`: the text is Python, where a name without quotes holds no value.
pub(crate) fn hide(text: &str, code: bool) -> String {
    let text = addresses(&key_blocks(text));
    random_words(&named(&text, code))
}

fn key_blocks(text: &str) -> String {
    let (mut out, mut from, mut at) = (String::new(), 0, 0);
    while let Some(begin) = text[at..].find("-----BEGIN ").map(|found| at + found) {
        at = begin + 11;
        let head = &text.as_bytes()[at..text.len().min(at + 60)];
        if !head.windows(11).any(|part| part == b"PRIVATE KEY") {
            continue;
        }
        let end = text[at..].find("-----END").map(|found| at + found + 8);
        let end = end.and_then(|end| text[end..].find("-----").map(|found| end + found + 5));
        at = end.unwrap_or(text.len());
        out.push_str(&text[from..begin]);
        replace(&mut out, INNER, &text[begin..at]);
        from = at;
    }
    out.push_str(&text[from..]);
    out
}

/// The password of `scheme://user:password@host`.
fn addresses(text: &str) -> String {
    let (mut out, mut from, mut at) = (String::new(), 0, 0);
    while let Some(start) = text[at..].find("://").map(|found| at + found + 3) {
        // Never further than the next address, so that no part is read twice.
        let rest = &text[start..];
        let rest = &rest[..rest.find("://").unwrap_or(rest.len())];
        let end = rest.find(|c: char| c.is_whitespace() || "\"'`".contains(c)).unwrap_or(rest.len());
        let run = &rest[..end];
        at = start + run.len();
        let Some(host) = run.rfind('@') else { continue };
        let Some(colon) = run[..host].find(':') else { continue };
        let password = &run[colon + 1..host];
        // `localhost:8000/users/@me`: a port and a path.
        let digits = password.len() - password.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let port = digits > 0 && password[digits..].starts_with(['/', '?', '#']);
        if password.is_empty() || port || run[..colon].contains(['/', '?', '#']) {
            continue;
        }
        out.push_str(&text[from..start + colon + 1]);
        out.push_str(INNER);
        from = start + host;
    }
    out.push_str(&text[from..]);
    out
}

/// The replacement, and as many new lines as what it replaces had.
pub(crate) fn replace(out: &mut String, with: &str, what: &str) {
    out.push_str(with);
    out.extend(what.matches('\n'));
}

fn random_words(text: &str) -> String {
    let part = |c: char| c.is_ascii_alphanumeric() || "-_+".contains(c);
    let random = |word: &str| {
        let (mut digits, mut upper, mut lower, mut signs) = (0, 0, 0, 0);
        for byte in word.bytes() {
            match byte {
                b'0'..=b'9' => digits += 1,
                b'A'..=b'Z' => upper += 1,
                b'a'..=b'z' => lower += 1,
                _ => signs += 1,
            }
        }
        // A key in hex or base32 has letters of one kind only. Names of that
        // length have signs between their words, or hardly a digit.
        let mixed = digits > 0 && upper > 0 && lower > 0;
        let one_kind = signs == 0 && digits >= 4 && upper + lower >= 1;
        word.len() >= 24 && (mixed || one_kind)
    };
    let mut out = String::with_capacity(text.len());
    for piece in text.split_inclusive(|c: char| !part(c)) {
        let word = piece.trim_end_matches(|c: char| !part(c));
        if random(word) {
            out.push_str(INNER);
            out.push_str(&piece[word.len()..]);
        } else {
            out.push_str(piece);
        }
    }
    out
}

/// The byte at `at`; 0 behind the end.
pub(crate) fn at_of(text: &str, at: usize) -> u8 {
    text.as_bytes().get(at).copied().unwrap_or(0)
}

/// Parts of a name, lower case and with `_` for `-`, that make it a secret. `passw`
/// also finds a misspelled `password`.
const NAMES: [&str; 25] = [
    "passw", "pwd", "passphrase", "passcode", "session_id", "sessionid", "jwt", "secret", "token", "api_key", "apikey",
    "private_key", "privatekey", "credential", "access_key", "accesskey", "secretkey",
    "signing_key", "signingkey", "encryption_key", "encryptionkey", "authorization", "bearer",
    "cookie", "dsn",
];
/// Words behind a name that are no value of a secret.
pub(crate) const NO_VALUE: [&str; 15] = [
    "None", "True", "False", "true", "false", "null", "str", "bytes", "int", "bool", "Secret",
    "SecretStr", "Token", "Optional", "String",
];
pub(crate) fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// A call that takes secrets and nothing else, by its name in lower case.
pub(crate) fn holds_secrets(call: &str) -> bool {
    matches!(call, "secret" | "secretstr" | "httpbasicauth" | "httpdigestauth" | "basicauth")
}

pub(crate) fn secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase().replace('-', "_");
    // `auth=("name", "password")`; `author` and `authorize` are no secrets.
    name.ends_with("_pass") || name == "auth" || holds_secrets(&name) || NAMES.iter().any(|part| name.contains(part))
}

/// Behind the bracket that closes the one at `at`, on the same line and near.
pub(crate) fn closed(text: &str, at: usize, near: usize) -> Option<usize> {
    if !matches!(at_of(text, at), b'(' | b'[') {
        return None;
    }
    let mut depth = 0usize;
    for next in at..at + near {
        match at_of(text, next) {
            b'(' | b'[' => depth += 1,
            b')' | b']' if depth == 1 => return Some(next + 1),
            b')' | b']' => depth -= 1,
            0 | b'\n' => return None,
            _ => {}
        }
    }
    None
}

/// A string that starts at `at`: where its content starts and where it ends.
pub(crate) fn literal(text: &str, at: usize) -> Option<(usize, usize)> {
    let mut open = at;
    while open - at < 2 && b"rbfuRBFU".contains(&at_of(text, open)) {
        open += 1;
    }
    let escaped = at_of(text, open) == b'\\';
    open += usize::from(escaped);
    let quote = at_of(text, open);
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let long = !escaped && at_of(text, open + 1) == quote && at_of(text, open + 2) == quote;
    let open = open + if long { 3 } else { 1 };
    let mut end = open;
    while end < text.len() {
        let byte = at_of(text, end);
        if escaped && byte == b'\\' && at_of(text, end + 1) == quote {
            return Some((open, end + 2));
        }
        if !long && byte == b'\n' {
            return Some((open, end));
        }
        if byte == quote && (!long || at_of(text, end + 1) == quote && at_of(text, end + 2) == quote) {
            return Some((open, end + if long { 3 } else { 1 }));
        }
        end += if byte == b'\\' && at_of(text, end + 1) != b'\n' { 2 } else { 1 };
    }
    Some((open, text.len()))
}

#[cfg(test)]
mod tests {
    use super::hide;

    #[test]
    fn a_random_word_is_hidden_under_any_name() {
        for secret in [
            "x7KqPz2LmN8vRt4WcY6sBd3F",                                         // mixed
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08", // hex
            "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP",                                 // base32
        ] {
            let text = hide(&format!("shelf = \"{secret}\"\n"), true);
            assert!(!text.contains(secret), "{text}");
        }
    }

    #[test]
    fn a_misspelled_password_is_hidden_too() {
        for name in ["password", "passwort", "db_passwrod"] {
            let text = hide(&format!("{name} = \"hunter2\"\n"), true);
            assert!(!text.contains("hunter2"), "{text}");
        }
    }

    #[test]
    fn names_and_plain_words_stay() {
        let text = "def test_the_second_step_of_2027_is_shown(self): MAX_CONNECTIONS_PER_HOST_2 = 1\n\
                    id = '550e8400-e29b-41d4-a716-446655440000'; internationalizationsupport2()\n";
        assert_eq!(hide(text, true), text);
    }
}
