//! A bearer token. It is never printed, and it is taken out of every text that
//! is shown.

use std::fmt;

#[derive(Clone)]
pub struct Token(String);

impl Token {
    pub fn new(text: String) -> Option<Self> {
        let plain = !text.is_empty() && !text.contains(['\0', '\n', '\r']);
        plain.then_some(Self(text))
    }

    /// Only for the environment of the `call` child.
    pub fn secret(&self) -> &str {
        &self.0
    }

    pub fn hide(&self, text: &str) -> String {
        text.replace(&self.0, "[token]")
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str("Token(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::Token;

    #[test]
    fn a_token_is_never_printed() {
        let token = Token::new("s3cret".into()).expect("token");
        assert!(!format!("{token:?}").contains("s3cret"));
        assert_eq!(token.hide("got s3cret back"), "got [token] back");
        assert!(Token::new(String::new()).is_none());
        assert!(Token::new("a\nb".into()).is_none());
    }
}
