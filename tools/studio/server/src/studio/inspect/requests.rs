//! The part "Requests": a time line and a list of a chosen range, and for one
//! request its facts, its time by part and its log lines. Pulse keeps no header
//! and no body, so none is shown.

use v2_studio_format::{PartLine, RequestLine};

use crate::studio::app_data::AppData;
use crate::studio::app_view::summary;
use crate::studio::html::Html;
use crate::studio::log_data::{Entry, clock};
use crate::studio::log_view::row;

/// The time that is shown, up to the newest request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Range {
    Minute,
    FiveMinutes,
    #[default]
    All,
}

const RANGES: [(Range, &str, &str); 3] =
    [(Range::Minute, "1m", "1 minute"), (Range::FiveMinutes, "5m", "5 minutes"), (Range::All, "all", "All kept")];
const WIDE: f64 = 300.0;

impl Range {
    pub fn read(word: &str) -> Option<Self> {
        RANGES.iter().find(|one| one.1 == word).map(|one| one.0)
    }

    fn milliseconds(self) -> u64 {
        match self {
            Self::Minute => 60_000,
            Self::FiveMinutes => 300_000,
            Self::All => u64::MAX,
        }
    }
}

pub fn panel(html: &mut Html) {
    html.raw("<div class=\"row\"><button type=\"button\" id=\"inspectpause\" class=\"quiet\" aria-pressed=\"false\"");
    html.raw(" data-flip=\"1\" data-act=\"inspect_pause\">Pause</button></div>");
    html.raw("<main tabindex=\"-1\" aria-label=\"Requests\">");
    html.raw("<section id=\"inspectlist\" tabindex=\"-1\" aria-label=\"Requests of the range\"></section>");
    html.raw("<section id=\"inspectone\" tabindex=\"-1\" aria-label=\"One request\"></section></main>");
}

/// The requests of the range, the newest first. One without a time is kept.
fn within(data: &AppData, range: Range) -> (Vec<&(u64, RequestLine)>, u64, u64) {
    let end = data.requests.iter().map(|one| one.1.ended_ms).max().unwrap_or(0);
    let from = end.saturating_sub(range.milliseconds());
    let shown: Vec<_> =
        data.requests.iter().rev().filter(|one| one.1.ended_ms == 0 || one.1.ended_ms >= from).collect();
    let first = shown.iter().map(|one| one.1.ended_ms).filter(|at| *at > 0).min().unwrap_or(end);
    (shown, first, end)
}

/// One upright line for each request: when it ended and how long it took.
fn time_line(html: &mut Html, shown: &[&(u64, RequestLine)], first: u64, end: u64) {
    let highest = shown.iter().map(|one| one.1.time_ms).fold(0.0_f64, f64::max);
    let span = end.saturating_sub(first).max(1) as f64;
    html.raw("<p class=\"hint\">").text(&format!(
        "{} to {} UTC, highest {highest:.1} ms. Thin: good. Dashed: slow. Thick: error.",
        clock(first),
        clock(end)
    ));
    html.raw("</p><svg class=\"timeline\" viewBox=\"0 0 300 60\" preserveAspectRatio=\"none\" aria-hidden=\"true\">");
    html.raw("<line class=\"axis\" x1=\"0\" y1=\"59\" x2=\"300\" y2=\"59\"></line>");
    for (_, one) in shown.iter().filter(|one| one.1.ended_ms > 0) {
        let x = format!("{:.1}", 2.0 + one.ended_ms.saturating_sub(first) as f64 / span * (WIDE - 4.0));
        let y = format!("{:.1}", 56.0 - one.time_ms / highest.max(0.001) * 52.0);
        html.raw("<line").attr("class", summary(one).0).attr("x1", &x).attr("x2", &x);
        html.attr("y1", &y).raw(" y2=\"59\"></line>");
    }
    html.raw("</svg>");
}

pub fn list(data: &AppData, range: Range, chosen: Option<u64>) -> Html {
    let mut html = Html::new();
    html.raw("<div class=\"row\">");
    for (one, word, name) in RANGES {
        html.raw("<button type=\"button\" class=\"quiet\" data-act=\"inspect_range\"");
        html.attr("data-range", word).attr("data-key", &format!("range-{word}"));
        html.attr("aria-pressed", if one == range { "true" } else { "false" }).raw(">").raw(name).raw("</button>");
    }
    html.raw("</div>");
    let (shown, first, end) = within(data, range);
    if shown.is_empty() {
        html.raw("<p class=\"hint\">No request yet. Press Run in the tab App; [pulse] sample_every = 1 ");
        html.raw("keeps every request.</p>");
        return html;
    }
    time_line(&mut html, &shown, first, end);
    html.raw("<ul>");
    for (number, one) in shown {
        let (class, text) = summary(one);
        html.raw("<li><button type=\"button\" class=\"quiet row-button\" data-act=\"inspect_request\"");
        html.attr("data-number", &number.to_string()).attr("data-key", &format!("inspect-{number}"));
        if chosen == Some(*number) {
            html.raw(" aria-current=\"true\"");
        }
        html.raw("><span").attr("class", class).raw(">").text(&text).raw("</span></button></li>");
    }
    html.raw("</ul>");
    html
}

/// The words of a kind of work of Pulse.
fn name(kind: &str) -> &str {
    match kind {
        "admission" => "Admission",
        "security" => "Security",
        "validation" => "Validation",
        "body" => "Reading the body",
        "endpoint" => "Handler (your code with its database calls)",
        "native" => "Rust handler",
        "database" => "Database",
        "serialization" => "Writing the answer as data",
        "response" => "Sending the answer",
        other => other,
    }
}

fn parts(html: &mut Html, parts: &[PartLine], total_ms: f64) {
    if parts.is_empty() {
        html.raw("<p class=\"hint\">Pulse kept no time by part for this request.</p>");
        return;
    }
    html.raw("<table class=\"parts\"><tr><th scope=\"col\">Part</th><th scope=\"col\">Time</th><td></td></tr>");
    for part in parts {
        let mut words = name(&part.kind).to_owned();
        if let Some(outer) = &part.within {
            words = format!("{words}, within {}", name(outer));
        }
        let wide = format!("{:.1}", (part.ms / total_ms.max(0.001) * 100.0).clamp(1.0, 100.0));
        html.raw("<tr><th scope=\"row\">").text(&words).raw("</th><td>").text(&format!("{:.2} ms", part.ms));
        html.raw("</td><td><svg viewBox=\"0 0 100 8\" preserveAspectRatio=\"none\" aria-hidden=\"true\">");
        html.raw("<rect x=\"0\" y=\"0\" height=\"8\"").attr("width", &wide).raw("></rect></svg></td></tr>");
    }
    html.raw("</table><p class=\"hint\">A part within another is counted there too. Database time and the names ");
    html.raw("of queries are not recorded.</p>");
}

/// `lines`: the log lines that carry the id of this request.
pub fn one<'a>(request: Option<&RequestLine>, lines: impl Iterator<Item = &'a Entry>) -> Html {
    let mut html = Html::new();
    let Some(request) = request else {
        html.raw("<p class=\"hint\">Choose a request to see where its time went.</p>");
        return html;
    };
    html.raw("<h3>").text(&summary(request).1).raw("</h3><dl>");
    let status = request.status.map_or_else(|| "-".to_owned(), |status| status.to_string());
    let ended = if request.ended_ms > 0 { format!("{} UTC", clock(request.ended_ms)) } else { "-".into() };
    let total = format!("{:.2} ms", request.time_ms);
    let worker = request.worker.to_string();
    for (what, value) in [
        ("Route", request.route.as_deref().unwrap_or("(no route)")),
        ("Status", &status),
        ("Outcome", &request.outcome),
        ("Total", &total),
        ("Ended", &ended),
        ("Worker (pid)", &worker),
        ("Request id", request.request_id.as_deref().unwrap_or("-")),
    ] {
        html.raw("<dt>").raw(what).raw("</dt><dd>").text(value).raw("</dd>");
    }
    html.raw("</dl>");
    parts(&mut html, &request.parts, request.time_ms);
    html.raw("<h3>Log lines</h3>");
    let lines: Vec<&Entry> = lines.collect();
    if lines.is_empty() {
        html.raw("<p class=\"hint\">No kept line carries the id of this request.</p>");
    } else {
        html.raw("<ol class=\"lines\">");
        lines.into_iter().for_each(|line| row(&mut html, line));
        html.raw("</ol>");
    }
    html
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{PartLine, Pulse, RequestLine};

    use super::{Range, list, one};
    use crate::studio::app_data::AppData;

    fn take(data: &mut AppData, route: &str, ended_ms: u64) {
        let request = RequestLine { route: Some(route.into()), ended_ms, ..RequestLine::default() };
        data.take(Pulse { format: 1, request: Some(request), second: None }, 0);
    }

    #[test]
    fn a_range_ends_at_the_newest_request_and_names_stay_text() {
        let mut data = AppData::default();
        take(&mut data, "/old", 1_000);
        take(&mut data, "/<new>", 200_000);
        let short = list(&data, Range::Minute, Some(2)).finish();
        assert!(!short.contains("/old") && short.contains("/&lt;new&gt;"), "{short}");
        assert!(short.contains("aria-current=\"true\"") && !short.contains("style="));
        assert!(list(&data, Range::All, None).finish().contains("/old"));
        assert_eq!(Range::read("5m"), Some(Range::FiveMinutes));
        assert_eq!(Range::read("1h"), None);
    }

    #[test]
    fn one_request_shows_its_parts_and_where_they_lie() {
        let part = PartLine { kind: "security".into(), within: Some("admission".into()), ms: 1.5 };
        let request = RequestLine { parts: vec![part], time_ms: 3.0, ..RequestLine::default() };
        let text = one(Some(&request), std::iter::empty()).finish();
        assert!(text.contains("Security, within Admission") && text.contains("width=\"50.0\""), "{text}");
        assert!(text.contains("No kept line carries") && text.contains("not recorded"));
    }
}
