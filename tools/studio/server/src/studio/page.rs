//! The whole page, and its list of routes. Strict Content Security Policy:
//! nothing from outside, script only with the nonce.

use v2_studio_format::Explain;

use super::html::Html;
use super::pieces::{MARK, PAINTS, empty, icon, verb};
use crate::features::names::{route_id, short};
use crate::features::tree::features;

const SCRIPT: &str = include_str!("page.js");
pub const SHARED: &str = include_str!("shared.js");
pub const STYLE: &str = include_str!("page.css");
/// Where the column of the assistant goes. It is no text of the app: that is escaped.
pub const AI_PLACE: &str = "<!--ai-->";

/// Every word of the filter must be in the method, path or handler.
pub fn routes(explain: &Explain, filter: &str) -> Html {
    let filter = filter.to_lowercase();
    let mut html = Html::new();
    let mut shown = 0u32;
    for name in features(explain) {
        let found: Vec<_> = explain
            .routes
            .iter()
            .filter(|r| r.feature.as_deref() == name)
            .filter(|r| {
                let text = format!("{} {} {}", r.method, r.path, r.handler).to_lowercase();
                filter.split_whitespace().all(|word| text.contains(word))
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        html.raw("<h3>")
            .text(name.unwrap_or("app"))
            .raw("</h3><ul>");
        for route in found {
            shown += 1;
            html.raw("<li><button type=\"button\" class=\"route\" data-act=\"select\"");
            html.attr("data-route", &route_id(route))
                .raw(">");
            verb(&mut html, &route.method);
            html.raw(" ").text(&route.path);
            html.raw("<span class=\"hint\"> ")
                .text(short(&route.handler))
                .raw("</span></button></li>");
        }
        html.raw("</ul>");
    }
    if shown == 0 {
        html.raw("<p class=\"hint\">No route.</p>");
    }
    html
}

/// The nonce and the source of the style come from the editor. Characters that
/// have no place in them are taken out.
pub fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "+/=:._-*".contains(*c))
        .collect()
}

/// One tab: its id, its name and whether it is shown first.
fn tab(html: &mut Html, id: &'static str, name: &'static str, about: &'static str, first: bool) {
    html.raw("<button type=\"button\" role=\"tab\"")
        .attr("id", &format!("tab-{id}"))
        .attr("data-tab", id)
        .attr("data-about", about)
        .attr("aria-controls", &format!("panel-{id}"))
        .attr("aria-selected", if first { "true" } else { "false" })
        .attr("tabindex", if first { "0" } else { "-1" })
        .raw("><span class=\"glyph\">")
        .raw(icon(id))
        .raw("</span><span class=\"name\">")
        .raw(name)
        .raw("</span></button>");
}

/// Name, title and what it is for, of each tab.
const TABS: [(&str, &str, &str); 6] = [
    ("routes", "Routes", "Call your app and see the answer"),
    ("advisor", "Advisor", "What to make better, and an assistant that knows your app"),
    ("agents", "Agents", "What the AI agents of your app are doing"),
    ("app", "App", "Processor, memory and requests, live"),
    ("logs", "Logs", "Every line of your app, as it is written"),
    ("inspect", "Inspect", "Look into requests, the database, jobs and slow code"),
];

pub fn page(nonce: &str, list: &Html, main: &Html, advice: &Html, detail: &Html) -> String {
    let nonce = clean(nonce);
    let policy =
        format!("default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'");
    let mut html = Html::new();
    html.raw("<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    html.raw("<meta http-equiv=\"Content-Security-Policy\"")
        .attr("content", &policy)
        .raw(">");
    html.raw("<meta name=\"viewport\" content=\"width=device-width\"><title>Vector Studio</title>");
    html.raw("<style")
        .attr("nonce", &nonce)
        .raw(">")
        .raw(STYLE)
        .raw("</style></head><body data-tab=\"routes\"><div class=\"light\" aria-hidden=\"true\"></div>")
        .raw(PAINTS)
        .raw("<div class=\"rail\"><span class=\"brand\">")
        .raw(MARK)
        .raw("</span>");
    html.raw("<div role=\"tablist\" aria-label=\"Vector Studio\" aria-orientation=\"vertical\">");
    for (at, (id, name, about)) in TABS.into_iter().enumerate() {
        tab(&mut html, id, name, about, at == 0);
    }
    html.raw("<span class=\"drop\" role=\"presentation\"></span></div></div><header class=\"top\"><h1 id=\"title\">").raw(TABS[0].1);
    html.raw("</h1><p id=\"about\" class=\"hint\">").raw(TABS[0].2).raw("</p></header>");
    html.raw("<div id=\"panel-routes\" class=\"panel routes\" role=\"tabpanel\" aria-labelledby=\"tab-routes\">");
    html.raw("<nav aria-label=\"Routes\"><input id=\"filter\" type=\"search\" aria-label=\"Filter routes\"");
    html.raw(" placeholder=\"Filter routes (Ctrl+K)\"><div id=\"routes\">")
        .add(list)
        .raw("</div></nav>");
    html.raw("<main id=\"form\" tabindex=\"-1\" aria-label=\"Request\">")
        .add(main)
        .raw("</main>");
    html.raw("<section id=\"answer\" aria-label=\"Answer\" aria-live=\"polite\">");
    empty(&mut html, "Press Send. The answer shows here.");
    html.raw("</section></div>");
    html.raw("<div id=\"panel-advisor\" class=\"panel advisor\" role=\"tabpanel\" aria-labelledby=\"tab-advisor\" hidden>");
    html.raw("<nav id=\"advice\" tabindex=\"-1\" aria-label=\"Suggestions\">")
        .add(advice)
        .raw("</nav><main id=\"detail\" tabindex=\"-1\" aria-label=\"Advice\">")
        .add(detail)
        .raw("</main><aside id=\"assistant\" aria-label=\"Assistant\">")
        .raw(AI_PLACE)
        .raw("</aside></div>");
    super::agents::panel(&mut html);
    super::app_view::panel(&mut html);
    super::log_view::panel(&mut html);
    super::inspect::panel(&mut html);
    html.raw("<script")
        .attr("nonce", &nonce)
        .raw(">")
        .raw(SHARED)
        .raw(SCRIPT)
        .raw("</script></body></html>");
    html.finish()
}

#[cfg(test)]
mod tests {
    use super::{page, routes};
    use crate::features::sample;
    use crate::studio::html::Html;

    #[test]
    fn the_filter_and_the_policy() {
        let explain = sample::explain();
        assert!(
            routes(&explain, "post place")
                .finish()
                .contains("data-route=\"POST /orders\"")
        );
        assert!(routes(&explain, "delete").finish().contains("No route."));
        let none = Html::new();
        let text = page("ab\"><", &none, &none, &none, &none);
        assert!(
            text.contains("script-src &#39;nonce-ab&#39;"),
            "{text:.300}"
        );
    }
}
