//! The tokens as cookies of a browser, as in 1.0.0.

/// The engine reads this one itself (`[auth] cookie`).
pub(crate) const ACCESS: &str = "__Host-access";
pub(crate) const REFRESH: &str = "__Host-refresh";

fn cookie(name: &str, value: &str, seconds: i64, same_site: &str) -> (&'static str, String) {
    let line = format!("{name}={value}; Path=/; Max-Age={seconds}; HttpOnly; Secure; SameSite={same_site}");
    ("set-cookie", line)
}

pub(crate) fn set(access: &str, access_seconds: i64, refresh: &str, refresh_seconds: i64) -> [(&'static str, String); 2] {
    [cookie(ACCESS, access, access_seconds, "Lax"), cookie(REFRESH, refresh, refresh_seconds, "Strict")]
}

pub(crate) fn clear() -> [(&'static str, String); 2] {
    [cookie(ACCESS, "", 0, "Lax"), cookie(REFRESH, "", 0, "Strict")]
}
