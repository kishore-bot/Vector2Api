//! Small parts that several tabs show in the same way.

use super::html::Html;

/// The V of the project.
pub const MARK: &str = "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M0 5.5h7.8l3.7 6.2-3.75 6.9H7.5z M16.35 5.5h7.55L16 18.6H9.1z\"></path></svg>";

/// What the drawings share: the colour that runs out below a chart line.
pub const PAINTS: &str = "<svg class=\"reader\" aria-hidden=\"true\"><defs><linearGradient id=\"fade\" x2=\"0\" y2=\"1\"><stop class=\"fade-a\"></stop><stop class=\"fade-b\" offset=\"1\"></stop></linearGradient><linearGradient id=\"shine\"><stop class=\"shine-a\"></stop><stop class=\"shine-b\" offset=\"1\"></stop></linearGradient></defs></svg>";

/// The drawing of a tab, 24 by 24, lines only.
pub fn icon(tab: &str) -> &'static str {
    match tab {
        "routes" => "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><circle cx=\"5\" cy=\"18\" r=\"2.5\"></circle><circle cx=\"19\" cy=\"6\" r=\"2.5\"></circle><path d=\"M7.5 18H14a3.5 3.5 0 0 0 0-7h-4a3.5 3.5 0 0 1 0-7h6.5\"></path></svg>",
        "advisor" => "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M11 3l2 5.5L18.5 11 13 13l-2 5.5L9 13l-5.5-2L9 8.5z M18.5 15.5l.9 2.1 2.1.9-2.1.9-.9 2.1-.9-2.1-2.1-.9 2.1-.9z\"></path></svg>",
        "agents" => "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"4\" y=\"8\" width=\"16\" height=\"11\" rx=\"4\"></rect><path d=\"M12 8V4.5M9 13v1.5M15 13v1.5M1.8 12.5v3M22.2 12.5v3\"></path></svg>",
        "app" => "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M3 13h4l3-8 4 14 3-6h4\"></path></svg>",
        "logs" => "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M4 6h16M4 12h11M4 18h14\"></path></svg>",
        _ => "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><circle cx=\"11\" cy=\"11\" r=\"6.5\"></circle><path d=\"M16 16l4.5 4.5\"></path></svg>",
    }
}

/// The method of a route, as a small coloured word.
pub fn verb(html: &mut Html, method: &str) {
    let class = match method {
        "GET" => "method get",
        "POST" => "method post",
        "PUT" | "PATCH" => "method put",
        "DELETE" => "method delete",
        _ => "method",
    };
    html.raw("<span").attr("class", class).raw(">").text(method).raw("</span>");
}

/// A place where nothing is chosen yet, and the one step that fills it.
pub fn empty(html: &mut Html, words: &'static str) {
    html.raw("<div class=\"empty\">").raw(MARK).raw("<p class=\"hint\">").raw(words).raw("</p></div>");
}

/// Shown while an answer is on its way.
pub fn waiting(html: &mut Html, words: &'static str) {
    html.raw("<div class=\"thinking\"><i></i><i></i><i></i><span>").raw(words).raw("</span></div>");
}
