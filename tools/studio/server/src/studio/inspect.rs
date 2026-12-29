//! The tab "Inspect": a closer look at the app, only in the flavor `dev`. Each
//! part of it is one file here and one in `server/inspect/`.

pub mod database;
pub mod jobs;
pub mod requests;
pub mod slow;

use super::html::Html;

const PARTS: [(&str, &str); 4] =
    [("requests", "Requests"), ("database", "Database"), ("jobs", "Jobs"), ("slow", "Slow code")];

/// The only flavor that is looked into.
pub const ONLY_DEV: &str = "Inspect works only with the flavor dev.";

/// The tab and its panel. The buttons stay; the rest is put in.
pub fn panel(html: &mut Html) {
    html.raw("<div id=\"panel-inspect\" class=\"panel inspect\" role=\"tabpanel\" aria-labelledby=\"tab-inspect\" hidden>");
    html.raw("<div class=\"row\">");
    for (part, name) in PARTS {
        html.raw("<button type=\"button\" class=\"quiet\" data-act=\"inspect_part\"").attr("data-part", part);
        html.attr("aria-pressed", if part == "requests" { "true" } else { "false" }).raw(">").raw(name).raw("</button>");
    }
    html.raw("<button type=\"button\" id=\"inspectpause\" class=\"quiet\" aria-pressed=\"false\"");
    html.raw(" data-flip=\"1\" data-act=\"inspect_pause\">Pause</button></div><div data-view=\"requests\">");
    requests::panel(html);
    html.raw("</div><div data-view=\"database\" hidden>");
    database::panel(html);
    html.raw("</div><div data-view=\"jobs\" hidden>");
    jobs::panel(html);
    html.raw("</div><div data-view=\"slow\" hidden>");
    slow::panel(html);
    html.raw("</div>");
    html.raw("</div>");
}
