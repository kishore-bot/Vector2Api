//! What the output shows for one line of `vector2 pulse --follow --json`. The
//! tests of the module `pulse` compile this file too, so both sides stay alike.

use v2_studio_format::Pulse;

use crate::read::{self, Refused};

#[derive(Debug, PartialEq, Eq)]
pub enum Shown {
    /// A line for the output.
    Log(String),
    /// The line cannot be shown: say this once.
    Wrong(String),
    /// A line that the app printed itself.
    Nothing,
}

pub fn shown(line: &str) -> Shown {
    match read::answer::<Pulse>(line) {
        Ok(pulse) => text(&pulse).map_or_else(
            || {
                Shown::Wrong(
                    "vector2 pulse wrote a line with no request and no second, so it is not shown. \
                     Update this extension and vector2 in .venv to versions that fit"
                        .to_string(),
                )
            },
            Shown::Log,
        ),
        Err(Refused::TooOld) => Shown::Nothing,
        Err(refused) => Shown::Wrong(refused.text("pulse")),
    }
}

fn text(pulse: &Pulse) -> Option<String> {
    if let Some(request) = &pulse.request {
        let status = request
            .status
            .map_or_else(|| "-".to_string(), |s| s.to_string());
        let method = request.method.as_deref().unwrap_or("-");
        let route = request.route.as_deref().unwrap_or("(no route)");
        let slow = if request.slow { " slow" } else { "" };
        return Some(format!(
            "{status}  {method} {route}  {:.1} ms  {}{slow}",
            request.time_ms, request.outcome
        ));
    }
    let second = pulse.second.as_ref()?;
    let mut text = format!(
        "1 s: {} requests, {} errors, {} slow",
        second.requests, second.errors, second.slow
    );
    if let Some(now) = second.in_flight {
        text.push_str(&format!(", {now} in flight"));
    }
    if let Some(p99) = second.p99_ms {
        text.push_str(&format!("  p99 {p99:.1} ms"));
    }
    if let Some(bytes) = second.memory_bytes {
        text.push_str(&format!("  {} MB", bytes >> 20));
    }
    if let Some(percent) = second.cpu_percent {
        text.push_str(&format!("  CPU {percent:.0}%"));
    }
    if second.lost > 0 {
        text.push_str(&format!("  {} records lost", second.lost));
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::{Shown, shown};

    #[test]
    fn a_line_that_cannot_be_shown_is_said_so() {
        let wrong = |line| matches!(shown(line), Shown::Wrong(_));
        assert!(wrong(r#"{"format":1,"type":"second","requests":3}"#), "no known part");
        assert!(wrong(r#"{"format":2,"second":{"requests":3}}"#), "a newer format");
        assert!(wrong(r#"{"format":1,"second":{"requests":"many"}}"#), "broken");
        assert_eq!(shown("loading the app"), Shown::Nothing);
        let line = r#"{"format":1,"second":{"requests":3,"in_flight":2,"memory_bytes":2097152}}"#;
        assert_eq!(
            shown(line),
            Shown::Log("1 s: 3 requests, 0 errors, 0 slow, 2 in flight  2 MB".into())
        );
    }
}
