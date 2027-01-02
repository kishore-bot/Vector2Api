//! The side panel of the editor: the state of the app, the way into Vector
//! Studio, what the app is made of and what to make better.

use super::html::Html;
use super::page::{SHARED, STYLE, clean};
use super::pieces::{MARK, PAINTS, icon, verb};
use crate::features::tree::Node;

const SCRIPT: &str = include_str!("side.js");
const LOOK: &str = include_str!("side.css");

const OPEN: &str = "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"3.5\" y=\"4.5\" width=\"17\" height=\"15\" rx=\"4\"></rect><path d=\"M3.5 9.5h17M9 9.5v10\"></path></svg>";
const CALL: &str = "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M7 5l11 7-11 7z\"></path></svg>";
const EXPLAIN: &str = "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><circle cx=\"12\" cy=\"12\" r=\"8.5\"></circle><path d=\"M12 11v5M12 8v.1\"></path></svg>";
const COPY: &str = "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"8\" y=\"8\" width=\"11.5\" height=\"11.5\" rx=\"3\"></rect><path d=\"M5 15.5A1.5 1.5 0 0 1 4 14V7a3 3 0 0 1 3-3h7a1.5 1.5 0 0 1 1.5 1\"></path></svg>";

/// The tabs that are one press away.
const TILES: [(&str, &str); 4] = [("advisor", "Advisor"), ("app", "App"), ("logs", "Logs"), ("inspect", "Inspect")];

pub struct Side<'a> {
    pub running: bool,
    pub url: Option<&'a str>,
    /// The folder of the project; without one there is nothing to run.
    pub project: Option<&'a str>,
    pub flavor: &'a str,
    /// Why there is no tree.
    pub message: Option<&'a str>,
    pub tree: &'a [Node],
    pub suggestions: &'a [Node],
    pub note: Option<&'a str>,
    pub format: bool,
}

/// A button that is a command of the extension.
fn command(html: &mut Html, what: &'static str, value: Option<&str>, class: &'static str, words: &'static str) {
    html.raw("<button type=\"button\"").attr("class", class).attr("data-do", what);
    html.attr("data-key", &format!("{what}-{}", value.unwrap_or_default()));
    if let Some(value) = value {
        html.attr("data-value", value);
    }
    html.raw(">").raw(words).raw("</button>");
}

/// The same with a drawing in place of words.
fn small(html: &mut Html, what: &'static str, value: &str, name: &'static str, drawing: &'static str) {
    html.raw("<button type=\"button\"").attr("data-do", what).attr("data-value", value);
    html.attr("data-key", &format!("{what}-{value}")).attr("title", name).attr("aria-label", name);
    html.raw(">").raw(drawing).raw("</button>");
}

/// The file and line that a press opens.
fn place(html: &mut Html, node: &Node) {
    if let Some(file) = &node.file {
        html.attr("data-file", file).attr("data-line", &node.line.to_string());
        html.attr("data-key", &format!("{}-{}", node.label, node.line));
    }
}

fn hero(html: &mut Html, side: &Side<'_>) {
    html.raw("<section class=\"hero\" aria-label=\"App\"><div class=\"who\">").raw(MARK).raw("<div><h2>");
    html.text(side.project.unwrap_or("Vector2API")).raw("</h2><p class=\"state\"><i");
    html.attr("class", if side.running { "on" } else { "off" }).raw("></i>");
    html.raw(if side.running { "running" } else { "not running" }).raw(" <span class=\"hint\">as ").text(side.flavor);
    if let Some(url) = side.url.filter(|_| side.running) {
        html.raw(" at ").text(url);
    }
    html.raw("</span></p></div></div><button type=\"button\" class=\"open main\" data-tab=\"\" data-key=\"open\">").raw(OPEN);
    html.raw("Open Vector Studio</button>");
    if side.project.is_some() {
        html.raw("<div class=\"row\">");
        if side.running {
            command(html, "stop", None, "", "Stop");
            command(html, "restart", None, "", "Restart");
        } else {
            command(html, "run", None, "", "Run app");
            if side.flavor == "dev" {
                command(html, "debug", None, "", "Debug");
            }
        }
        html.raw("</div>");
    }
    html.raw("</section><div class=\"tiles\">");
    for (tab, name) in TILES {
        html.raw("<button type=\"button\" class=\"tile\"").attr("data-tab", tab).attr("data-key", tab).raw(">");
        html.raw(icon(tab)).raw(name).raw("</button>");
    }
    html.raw("</div>");
}

fn line(html: &mut Html, node: &Node) {
    html.raw("<li class=\"line\"><button type=\"button\" class=\"route\" title=\"Open the code\"");
    place(html, node);
    html.raw(">");
    match node.route.as_deref().and_then(|route| route.split_once(' ')) {
        Some((method, path)) => {
            verb(html, method);
            html.raw(" <span class=\"path\">").text(path);
        }
        None => {
            html.raw("<span class=\"kind\">").text(&node.detail).raw("</span> <span class=\"path\">").text(&node.label);
        }
    }
    html.raw("</span>");
    if node.route.is_some() {
        html.raw(" <span class=\"hint\">").text(&node.detail).raw("</span>");
    }
    html.raw("</button>");
    if let Some(route) = &node.route {
        html.raw("<span class=\"small\">");
        small(html, "call", route, "Call in Vector Studio", CALL);
        small(html, "explain", route, "Explain", EXPLAIN);
        small(html, "curl", route, "Copy as curl", COPY);
        html.raw("</span>");
    }
    html.raw("</li>");
}

fn suggestion(html: &mut Html, node: &Node) {
    let (class, word) = match node.icon {
        "error" => ("tag bad", "Error"),
        "warning" => ("tag warn", "Warning"),
        _ => ("tag hint", "Info"),
    };
    html.raw("<li class=\"card\"");
    if let Some(tooltip) = &node.tooltip {
        html.attr("title", tooltip);
    }
    html.raw("><p><span").attr("class", class).raw(">").raw(word).raw("</span>").text(&node.label).raw("</p>");
    if !node.detail.is_empty() {
        html.raw("<span class=\"hint\">").text(&node.detail).raw("</span>");
    }
    html.raw("<div class=\"row\">");
    let has = |what: &str| node.context.is_some_and(|all| all.split(' ').any(|one| one == what));
    if node.file.is_some() {
        command(html, "suggestion.show", node.suggestion.as_deref(), "", "Show");
    }
    if has("fix") {
        command(html, "suggestion.fix", node.suggestion.as_deref(), "main", "Fix");
    }
    if has("ignore") {
        command(html, "suggestion.ignore", node.suggestion.as_deref(), "text", "Ignore");
    }
    html.raw("</div></li>");
}

/// All that changes. The frame around it stays.
pub fn view(side: &Side<'_>) -> Html {
    let mut html = Html::new();
    hero(&mut html, side);
    if let Some(message) = side.message {
        html.raw("<p class=\"notice\">").text(message).raw("</p>");
        if side.project.is_some() {
            html.raw("<div class=\"row\">");
            command(&mut html, "setup", None, "", "Set up .venv");
            command(&mut html, "refresh", None, "", "Read again");
            html.raw("</div>");
        }
    } else {
        html.raw("<section aria-label=\"Routes and classes\"><div class=\"title\"><h3>Your app</h3>");
        command(&mut html, "refresh", None, "text", "Refresh");
        html.raw("</div>");
        for feature in side.tree {
            html.raw("<h4>").text(&feature.label).raw("</h4><ul>");
            feature.children.iter().for_each(|node| line(&mut html, node));
            html.raw("</ul>");
        }
        html.raw("</section>");
    }
    if side.project.is_some() {
        html.raw("<section aria-label=\"Suggestions\"><div class=\"title\"><h3>Suggestions</h3>");
        let count: usize = side.suggestions.iter().map(|group| group.children.len()).sum();
        if count > 0 {
            html.raw("<span class=\"count\">").number(count as u64).raw("</span>");
        }
        if side.format {
            command(&mut html, "format", None, "text", "Format");
        }
        command(&mut html, "check", None, "text", "Check");
        html.raw("</div>");
        if let Some(note) = side.note {
            html.raw("<p class=\"hint\">").text(note).raw("</p>");
        }
        for group in side.suggestions {
            html.raw("<h4>").text(&group.label).raw("</h4><ul>");
            group.children.iter().for_each(|node| suggestion(&mut html, node));
            html.raw("</ul>");
        }
        html.raw("</section>");
    }
    html
}

pub fn page(nonce: &str, view: &Html) -> String {
    let nonce = clean(nonce);
    let policy = format!("default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'");
    let mut html = Html::new();
    html.raw("<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\"");
    html.attr("content", &policy).raw("><meta name=\"viewport\" content=\"width=device-width\"><title>Vector2API</title><style");
    html.attr("nonce", &nonce).raw(">").raw(STYLE).raw(LOOK);
    html.raw("</style></head><body class=\"side fresh\"><div class=\"light\" aria-hidden=\"true\"></div>").raw(PAINTS);
    html.raw("<main id=\"side\" tabindex=\"-1\" aria-label=\"Vector2API\">").add(view).raw("</main><script");
    html.attr("nonce", &nonce).raw(">").raw(SHARED).raw(SCRIPT).raw("</script></body></html>");
    html.finish()
}

#[cfg(test)]
mod tests {
    use super::{Side, page, view};
    use crate::features::tree::{Node, tree};
    use crate::features::sample;

    fn side<'a>(tree: &'a [Node], suggestions: &'a [Node]) -> Side<'a> {
        Side {
            running: true,
            url: Some("https://127.0.0.1:8443"),
            project: Some("<b>shop"),
            flavor: "dev",
            message: None,
            tree,
            suggestions,
            note: None,
            format: false,
        }
    }

    #[test]
    fn the_way_into_the_studio_and_only_buttons_that_work() {
        let found = Node { label: "<img src=x>".into(), context: Some("suggestion fix"), suggestion: Some("k".into()), ..Node::default() };
        let groups = [Node { label: "Access".into(), children: vec![found], ..Node::default() }];
        let nodes = tree(&sample::explain());
        let text = view(&side(&nodes, &groups)).finish();
        assert!(text.contains("Open Vector Studio") && text.contains("data-tab=\"logs\""), "{text}");
        assert!(text.contains("data-do=\"stop\"") && !text.contains("data-do=\"run\""));
        assert!(text.contains("data-do=\"call\" data-value=\"POST /orders\""), "{text}");
        assert!(text.contains("suggestion.fix") && !text.contains("suggestion.ignore") && !text.contains("suggestion.show"));
        assert!(!text.contains("<img") && !text.contains("<b>"), "{text}");
    }

    #[test]
    fn a_message_stands_in_place_of_the_tree() {
        let shown = Side { message: Some("no .venv"), running: false, ..side(&[], &[]) };
        let html = view(&shown);
        let text = page("n\"><", &html);
        assert!(text.contains("no .venv") && text.contains("data-do=\"setup\"") && text.contains("data-do=\"run\""));
        assert!(text.contains("script-src &#39;nonce-n&#39;") && !text.contains("8443"), "{text:.300}");
    }
}
