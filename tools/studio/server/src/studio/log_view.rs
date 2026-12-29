//! The tab "Logs". Every part of a line is text, never markup. The query box and
//! the buttons stay; only the list is put in again or appended to.

use super::html::Html;
use super::log_data::{Entry, MOST_LINES, clock};

fn button(html: &mut Html, act: &'static str, words: &'static str) {
    html.raw("<button type=\"button\" class=\"quiet\"").attr("data-act", act);
    if act == "log_clear" {
        // It cannot be undone, so the page asks for a second press.
        html.attr("data-sure", "Clear all lines?");
    }
    html.raw(">").raw(words).raw("</button>");
}

/// A button that stays pressed. It changes how the list looks, in the page.
fn toggle(html: &mut Html, what: &'static str, act: Option<&'static str>, words: &'static str) {
    html.raw("<button type=\"button\" class=\"quiet\" aria-pressed=\"false\"").attr("data-toggle", what);
    if let Some(act) = act {
        html.attr("data-act", act);
    }
    html.raw(">").raw(words).raw("</button>");
}

/// The tab and its panel.
pub fn panel(html: &mut Html) {
    html.raw("<div id=\"panel-logs\" class=\"panel logs\" role=\"tabpanel\" aria-labelledby=\"tab-logs\" hidden>");
    html.raw("<div class=\"row\"><input id=\"query\" type=\"search\" list=\"queries\" aria-label=\"Filter the logs\"");
    html.raw(" placeholder=\"level:warning logger:shop age:5m -is:traceback\"><datalist id=\"queries\"></datalist>");
    toggle(html, "paused", Some("log_pause"), "Pause");
    button(html, "log_clear", "Clear");
    button(html, "log_copy", "Copy");
    toggle(html, "wrap", None, "Wrap");
    toggle(html, "compact", None, "Compact");
    html.raw("<button type=\"button\" class=\"quiet\" data-act=\"app\" data-do=\"restart\">Restart</button></div>");
    html.raw("<p id=\"lognote\" class=\"hint\" role=\"status\"></p>");
    // Not read out line by line: an app can write many lines in a second.
    html.raw("<ol id=\"loglines\" tabindex=\"0\" role=\"log\" aria-live=\"off\" aria-label=\"Log lines\">");
    html.raw("</ol></div>");
}

pub fn row(html: &mut Html, one: &Entry) {
    if one.mark {
        html.raw("<li class=\"mark\"><span class=\"time\">").text(&clock(one.at_ms)).raw("</span> ");
        html.text(&one.message).raw("</li>");
        return;
    }
    let level = one.level.map_or("", |level| level.word());
    html.raw("<li").attr("class", &format!("lv-{}", level.to_ascii_lowercase()));
    html.raw("><span class=\"time\">").text(&clock(one.at_ms)).raw("</span> ");
    if one.level.is_some() {
        html.raw("<span class=\"level\">").text(level).raw("</span> <span class=\"logger\">");
        html.text(&one.logger).raw("</span> ");
    }
    // The engine ends the line of a 500 with the id, which stands behind it anyway.
    let id = one.request_id.as_deref();
    let message = id.and_then(|id| one.message.strip_suffix(id)?.strip_suffix(", request "));
    html.raw("<span class=\"message\">").text(message.unwrap_or(&one.message)).raw("</span>");
    if let Some(id) = id {
        // The start is enough to see which lines belong together; a press shows only them.
        html.raw(" <button type=\"button\" class=\"quiet id\" data-act=\"app_request\"").attr("data-id", id);
        html.attr("title", &format!("Only the lines of request {id}")).raw(">");
        html.text(&id.chars().take(8).collect::<String>()).raw("</button>");
    }
    if one.failed() {
        html.raw(" <button type=\"button\" class=\"quiet\" data-act=\"log_ask\"");
        html.attr("data-line", &one.number.to_string()).raw(">Ask the assistant</button>");
    }
    if let Some(trace) = &one.exception {
        html.raw("<details><summary>Traceback</summary><pre>").text(trace).raw("</pre></details>");
    }
    html.raw("</li>");
}

/// The newest of the lines, at most as many as the page holds.
pub fn rows<'a>(lines: impl Iterator<Item = &'a Entry>) -> String {
    let all: Vec<&Entry> = lines.collect();
    let mut html = Html::new();
    all[all.len().saturating_sub(MOST_LINES)..].iter().for_each(|one| row(&mut html, one));
    if all.is_empty() {
        return "<li class=\"empty hint\">No lines. Press Run, or empty the filter box.</li>".to_owned();
    }
    html.finish()
}

/// The queries of before, offered under the box.
pub fn history(queries: &[String]) -> String {
    let mut html = Html::new();
    for query in queries {
        html.raw("<option").attr("value", query).raw(">");
    }
    html.finish()
}

#[cfg(test)]
mod tests {
    use super::{history, rows};
    use crate::studio::log_data::{Log, read};

    #[test]
    fn html_in_a_line_stays_text() {
        let line = r#"{"timestamp":"t","level":"ERROR","logger":"<b>","message":"<img src=x onerror=a()>","request_id":"\"><script>","exception":"Traceback </pre><script>"}"#;
        let mut log = Log::default();
        log.add(read(line), 3_723_000);
        log.add(read("<a href=x>plain</a>"), 0);
        log.mark("App stopped (code 1)".into());
        let text = rows(log.after(0));
        for bad in ["<img", "<script", "<b>", "<a "] {
            assert!(!text.contains(bad), "{bad}: {text}");
        }
        assert!(text.contains("01:02:03") && text.contains("<details><summary>Traceback"));
        assert_eq!(text.matches("data-act=\"log_ask\"").count(), 1);
        assert!(text.contains("App stopped (code 1)"));
        assert!(!history(&["\"><x>".into()]).contains("<x>"));
    }
}
