//! `[security]`: headers on every answer, and the cookie that a foreign website
//! may not write with.

use v2_core::{StartupError, refuse};
use v2_schema::Type;

use crate::file::Config;
use crate::settings::{TEXT, choice, number, optional};

const YEAR: i64 = 31_536_000;

/// `[security]`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecuritySettings {
    /// Added to every answer. One that the answer has is left as it is.
    pub headers: Vec<(&'static str, String)>,
    /// A request that writes with this cookie needs an `Origin` of this server
    /// or of `[cors] origins`.
    pub session_cookie: Option<String>,
}

impl Config {
    /// `[security]`, with the usual headers when the file says nothing.
    pub fn security(&mut self) -> Result<SecuritySettings, StartupError> {
        let policies = [
            "no-referrer",
            "same-origin",
            "strict-origin-when-cross-origin",
        ];
        let fields = vec![
            optional("headers", Type::Bool, "true"),
            // Not set: one year, and none in dev. 0 is off.
            optional("hsts_seconds", number(0, 2 * YEAR), "null"),
            optional("hsts_subdomains", Type::Bool, "false"),
            optional("referrer_policy", choice(policies), "\"no-referrer\""),
            optional("frame_options", choice(["DENY", "SAMEORIGIN"]), "\"DENY\""),
            optional("content_security_policy", TEXT, "null"),
            optional("session_cookie", TEXT, "null"),
        ];
        let mut values = self.fields("security", "SecuritySettings", fields)?;
        let send = values.flag().unwrap_or(true);
        let usual = if self.flavor == "dev" { 0 } else { YEAR };
        let seconds: i64 = values.number().unwrap_or(usual);
        let subdomains = match values.flag() {
            Some(true) => "; includeSubDomains",
            _ => "",
        };
        let mut headers: Vec<(&'static str, String)> = vec![
            ("x-content-type-options", "nosniff".into()),
            (
                "referrer-policy",
                values.text().unwrap_or_else(|| "no-referrer".into()),
            ),
            (
                "x-frame-options",
                values.text().unwrap_or_else(|| "DENY".into()),
            ),
        ];
        if seconds > 0 {
            let value = format!("max-age={seconds}{subdomains}");
            headers.push(("strict-transport-security", value));
        }
        if let Some(policy) = values.text() {
            if !policy.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
                refuse!(
                    "vector.toml [security]: content_security_policy is one line of ASCII text"
                );
            }
            headers.push(("content-security-policy", policy));
        }
        let session_cookie = values.text();
        let token = |name: &str| {
            name.bytes()
                .all(|b| b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?={}".contains(&b))
        };
        if let Some(name) = &session_cookie
            && !token(name)
        {
            refuse!("vector.toml [security]: session_cookie is the name of a cookie, such as __Host-session");
        }
        if !send {
            headers.clear();
        }
        Ok(SecuritySettings {
            headers,
            session_cookie,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::file::Config;

    fn names(text: &str, flavor: &str) -> Vec<&'static str> {
        let mut config = Config::of_text(text, flavor).unwrap();
        let found = config.security().unwrap();
        found.headers.iter().map(|(name, _)| *name).collect()
    }

    #[test]
    fn dev_has_no_hsts_and_release_has_a_year() {
        let usual = ["x-content-type-options", "referrer-policy", "x-frame-options"];
        assert_eq!(names("", "dev"), usual);
        let mut config = Config::of_text("", "release").unwrap();
        let found = config.security().unwrap();
        let hsts = ("strict-transport-security", "max-age=31536000".to_owned());
        assert_eq!(found.headers.last(), Some(&hsts));
        assert_eq!(found.session_cookie, None);
    }

    #[test]
    fn headers_can_be_off_and_the_cookie_stays() {
        let text = "[security]\nheaders = false\nsession_cookie = \"__Host-session\"\n";
        let mut config = Config::of_text(text, "release").unwrap();
        let found = config.security().unwrap();
        assert!(found.headers.is_empty());
        assert_eq!(found.session_cookie.as_deref(), Some("__Host-session"));
        let mut config = Config::of_text("[security]\nsession_cookie = \"a b\"\n", "dev").unwrap();
        assert!(config.security().is_err());
    }
}
