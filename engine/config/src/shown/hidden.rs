//! What `vector2 config` never prints: a value whose name says that it is a secret,
//! and a text that carries one, such as an address with a password. No length and
//! no start of it is shown either.

use serde_json::Value as Json;

use crate::redact::{self, REDACTED};

/// Words of a name that make its text a secret.
const WORDS: [&str; 10] =
    ["auth", "authorization", "cookie", "credential", "credentials", "dsn", "keys", "pass", "passwd", "pwd"];
/// The ends of a word that do the same, such as `secretKey` or `access_token`.
const ENDS: [&str; 3] = ["key", "token", "tokens"];
/// A word that holds one of these is a secret, also as a number or a flag. `passw`
/// also finds a misspelled `password`.
const ALWAYS: [&str; 3] = ["passphrase", "passw", "secret"];
/// Settings of the engine with such a word that hold no secret: a length, the path
/// of a file and the name of a cookie.
const OPEN: [&str; 3] = ["limits.once_key", "server.key", "security.session_cookie"];
/// Parts of a text that are followed by a secret.
const INSIDE: [&str; 9] = [
    "password=", "passwd=", "pwd=", "secret=", "token=", "key=", "-----begin", "bearer ", "basic ",
];

fn words(path: &str) -> impl Iterator<Item = String> {
    path.split(['.', '_', '-', ' ']).map(str::to_ascii_lowercase)
}

fn holds_always(word: &str) -> bool {
    word == "pwd" || ALWAYS.iter().any(|part| word.contains(part))
}

fn secret_text_name(path: &str) -> bool {
    words(path).any(|word| {
        holds_always(&word) || WORDS.contains(&word.as_str()) || ENDS.iter().any(|end| word.ends_with(end))
    })
}

/// A number under `keys` or `tokens` is a limit; under `key` or `token` it may be the
/// secret itself.
fn secret_number_name(path: &str) -> bool {
    words(path).any(|word| {
        holds_always(&word) || word == "pass" || word.ends_with("key") || word.ends_with("token")
    })
}

/// A part of an address that no person wrote: long, with digits between letters.
fn looks_random(part: &str) -> bool {
    let count = |kind: fn(&u8) -> bool| part.as_bytes().iter().filter(|byte| kind(byte)).count();
    let digits = count(u8::is_ascii_digit);
    let (upper, lower) = (count(u8::is_ascii_uppercase), count(u8::is_ascii_lowercase));
    let signs = part.len() - digits - upper - lower;
    part.len() >= 16 && digits > 0 && (upper > 0 && lower > 0 || signs == 0 && digits >= 4 && upper + lower > 0)
}

/// `scheme://user:password@host`, `user:password@host`, `...?token=...` and the like.
fn carries_a_secret(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if INSIDE.iter().any(|part| lower.contains(part)) {
        return true;
    }
    if let Some((_, rest)) = text.split_once("://") {
        // Some services put the secret into the path: `https://hooks.host/T0/B0/x7Kq...`.
        return rest.contains('@') || rest.split(['/', '?', '#', '&', '=', ':']).skip(1).any(looks_random);
    }
    text.rsplit_once('@').is_some_and(|(before, _)| before.contains(':'))
}

/// The value as `vector2 config` prints it: JSON, with every secret replaced.
pub(super) fn shown(path: &str, value: &Json) -> String {
    let open = OPEN.contains(&path);
    match value {
        Json::Null => "not set".into(),
        Json::Bool(_) | Json::Number(_) if !open && secret_number_name(path) => REDACTED.into(),
        Json::Bool(_) | Json::Number(_) => value.to_string(),
        Json::String(text) if carries_a_secret(text) => REDACTED.into(),
        Json::String(_) if !open && secret_text_name(path) => REDACTED.into(),
        Json::String(_) => value.to_string(),
        _ if !open && secret_text_name(path) => REDACTED.into(),
        Json::Array(items) => {
            let items: Vec<String> = items.iter().map(|item| shown(path, item)).collect();
            format!("[{}]", items.join(", "))
        }
        Json::Object(fields) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(name, item)| format!("{name} = {}", shown(&format!("{path}.{name}"), item)))
                .collect();
            format!("{{ {} }}", fields.join(", "))
        }
    }
}

/// Registers every secret text of the value, so no error message can carry it.
pub(super) fn register(path: &str, value: &Json) {
    match value {
        Json::String(text) => {
            if carries_a_secret(text) || secret_text_name(path) && !OPEN.contains(&path) {
                redact::hide(text);
            }
        }
        Json::Array(items) => items.iter().for_each(|item| register(path, item)),
        Json::Object(fields) => {
            fields.iter().for_each(|(name, item)| register(&format!("{path}.{name}"), item));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::shown;

    #[test]
    fn a_name_that_says_secret_hides_the_value() {
        for path in [
            "db.password", "db.logs.passwd", "mail.smtp_pwd", "shop.api_key", "shop.apikey", "shop.client_secret",
            "shop.access_token", "db.encryption_key", "db.dsn", "webhooks.x.signing_keys", "s.headers.Authorization",
            "s.passphrase", "s.secretKey", "s.accessKey", "s.privateKey", "s.client_secret_old", "db.passwort", "db.passwrod",
        ] {
            assert_eq!(shown(path, &json!("hunter2hunter2")), "<REDACTED>", "{path}");
        }
        for path in ["db.password", "shop.api_key", "shop.access_token", "shop.apikey", "shop.smtp_pass", "shop.passphrase", "shop.privateKey"] {
            assert_eq!(shown(path, &json!(12345678)), "<REDACTED>", "{path}");
        }
        assert_eq!(shown("shop.secret", &json!(["a-value", "b-value"])), "<REDACTED>");
    }

    #[test]
    fn an_address_with_a_password_is_hidden_under_any_name() {
        for text in [
            "postgres://app:hunter2@db:5432/shop", "redis://:hunter2@cache", "https://tok3n@host/path",
            "app:hunter2@db", "host=db password=hunter2", "https://host/?token=hunter2", "Bearer abc.def",
            "-----BEGIN PRIVATE KEY-----", "https://hooks.host/services/T0AB/B0CD/x7KqPz2LmN8vRt4W",
            "https://api.host/bot123456:AAF-x7KqPz2LmN8vRt4W/send", "https://host/in/9f86d081884c7d659a2feaa0c55ad015",
        ] {
            assert_eq!(shown("shop.address", &json!(text)), "<REDACTED>", "{text}");
        }
    }

    #[test]
    fn inside_lists_and_tables_too() {
        let value = json!([{"host": "a", "password": "hunter2"}, "amqp://u:hunter2@b"]);
        let text = shown("shop.servers", &value);
        assert!(!text.contains("hunter2") && text.contains("host = \"a\""), "{text}");
    }

    #[test]
    fn ordinary_values_and_limits_stay() {
        for (path, value) in [
            ("server.host", json!("127.0.0.1")),
            ("server.key", json!("certs/server.key")),
            ("security.session_cookie", json!("__Host-session")),
            ("limits.once_key", json!(255)),
            ("ai.max_tokens", json!(1000)),
            ("shop.url", json!("https://example.com/a")),
            ("shop.contact", json!("team@example.com")),
            ("shop.keep", json!("all")),
        ] {
            assert_eq!(shown(path, &value), value.to_string(), "{path}");
        }
    }
}
