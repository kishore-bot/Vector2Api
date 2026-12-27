//! The docs page: one file of this module, with a policy that lets only its own
//! script and style run, and lets it read only from the app.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

pub(crate) const HTML: &str = include_str!("../page/docs.html");

/// The text between `<tag>` and `</tag>`, which the browser hashes as it is.
fn inside<'a>(html: &'a str, tag: &str) -> &'a str {
    let after = html.split_once(&format!("<{tag}>")).map_or("", |(_, rest)| rest);
    after.split_once(&format!("</{tag}>")).map_or("", |(text, _)| text)
}

fn hash(text: &str) -> String {
    // A browser reads line ends as `\n` before it hashes.
    format!("'sha256-{}'", STANDARD.encode(Sha256::digest(text.replace("\r\n", "\n").as_bytes())))
}

pub(crate) fn policy() -> String {
    format!(
        "default-src 'none'; script-src {}; style-src {}; connect-src 'self'; base-uri 'none'; \
         form-action 'none'; frame-ancestors 'none'",
        hash(inside(HTML, "script")),
        hash(inside(HTML, "style")),
    )
}
