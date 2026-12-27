//! Settings that only make sense together.

use v2_sdk::Error;

use super::Config;
use super::parse::refuse;
use crate::rules::{origin, permission, tenant};

impl Config {
    pub(super) fn check_together(&self) -> Result<(), Error> {
        if let Some(bad) = self.origins.iter().find(|o| !origin::valid(o)) {
            return Err(refuse(format!("[login] origins: {bad:?} is not like https://shop.example.com")));
        }
        if self.cookie && self.origins.is_empty() {
            return Err(refuse(
                "[login] cookie = true needs origins, such as origins = [\"https://shop.example.com\"]",
            ));
        }
        // A client refreshes when its access token ends, so a shorter idle time would
        // log out everybody who is using the app.
        if self.idle.is_some_and(|idle| idle <= self.access || idle > self.refresh) {
            return Err(refuse("[login] idle must be longer than access and at most refresh, such as idle = \"7d\""));
        }
        if !self.passkeys.is_empty()
            && (self.origins.is_empty() || !self.origins.iter().all(|o| origin::belongs_to(o, &self.passkeys)))
        {
            return Err(refuse(
                "[login] passkeys needs origins of that host, such as origins = [\"https://shop.example.com\"]",
            ));
        }
        if self.sign_up && self.tenant.is_none() {
            return Err(refuse("[login] sign_up = true needs the tenant of new users, such as tenant = \"acme\""));
        }
        if self.tenant.as_deref().is_some_and(|name| !tenant::valid(name)) {
            return Err(refuse("[login] tenant has 1 to 256 bytes and no control characters"));
        }
        if self.permissions.len() > permission::MOST || !self.permissions.iter().all(|p| permission::valid(p)) {
            return Err(refuse("[login] permissions: at most 64 names without spaces"));
        }
        if self.confirm_mail && self.confirm_url.is_none() {
            return Err(refuse("[login] confirm_mail = true needs confirm_url, the page that gets the code"));
        }
        // A code that is lost or mistyped must not block the address for good.
        if self.confirm_mail && self.reset_url.is_none() {
            return Err(refuse("[login] confirm_mail = true needs reset_url too, so a lost code can be replaced"));
        }
        for (key, url) in [("reset_url", &self.reset_url), ("confirm_url", &self.confirm_url)] {
            let bad = |url: &String| !url.starts_with("https://") || url.contains(['#', ' ', '\r', '\n']);
            if url.as_ref().is_some_and(bad) {
                return Err(refuse(format!("[login] {key} must start with https:// and have no # or space")));
            }
        }
        if let Some(issuer) = &self.issuer {
            issuer_address(issuer, self.flavor == "dev")?;
        }
        if self.name.len() > 64 || self.name.chars().any(char::is_control) {
            return Err(refuse("[login] name has at most 64 characters"));
        }
        Ok(())
    }
}

/// The issuer is the address that others fetch `/.well-known/...` from, and the
/// `iss` of every token, so it is exactly a scheme, a host and maybe a port.
fn issuer_address(issuer: &str, dev: bool) -> Result<(), Error> {
    let bare = issuer.split_once("://").is_some_and(|(_, rest)| !rest.contains(['/', '?', '\\']));
    if !bare || v2_identity::checked_url(issuer, dev).is_err() {
        return Err(refuse(
            "[login] issuer is the public address of this server, such as https://login.example.com, with no path, \
             query or final /. Plain http works only to localhost in dev",
        ));
    }
    Ok(())
}
