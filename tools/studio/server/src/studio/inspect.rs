//! The tab "Inspect": a closer look at the app, only in the flavor `dev`. Each
//! part of it is one file here and one in `server/inspect/`.

pub mod requests;

use super::html::Html;

/// The only flavor that is looked into.
pub const ONLY_DEV: &str = "Inspect works only with the flavor dev.";

/// The tab and its panel. The buttons stay; the rest is put in.
pub fn panel(html: &mut Html) {
    html.raw("<div id=\"panel-inspect\" class=\"panel inspect\" role=\"tabpanel\" aria-labelledby=\"tab-inspect\" hidden>");
    requests::panel(html);
    html.raw("</div>");
}
