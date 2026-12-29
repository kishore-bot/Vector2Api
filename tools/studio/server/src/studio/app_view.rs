//! The tab "App": what runs, five minutes of numbers and the newest requests.
//! Never a value of the config or of `secrets.toml`: only names.

use v2_studio_format::RequestLine;

use super::app_data::AppData;
use super::chart::{Chart, chart};
use super::html::Html;
use super::log_data::clock;
use super::pieces::verb;

/// The numbers are old after this.
const STALE_MS: u64 = 5000;

/// What is shown above the charts.
#[derive(Debug, Default)]
pub struct Details {
    pub running: bool,
    pub url: Option<String>,
    pub flavor: &'static str,
    pub vector2: String,
    pub python: Option<String>,
    pub up_seconds: Option<u64>,
    pub routes: Option<usize>,
    pub features: Option<usize>,
    pub modules: Vec<String>,
    /// The line of `vector2 dev` and when it came.
    pub reload: Option<(String, u64)>,
    pub workers: Vec<u32>,
    /// Why there are no numbers, with the one step that helps.
    pub note: Option<&'static str>,
}

/// The tab and its panel. The buttons stay; the three parts are put in.
pub fn panel(html: &mut Html) {
    html.raw("<div id=\"panel-app\" class=\"panel app\" role=\"tabpanel\" aria-labelledby=\"tab-app\" hidden>");
    html.raw("<div class=\"row\">");
    for (what, words) in [("run", "Run"), ("stop", "Stop"), ("restart", "Restart")] {
        let class = if what == "run" { "main" } else { "quiet" };
        html.raw("<button type=\"button\" data-act=\"app\"").attr("class", class).attr("data-do", what);
        html.raw(">").raw(words);
        html.raw("</button>");
    }
    html.raw("<button type=\"button\" id=\"apppause\" class=\"quiet\" aria-pressed=\"false\" data-toggle=\"paused\"");
    html.raw(" data-act=\"app_pause\">Pause</button>");
    html.raw("</div><p id=\"appstate\" class=\"reader\" role=\"status\"></p><main tabindex=\"-1\" aria-label=\"App\"><section id=\"details\" tabindex=\"-1\" aria-label=\"Details\">");
    html.raw("</section><section id=\"charts\" tabindex=\"-1\" aria-label=\"Last 5 minutes\"></section>");
    html.raw("<section id=\"requests\" tabindex=\"-1\" aria-label=\"Requests\"></section></main></div>");
}

fn fact(html: &mut Html, name: &'static str, value: &str) {
    html.raw("<div class=\"fact\"><dt>").raw(name).raw("</dt><dd>").text(value).raw("</dd></div>");
}

fn span(seconds: u64) -> String {
    format!("{} h {} min {} s", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

pub fn details(all: &Details) -> Html {
    let mut html = Html::new();
    if let Some(note) = all.note {
        html.raw("<p class=\"notice\">").raw(note).raw("</p>");
    }
    let count = |value: Option<usize>| value.map_or_else(|| "-".to_owned(), |value| value.to_string());
    html.raw("<dl>");
    html.raw("<div class=\"fact\"><dt>State</dt><dd class=\"state\"><i").attr("class", if all.running { "on" } else { "off" });
    html.raw("></i>").raw(if all.running { "running" } else { "not running" }).raw("</dd></div>");
    fact(&mut html, "Address", all.url.as_deref().unwrap_or("-"));
    fact(&mut html, "Flavor", all.flavor);
    fact(&mut html, "vector2", &all.vector2);
    fact(&mut html, "Python", all.python.as_deref().unwrap_or("-"));
    let pids: Vec<String> = all.workers.iter().map(u32::to_string).collect();
    fact(&mut html, "Workers (pid)", &if pids.is_empty() { "-".into() } else { pids.join(", ") });
    fact(&mut html, "Running for", &all.up_seconds.map_or_else(|| "-".into(), span));
    fact(&mut html, "Routes", &count(all.routes));
    fact(&mut html, "Features", &count(all.features));
    fact(&mut html, "Modules", &if all.modules.is_empty() { "-".into() } else { all.modules.join(", ") });
    let reload = all.reload.as_ref().map(|(line, at)| format!("{}, {line}", clock(*at)));
    fact(&mut html, "Last reload", reload.as_deref().unwrap_or("-"));
    html.raw("</dl>");
    html
}

fn percent(value: f64) -> String {
    format!("{value:.0} %")
}

fn megabytes(value: f64) -> String {
    format!("{:.0} MB", value / f64::from(1 << 20))
}

fn number(value: f64) -> String {
    format!("{value:.0}")
}

fn rate(value: f64) -> String {
    format!("{value:.1}")
}

fn milliseconds(value: f64) -> String {
    format!("{value:.1} ms")
}

pub fn charts(data: &AppData, now_ms: u64) -> Html {
    let mut html = Html::new();
    let Some(second) = &data.second else {
        return html;
    };
    let fresh = now_ms.saturating_sub(data.heard_ms) < STALE_MS;
    let now = |value: Option<f64>| value.filter(|_| fresh);
    let totals = &data.totals;
    let cpu: Vec<_> = data.workers.iter().map(|one| &one.cpu).collect();
    let memory: Vec<_> = data.workers.iter().map(|one| &one.memory).collect();
    let all = [
        Chart { name: "CPU", lines: cpu, total: &totals.cpu, now: now(second.cpu_percent), say: percent },
        Chart {
            name: "Memory",
            lines: memory,
            total: &totals.memory,
            now: now(second.memory_bytes.map(|bytes| bytes as f64)),
            say: megabytes,
        },
        Chart { name: "Requests a second", lines: vec![&totals.rate], total: &totals.rate, now: now(Some(second.per_second)), say: rate },
        Chart { name: "Errors a second", lines: vec![&totals.errors], total: &totals.errors, now: now(Some(second.errors as f64)), say: number },
        Chart { name: "p95 time", lines: vec![&totals.p95], total: &totals.p95, now: now(second.p95_ms), say: milliseconds },
        Chart {
            name: "Requests in flight",
            lines: vec![&totals.in_flight],
            total: &totals.in_flight,
            now: now(second.in_flight.map(|count| count as f64)),
            say: number,
        },
    ];
    html.raw("<p class=\"hint\">The last 5 minutes. CPU: 100 % is one core fully used. ");
    html.raw("With several workers, one line each; the number is their sum.</p><div class=\"charts\">");
    all.iter().for_each(|one| chart(&mut html, one, now_ms));
    html.raw("</div>");
    html
}

/// The words of one request in a list, and the class that goes with them.
pub fn summary(one: &RequestLine) -> (&'static str, String) {
    let status = one.status.map_or_else(|| "-".to_owned(), |status| status.to_string());
    let text = format!(
        "{} {}  {status}  {:.1} ms{}",
        one.method.as_deref().unwrap_or("-"),
        one.route.as_deref().unwrap_or("(no route)"),
        one.time_ms,
        if one.slow { "  slow" } else { "" }
    );
    let class = match one.status {
        Some(500..) => "bad",
        _ if one.slow => "warn",
        _ => "plain",
    };
    (class, text)
}

/// One request of a list, in columns.
pub fn cells(html: &mut Html, one: &RequestLine) {
    let class = summary(one).0;
    verb(html, one.method.as_deref().unwrap_or("-"));
    html.raw(" <span class=\"path\">").text(one.route.as_deref().unwrap_or("(no route)")).raw("</span> <span");
    html.attr("class", &format!("status {class}")).raw(">");
    html.text(&one.status.map_or_else(|| "-".to_owned(), |status| status.to_string())).raw("</span> <span class=\"took\">");
    html.text(&milliseconds(one.time_ms)).raw("</span>");
    if one.slow {
        html.raw(" <span class=\"warn\">slow</span>");
    }
}

pub fn requests(data: &AppData) -> Html {
    let mut html = Html::new();
    html.raw("<h3>Requests</h3><p class=\"hint\">Pulse keeps errors and slow requests; every request only with ");
    html.raw("[pulse] sample_every = 1. A row with an id opens its lines in Logs.</p>");
    if data.requests.is_empty() {
        html.raw("<p class=\"hint\">None yet.</p>");
        return html;
    }
    html.raw("<ul>");
    for (count, one) in data.requests.iter().rev() {
        html.raw("<li>");
        match &one.request_id {
            Some(id) => {
                html.raw("<button type=\"button\" class=\"quiet row-button\" data-act=\"app_request\"");
                html.attr("data-id", id).attr("data-key", &format!("request-{count}")).raw(">");
                cells(&mut html, one);
                html.raw("</button>");
            }
            None => {
                html.raw("<span class=\"row-button\">");
                cells(&mut html, one);
                html.raw("</span>");
            }
        }
        html.raw("</li>");
    }
    html.raw("</ul>");
    html
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{Pulse, RequestLine};

    use super::{Details, details, requests};
    use crate::studio::app_data::AppData;

    #[test]
    fn names_stay_text_and_only_a_request_with_an_id_is_a_button() {
        let mut data = AppData::default();
        for id in [None, Some("\"><x>".to_owned())] {
            let request = RequestLine { route: Some("/<b>".into()), request_id: id, ..RequestLine::default() };
            data.take(Pulse { format: 1, request: Some(request), second: None }, 0);
        }
        let text = requests(&data).finish();
        assert!(!text.contains("<b>") && !text.contains("<x>"), "{text}");
        assert_eq!(text.matches("<button").count(), 1);
        let shown = details(&Details { modules: vec!["<i>".into()], ..Details::default() }).finish();
        assert!(shown.contains("not running") && !shown.contains("<i>"));
    }
}
