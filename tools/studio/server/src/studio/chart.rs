//! One small chart of one fact: inline SVG with plain attributes and classes,
//! because the policy of the page allows no `style`. The time runs to the right
//! over the last 5 minutes; a line breaks where nothing was said.

use super::app_data::{SECONDS, Series};
use super::html::Html;

const HIGH: f64 = 60.0;
/// Two points further apart than this are not joined.
const GAP_MS: u64 = 3500;
/// More workers than this: only their sum is drawn.
const MOST_LINES: usize = 3;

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

fn line(html: &mut Html, series: &Series, class: &str, alone: bool, now_ms: u64, top: f64) {
    let mut part = String::new();
    let mut count = 0;
    let mut before = 0;
    let mut end = |part: &mut String, count: &mut usize| {
        // A line of one point is not drawn, so it is doubled.
        if *count == 1 {
            let again = part.clone();
            part.push_str(&again);
        }
        if alone && *count > 1 {
            // The colour under the line, down to zero.
            let ends = part.split(' ').next().zip(part.trim_end().rsplit(' ').next());
            if let Some((Some((from, _)), Some((to, _)))) = ends.map(|(a, b)| (a.split_once(','), b.split_once(','))) {
                html.raw("<polygon class=\"area\"").attr("points", &format!("{from},59 {part}{to},59")).raw("></polygon>");
            }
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

/// The drawing as words: the highest of each minute, the newest first.
fn table(html: &mut Html, chart: &Chart<'_>, lines: &[&Series], now_ms: u64) {
    html.raw("<table class=\"reader\"><caption>").raw(chart.name);
    html.raw(", highest of each minute</caption><tr><th scope=\"col\">Minutes ago</th>");
    for at in 1..=lines.len() {
        let name = if lines.len() == 1 { "Value".to_owned() } else { format!("Worker {at}") };
        html.raw("<th scope=\"col\">").text(&name).raw("</th>");
    }
    html.raw("</tr>");
    for minute in 0..SECONDS / 60 {
        html.raw("<tr><th scope=\"row\">").text(&format!("{minute} to {}", minute + 1)).raw("</th>");
        for series in lines {
            let of_minute = series.points().filter(|one| now_ms.saturating_sub(one.0) / 60_000 == minute);
            let highest = of_minute.filter_map(|one| one.1).reduce(f64::max);
            html.raw("<td>").text(&highest.map_or_else(|| "-".to_owned(), chart.say)).raw("</td>");
        }
        html.raw("</tr>");
    }
    html.raw("</table>");
}

pub fn chart(html: &mut Html, chart: &Chart<'_>, now_ms: u64) {
    let say = |value: Option<f64>| value.map_or_else(|| "-".to_owned(), chart.say);
    let highest = chart.total.highest(now_ms);
    let drawn = if chart.lines.len() > MOST_LINES { vec![chart.total] } else { chart.lines.clone() };
    let lines = drawn.iter().filter_map(|one| one.highest(now_ms));
    let top = lines.chain(highest).fold(0.0_f64, f64::max);
    // A flat line of zeros lies at the bottom.
    let top = if top > 0.0 { top } else { 1.0 };
    html.raw("<figure><figcaption><b>").raw(chart.name).raw("</b> <span class=\"reader\">now </span><strong>");
    html.text(&say(chart.now)).raw("</strong> <span class=\"hint\">highest ").text(&say(highest)).raw("</span></figcaption>");
    html.raw("<svg viewBox=\"0 0 300 60\" preserveAspectRatio=\"none\" aria-hidden=\"true\"");
    html.raw("><line class=\"axis\" x1=\"0\" y1=\"59\" x2=\"300\" y2=\"59\"></line>");
    for (at, series) in drawn.iter().enumerate() {
        line(html, series, &format!("series-{at}"), drawn.len() == 1, now_ms, top);
    }
    html.raw("</svg>");
    table(html, chart, &drawn, now_ms);
    html.raw("</figure>");
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{Pulse, SecondLine};

    use super::{Chart, chart};
    use crate::studio::app_data::AppData;
    use crate::studio::html::Html;

    #[test]
    fn with_more_than_three_workers_only_the_sum_is_drawn() {
        let mut data = AppData::default();
        let second = SecondLine { workers: 1, p95_ms: Some(1.0), ..SecondLine::default() };
        data.take(Pulse { format: 1, second: Some(second), request: None }, 1000);
        let one = &data.totals.p95;
        let drawn = Chart { name: "CPU", lines: vec![one; 4], total: one, now: None, say: |value| value.to_string() };
        let mut html = Html::new();
        chart(&mut html, &drawn, 1000);
        assert_eq!(html.finish().matches("<polyline").count(), 1);
    }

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
        assert!(!text.contains("style=") && text.contains("<strong>2.0 ms</strong> <span class=\"hint\">highest 4.0 ms</span>"));
        assert!(text.contains("aria-hidden=\"true\"") && text.contains("<td>4.0 ms</td>"), "{text}");
    }
}
