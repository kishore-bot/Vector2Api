//! The docs page: the files of `page/` put into one, with a policy that lets only
//! its own script and style run, and lets it read only from the app.

use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

/// One script of three files: a page with a hash cannot load a second one.
const SCRIPT: &str = concat!(
    include_str!("../page/docs.js"),
    include_str!("../page/signin.js"),
    include_str!("../page/try.js"),
);

static HTML: LazyLock<String> = LazyLock::new(|| {
    include_str!("../page/docs.html")
        .replacen("/*css*/", include_str!("../page/docs.css"), 1)
        .replacen("//js", SCRIPT, 1)
});

/// The page, made at the first ask.
pub(crate) fn html() -> &'static str {
    &HTML
}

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
        hash(inside(html(), "script")),
        hash(inside(html(), "style")),
    )
}
