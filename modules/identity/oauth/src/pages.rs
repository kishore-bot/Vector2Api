//! The pages that a person sees. Every text that comes from elsewhere is escaped.

use std::sync::LazyLock;

use aws_lc_rs::digest;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

const STYLE: &str = "\
:root{color-scheme:light dark;--back:#f4f5f7;--card:#fff;--text:#1d1f24;--soft:#5b606b;--line:#dfe2e8;--main:#1f6feb;--on:#fff}\
@media(prefers-color-scheme:dark){:root{--back:#1b1d22;--card:#25282f;--text:#eef0f4;--soft:#a8aebb;--line:#3a3f49;--main:#6ea8ff;--on:#10131a}}\
*{box-sizing:border-box}body{margin:0;min-height:100vh;display:grid;place-items:center;padding:24px;background:var(--back);\
color:var(--text);font:16px/1.5 system-ui,sans-serif}main{width:100%;max-width:440px;background:var(--card);border:1px solid var(--line);\
border-radius:16px;padding:28px}h1{font-size:22px;line-height:1.3;margin:0 0 12px;overflow-wrap:anywhere}p{margin:0 0 16px;color:var(--soft)}\
ul{margin:0 0 20px;padding:12px 16px 12px 32px;border:1px solid var(--line);border-radius:10px}li{overflow-wrap:anywhere}\
b{color:var(--text)}form{display:flex;gap:12px;flex-wrap:wrap}button,input{font:inherit;padding:10px 16px;border-radius:10px;\
border:1px solid var(--line);background:none;color:inherit;min-height:44px}button{flex:1 1 140px;cursor:pointer}\
button.yes{background:var(--main);border-color:var(--main);color:var(--on)}input{flex:1 1 100%;letter-spacing:.12em;text-transform:uppercase}\
:focus-visible{outline:3px solid var(--main);outline-offset:2px}";

/// The one style that the page may have, for its `content-security-policy`.
pub(crate) fn style_hash() -> &'static str {
    static HASH: LazyLock<String> =
        LazyLock::new(|| format!("sha256-{}", STANDARD.encode(digest::digest(&digest::SHA256, STYLE.as_bytes()).as_ref())));
    &HASH
}

fn safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for sign in text.chars() {
        match sign {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(sign),
        }
    }
    out
}

/// `title` and `body` are made here and hold only safe text.
fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex\"><title>{title}</title><style>{STYLE}</style></head><body><main>{body}</main></body></html>"
    )
}

/// What the person is asked.
pub(crate) struct Question<'a> {
    pub(crate) client: &'a str,
    /// Where the answer goes. None: to another device.
    pub(crate) host: Option<&'a str>,
    pub(crate) scope: &'a [String],
    /// Works once, and only for this person.
    pub(crate) token: &'a str,
}

pub(crate) fn ask(question: &Question<'_>) -> String {
    let client = safe(question.client);
    let wants: String = question
        .scope
        .iter()
        .map(|name| match name.as_str() {
            crate::settings::OPENID => "<li>know who you are: your user name</li>".to_owned(),
            name => format!("<li>{}</li>", safe(name)),
        })
        .collect();
    let to = match question.host {
        Some(host) => format!("<p>It gets the answer at <b>{}</b>.</p>", safe(host)),
        None => "<p><b>Is the device in front of you, and did you start this yourself?</b> If somebody sent you the code, refuse: \
                 they would get into your account.</p>"
            .to_owned(),
    };
    let body = format!(
        "<h1>Allow {client} to use your account?</h1><p>It will be able to:</p><ul>{wants}</ul>{to}\
         <form method=\"post\" action=\"/oauth/consent\"><input type=\"hidden\" name=\"request\" value=\"{}\">\
         <button name=\"answer\" value=\"deny\">Refuse</button><button class=\"yes\" name=\"answer\" value=\"allow\">Allow</button></form>",
        safe(question.token)
    );
    page(&format!("Allow {client}?"), &body)
}

/// Where a person types the code that a device shows.
pub(crate) fn code(given: &str, wrong: bool) -> String {
    let said = if wrong { "<p role=\"alert\"><b>This code is wrong, used or too old.</b> Look at the device again.</p>" } else { "" };
    let body = format!(
        "<h1>Sign in on a device</h1><p>Type the code that the device shows. Only go on if you started this yourself.</p>{said}\
         <form method=\"post\" action=\"/oauth/device\"><input name=\"user_code\" value=\"{}\" aria-label=\"Code\" autocomplete=\"off\" \
         maxlength=\"12\" required autofocus><button class=\"yes\">Continue</button></form>",
        safe(given)
    );
    page("Sign in on a device", &body)
}

/// A page with one thing to say. `text` is ours.
pub(crate) fn say(title: &str, text: &str) -> String {
    page(title, &format!("<h1>{title}</h1><p>{text}</p>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_from_a_client_becomes_a_tag() {
        let scope = ["\"><script>alert(1)</script>".to_owned(), "openid".to_owned()];
        let made = ask(&Question { client: "<img src=x onerror=1>", host: Some("a'b\"c"), scope: &scope, token: "\"x" });
        assert!(!made.contains("<script") && !made.contains("<img") && made.contains("&lt;img"), "{made}");
        assert!(made.contains("value=\"&quot;x\"") && made.contains("a&#39;b&quot;c"));
        assert!(!code("\"><b>", true).contains("value=\"\"><b>"));
    }

    #[test]
    fn the_hash_is_of_the_style_that_is_sent() {
        let made = say("t", "x");
        let style = made.split("<style>").nth(1).and_then(|rest| rest.split("</style>").next()).expect("a style");
        let hash = STANDARD.encode(digest::digest(&digest::SHA256, style.as_bytes()).as_ref());
        assert_eq!(style_hash(), format!("sha256-{hash}"));
    }
}
