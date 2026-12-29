//! The model as text: one screen, or plain lines for a pipe. No input, no
//! output: a test can read what comes back.

use std::time::Instant;

use v2_studio_format::{RequestLine, SecondLine};

use crate::clean;
use crate::model::{Model, STALE};
use crate::read::Route;

const NOT_MEASURED: &str = "jobs, events, databases, streams: not there (pulse does not measure them)";

#[derive(Clone, Copy)]
pub(crate) struct Size {
    pub width: usize,
    pub height: usize,
    pub color: bool,
}

#[derive(Clone, Copy)]
enum Tone {
    Plain,
    Head,
    Warn,
    Bad,
}

struct Screen {
    size: Size,
    lines: Vec<String>,
}

impl Screen {
    /// Cut to the width first, so a color code is never cut in half.
    fn add(&mut self, tone: Tone, text: &str) {
        if self.lines.len() >= self.size.height {
            return;
        }
        let cut: String = text.chars().take(self.size.width).collect();
        let code = match tone {
            Tone::Plain => "",
            Tone::Head => "\x1b[1m",
            Tone::Warn => "\x1b[33m",
            Tone::Bad => "\x1b[31m",
        };
        self.lines.push(match self.size.color && !code.is_empty() {
            true => format!("{code}{cut}\x1b[0m"),
            false => cut,
        });
    }

    fn left(&self) -> usize {
        self.size.height.saturating_sub(self.lines.len())
    }
}

fn ms(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:.1}"))
}

fn memory(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "not there".to_owned(), |bytes| format!("{} MB", bytes >> 20))
}

/// 100% is one core.
fn cpu(percent: Option<f64>) -> String {
    percent.map_or_else(|| "not there".to_owned(), |percent| format!("{percent:.0}% of a core"))
}

fn count(value: Option<u64>) -> String {
    value.map_or_else(|| "not there".to_owned(), |value| value.to_string())
}

/// The newest rates as signs, the highest one is `#`.
pub(crate) fn chart(rates: impl ExactSizeIterator<Item = f64> + Clone, width: usize) -> String {
    const SIGNS: &[u8] = b" .:-=+*#";
    let skip = rates.len().saturating_sub(width);
    let top = rates.clone().skip(skip).fold(0.0_f64, f64::max);
    rates
        .skip(skip)
        .map(|rate| {
            let step = match top > 0.0 && rate > 0.0 {
                true => ((rate / top * 7.0).ceil() as usize).clamp(1, 7),
                false => 0,
            };
            char::from(SIGNS[step])
        })
        .collect()
}

/// The one line that says whether the numbers can be trusted.
fn state(model: &Model, now: Instant) -> Option<(Tone, String)> {
    if let Some(format) = model.newer {
        return Some((
            Tone::Bad,
            format!("vector2 writes format {format}: update the module dashboard"),
        ));
    }
    let Some((second, heard)) = model.second.as_ref().zip(model.heard) else {
        return Some((
            Tone::Warn,
            "waiting for the first numbers of vector2 pulse ...".to_owned(),
        ));
    };
    let silent = now.saturating_duration_since(heard);
    if silent >= STALE {
        return Some((Tone::Warn, format!("STALE: no numbers for {} s", silent.as_secs())));
    }
    (second.workers == 0).then(|| {
        let text = "no running app found (same folder, same user, [pulse] enabled = true)";
        (Tone::Warn, text.to_owned())
    })
}

fn numbers(screen: &mut Screen, model: &Model, second: &SecondLine) {
    screen.add(
        Tone::Plain,
        &format!(
            "now      {:.1} requests/s   in flight {}   memory {}   CPU {}",
            second.per_second,
            count(second.in_flight),
            memory(second.memory_bytes),
            cpu(second.cpu_percent)
        ),
    );
    let tone = if second.errors > 0 { Tone::Bad } else { Tone::Plain };
    screen.add(
        tone,
        &format!(
            "second   requests {}  5xx {}  4xx {}  cancelled {}  slow {}",
            second.requests, second.errors, second.client_errors, second.cancelled, second.slow
        ),
    );
    screen.add(
        Tone::Plain,
        &format!(
            "times    p50 {} ms  p95 {} ms  p99 {} ms",
            ms(second.p50_ms),
            ms(second.p95_ms),
            ms(second.p99_ms)
        ),
    );
    screen.add(
        Tone::Plain,
        &format!(
            "open     requests {}  5xx {}  slow {}",
            model.sums.requests, model.sums.errors, model.sums.slow
        ),
    );
    let width = screen.size.width.saturating_sub(9);
    screen.add(
        Tone::Plain,
        &format!("rate     {}", chart(model.rates.iter().copied(), width)),
    );
}

fn route_row(route: &Route, name_width: usize) -> String {
    let name = clean::text(&route.route);
    let name = if name.is_empty() { "(no route)".to_owned() } else { name };
    let name: String = name.chars().take(name_width).collect();
    format!(
        "{:<7.7} {name:<name_width$} {:>9} {:>6} {:>6} {:>8} {:>8}",
        clean::text(&route.method),
        route.requests,
        route.errors,
        route.slow,
        ms(route.p95_ms),
        ms(route.p99_ms)
    )
}

fn routes(screen: &mut Screen, model: &Model, now: Instant, rows: usize) {
    let age = model
        .routes_read
        .map(|read| now.saturating_duration_since(read).as_secs());
    let title = match age {
        Some(age) => format!("routes since start, slowest p95 first ({age} s old, Enter reads again)"),
        None => "routes: not there yet (Enter reads again)".to_owned(),
    };
    screen.add(Tone::Head, &title);
    if let Some(why) = &model.routes_failed {
        screen.add(Tone::Warn, why);
    }
    let Some(found) = &model.routes else {
        return;
    };
    // Method, four numbers and the spaces take 50 columns.
    let width = screen.size.width.saturating_sub(50).clamp(10, 70);
    screen.add(
        Tone::Plain,
        &format!(
            "{:<7} {:<width$} {:>9} {:>6} {:>6} {:>8} {:>8}",
            "method", "route", "requests", "5xx", "slow", "p95 ms", "p99 ms"
        ),
    );
    for route in found.iter().take(rows) {
        screen.add(
            if route.errors > 0 { Tone::Bad } else { Tone::Plain },
            &route_row(route, width),
        );
    }
    if found.len() > rows {
        screen.add(Tone::Plain, &format!("and {} more routes", found.len() - rows));
    }
}

pub(crate) fn request(one: &RequestLine) -> String {
    let status = one.status.map_or_else(|| "-".to_owned(), |status| status.to_string());
    format!(
        "{:<7.7} {:<38.38} {status:>3} {:>9.1} ms {}{}",
        clean::text(one.method.as_deref().unwrap_or("-")),
        clean::text(one.route.as_deref().unwrap_or("(no route)")),
        one.time_ms,
        clean::text(&one.outcome),
        if one.slow { " slow" } else { "" }
    )
}

/// The whole screen, never wider or higher than `size`.
pub(crate) fn screen(model: &Model, size: Size, now: Instant) -> Vec<String> {
    let mut screen = Screen {
        size,
        lines: Vec::new(),
    };
    let workers = model.second.as_ref().map_or(0, |second| second.workers);
    screen.add(
        Tone::Head,
        &format!("Pulse  {}  {workers} worker(s)   Ctrl+C quits", model.app),
    );
    if let Some((tone, text)) = state(model, now) {
        screen.add(tone, &text);
    }
    // Without a running app there are no numbers to show, not zeros.
    if let Some(second) = model.second.as_ref().filter(|second| second.workers > 0) {
        numbers(&mut screen, model, second);
    }
    screen.add(
        Tone::Plain,
        &format!(
            "lost {}  not shown {}  dropped here {}  other lines {}",
            model.lost, model.missed, model.dropped, model.other
        ),
    );
    screen.add(Tone::Plain, NOT_MEASURED);
    if let Some(last) = model.said.back() {
        screen.add(Tone::Warn, &format!("last other line: {last}"));
    }
    screen.add(Tone::Plain, "");
    // Half of what is left for the routes, the rest for the kept requests.
    let rows = (screen.left() / 2).saturating_sub(3).max(1);
    routes(&mut screen, model, now, rows);
    screen.add(Tone::Plain, "");
    screen.add(Tone::Head, "kept requests (errors, slow and sampled ones), newest last");
    let shown = model.recent.len().min(screen.left());
    for one in model.recent.iter().skip(model.recent.len() - shown) {
        let bad = one.status.is_some_and(|status| status >= 500);
        screen.add(if bad { Tone::Bad } else { Tone::Plain }, &request(one));
    }
    screen.lines
}

/// The line of one second, for an output that is no terminal.
pub(crate) fn plain_second(second: &SecondLine, dropped: u64) -> String {
    if second.workers == 0 {
        return "no running app found".to_owned();
    }
    format!(
        "-- {:.1}/s requests {} 5xx {} slow {} p95 {} ms in flight {} memory {} CPU {} lost {} not shown {} dropped here {dropped}",
        second.per_second,
        second.requests,
        second.errors,
        second.slow,
        ms(second.p95_ms),
        count(second.in_flight),
        memory(second.memory_bytes),
        cpu(second.cpu_percent),
        second.lost,
        second.missed
    )
}

/// The routes as plain lines.
pub(crate) fn plain_routes(model: &Model, now: Instant) -> Vec<String> {
    let mut screen = Screen {
        size: Size {
            width: 100,
            height: 64,
            color: false,
        },
        lines: Vec::new(),
    };
    routes(&mut screen, model, now, 30);
    screen.lines
}

pub(crate) fn not_measured() -> &'static str {
    NOT_MEASURED
}
