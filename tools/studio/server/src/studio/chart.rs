//! One small chart of one fact: inline SVG with plain attributes and classes,
//! because the policy of the page allows no `style`. The time runs to the right
//! over the last 5 minutes; a line breaks where nothing was said.

use super::app_data::{SECONDS, Series};
use super::html::Html;

const HIGH: f64 = 60.0;
/// Two points further apart than this are not joined.
const GAP_MS: u64 = 3500;
const COLOURS: usize = 4;

pub struct Chart<'a> {
    pub name: &'static str,
    /// One for each worker, or one for all.
    pub lines: Vec<&'a Series>,
    /// The sum over time, for the highest value.
    pub total: &'a Series,
    pub now: Option<f64>,
    /// The number as words, with its unit.
    pub say: fn(f64) -> String,
}

fn place(at_ms: u64, value: f64, now_ms: u64, top: f64) -> Option<String> {
    let old = now_ms.saturating_sub(at_ms) as f64 / 1000.0;
    let x = SECONDS as f64 - old;
    let y = HIGH - 1.0 - value / top * (HIGH - 4.0);
    (x >= 0.0).then(|| format!("{x:.1},{y:.1} "))
}

fn line(html: &mut Html, series: &Series, class: &str, now_ms: u64, top: f64) {
    let mut part = String::new();
    let mut count = 0;
    let mut before = 0;
    let mut end = |part: &mut String, count: &mut usize| {
        // A line of one point is not drawn, so it is doubled.
        if *count == 1 {
            let again = part.clone();
            part.push_str(&again);
        }
        if !part.is_empty() {
            html.raw("<polyline").attr("class", class).attr("points", part.trim_end()).raw("></polyline>");
        }
        part.clear();
        *count = 0;
    };
    for (at_ms, value) in series.points() {
        if at_ms.saturating_sub(before) > GAP_MS {
            end(&mut part, &mut count);
        }
        before = at_ms;
        match value.and_then(|value| place(at_ms, value, now_ms, top)) {
            Some(point) => {
                part.push_str(&point);
                count += 1;
            }
            None => end(&mut part, &mut count),
        }
    }
    end(&mut part, &mut count);
}

pub fn chart(html: &mut Html, chart: &Chart<'_>, now_ms: u64) {
    let say = |value: Option<f64>| value.map_or_else(|| "-".to_owned(), chart.say);
    let highest = chart.total.highest(now_ms);
    let lines = chart.lines.iter().filter_map(|one| one.highest(now_ms));
    let top = lines.chain(highest).fold(0.0_f64, f64::max);
    // A flat line of zeros lies at the bottom.
    let top = if top > 0.0 { top } else { 1.0 };
    let words = format!("now {}, highest {}", say(chart.now), say(highest));
    html.raw("<figure><figcaption><b>").raw(chart.name).raw("</b> ").text(&words).raw("</figcaption>");
    html.raw("<svg viewBox=\"0 0 300 60\" preserveAspectRatio=\"none\" role=\"img\"");
    html.attr("aria-label", &format!("{}, the last 5 minutes: {words}", chart.name));
    html.raw("><line class=\"axis\" x1=\"0\" y1=\"59\" x2=\"300\" y2=\"59\"></line>");
    for (at, series) in chart.lines.iter().enumerate() {
        line(html, series, &format!("series-{}", at % COLOURS), now_ms, top);
    }
    html.raw("</svg></figure>");
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{Pulse, SecondLine};

    use super::{Chart, chart};
    use crate::studio::app_data::AppData;
    use crate::studio::html::Html;

    #[test]
    fn the_line_breaks_at_a_gap_and_has_no_style() {
        let mut data = AppData::default();
        for (at, p95) in [(1, Some(1.0)), (2, Some(2.0)), (3, None), (4, Some(4.0)), (20, Some(2.0)), (21, Some(2.0))] {
            let second = SecondLine { workers: 1, p95_ms: p95, ..SecondLine::default() };
            data.take(Pulse { format: 1, second: Some(second), request: None }, at * 1000);
        }
        let mut html = Html::new();
        let drawn = Chart {
            name: "p95",
            lines: vec![&data.totals.p95],
            total: &data.totals.p95,
            now: Some(2.0),
            say: |value| format!("{value:.1} ms"),
        };
        chart(&mut html, &drawn, 21_000);
        let text = html.finish();
        assert_eq!(text.matches("<polyline").count(), 3, "{text}");
        assert!(!text.contains("style=") && text.contains("now 2.0 ms, highest 4.0 ms"));
    }
}
