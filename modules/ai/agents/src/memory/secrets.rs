//! Refuses text that looks like a password, key or token, as 1.0.0 did. Broad on
//! purpose: a false refusal is cheap, a stored secret is not.

/// `password: x`, `api-key=x` and the like.
const NAMES: [&str; 8] = ["password", "passwd", "secret", "apikey", "bearer", "token", "accesstoken", "privatekey"];
const SPLIT: [(&str, &str); 5] =
    [("api", "key"), ("secret", "key"), ("access", "key"), ("signing", "key"), ("private", "key")];

/// The name may be in quotes, as in JSON, also JSON that is itself quoted.
fn assigned(rest: &str) -> bool {
    rest.trim_start_matches(['"', '\'', '\\']).trim_start().starts_with([':', '='])
}

fn named(lower: &str) -> bool {
    let after = |at: usize, name: &str| &lower[at + name.len()..];
    let simple = NAMES.iter().any(|name| lower.match_indices(name).any(|(at, _)| assigned(after(at, name))));
    simple
        || SPLIT.iter().any(|(first, second)| {
            lower.match_indices(first).any(|(at, _)| {
                let rest = after(at, first);
                let rest = rest.strip_prefix(['_', ' ', '-']).unwrap_or(rest);
                rest.strip_prefix(second).is_some_and(assigned)
            })
        })
}

fn run_of(text: &str, fits: impl Fn(char) -> bool) -> usize {
    text.chars().take_while(|one| fits(*one)).count()
}

pub(crate) fn looks_secret(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bearer = lower.match_indices("bearer").any(|(at, word)| {
        let rest = &text[at + word.len()..];
        let after = rest.trim_start();
        // The token may be quoted, also in JSON that is itself quoted.
        let token = after.trim_start_matches(['"', '\'', '\\']);
        after.len() < rest.len() && run_of(token, |one| one.is_ascii_alphanumeric() || "._~+/=-".contains(one)) >= 6
    });
    let sk = text.match_indices("sk-").any(|(at, word)| {
        run_of(&text[at + word.len()..], |one| one.is_ascii_alphanumeric() || one == '_' || one == '-') >= 16
    });
    let aws = text.match_indices("AKIA").any(|(at, word)| {
        run_of(&text[at + word.len()..], |one| one.is_ascii_uppercase() || one.is_ascii_digit()) >= 16
    });
    let pem = text.match_indices("-----BEGIN ").any(|(at, word)| {
        let rest = &text[at + word.len()..];
        let label = run_of(rest, |one| one.is_ascii_uppercase() || one == ' ');
        rest[..label].ends_with("PRIVATE KEY") && rest[label..].starts_with("-----")
    });
    named(&lower) || bearer || sk || aws || pem
}

#[cfg(test)]
mod tests {
    use super::looks_secret;

    #[test]
    fn secrets_are_seen_and_plain_notes_are_not() {
        for secret in [
            "my password: hunter2",
            "API_KEY = abc",
            "access token=1",
            "Private-Key : x",
            r#"{"password": "x"}"#,
            r#"{'api_key' : 'x'}"#,
            r#"{\"access_token\": \"x\"}"#,
            "send Bearer abcdef123",
            r#"send Bearer \"abcdef123\""#,
            "token: abc123",
            "SECRET_KEY=abc",
            "access_key = abc",
            r#"{"signing-key": "x"}"#,
            "sk-abcdefghijklmnop",
            "AKIAABCDEFGHIJKLMNOP",
            "-----BEGIN RSA PRIVATE KEY-----",
        ] {
            assert!(looks_secret(secret), "{secret}");
        }
        for plain in ["likes green tea", "forgot the password yesterday", "a secret santa on friday", "bearer of news", "the \"password\" page", "the token ring", "max_tokens: 5", "a signing key ceremony"] {
            assert!(!looks_secret(plain), "{plain}");
        }
    }
}
