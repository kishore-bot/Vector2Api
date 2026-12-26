//! The whole page, and its list of routes. Strict Content Security Policy:
//! nothing from outside, script only with the nonce.

use v2_studio_format::Explain;

use super::html::Html;
use crate::features::names::{route_id, short};
use crate::features::tree::features;

const SCRIPT: &str = include_str!("page.js");
const STYLE: &str = include_str!("page.css");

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
                .raw("><span class=\"method\">");
            html.text(&route.method).raw("</span> ").text(&route.path);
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
fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "+/=:._-*".contains(*c))
        .collect()
}

pub fn page(nonce: &str, list: &Html, main: &Html) -> String {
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
        .raw("</style></head><body>");
    html.raw("<nav aria-label=\"Routes\"><input id=\"filter\" type=\"search\" aria-label=\"Filter routes\"");
    html.raw(" placeholder=\"Filter routes (Ctrl+K)\"><div id=\"routes\">")
        .add(list)
        .raw("</div></nav>");
    html.raw("<main id=\"form\" aria-label=\"Request\">")
        .add(main)
        .raw("</main>");
    html.raw("<section id=\"answer\" aria-label=\"Answer\" aria-live=\"polite\">");
    html.raw("<p class=\"hint\">The answer shows here.</p></section>");
    html.raw("<script")
        .attr("nonce", &nonce)
        .raw(">")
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
        let text = page("ab\"><", &Html::new(), &Html::new());
        assert!(
            text.contains("script-src &#39;nonce-ab&#39;"),
            "{text:.300}"
        );
    }
}
