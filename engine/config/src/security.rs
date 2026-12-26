//! `[security]`: headers on every answer.

use v2_core::{StartupError, refuse};
use v2_schema::Type;

use crate::file::Config;
use crate::settings::{TEXT, choice, number, optional};

const YEAR: i64 = 31_536_000;

impl Config {
    /// The headers that the engine adds to every answer. One that a handler
    /// sets is left as it is.
    pub fn security(&mut self) -> Result<Vec<(&'static str, String)>, StartupError> {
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
        ];
        let mut values = self.fields("security", "SecuritySettings", fields)?;
        if !values.flag().unwrap_or(true) {
            return Ok(Vec::new());
        }
        let usual = if self.flavor == "dev" { 0 } else { YEAR };
        let seconds: i64 = values.number().unwrap_or(usual);
        let subdomains = match values.flag() {
            Some(true) => "; includeSubDomains",
            _ => "",
        };
        let mut headers = vec![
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
        Ok(headers)
    }
}
