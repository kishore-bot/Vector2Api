//! Times as the settings and the options say them: seconds as a number, or a text
//! such as "500ms", "30s", "5m", "2h" or "7d".

use v2_sdk::Val;

/// The seconds of a value, or `None` when it is no time.
pub(crate) fn seconds(value: &Val) -> Option<f64> {
    let seconds = match value {
        Val::Int(number) => *number as f64,
        Val::Float(number) => *number,
        Val::Text(text) => parse(text)?,
        _ => return None,
    };
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}

fn parse(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.len() > 32 {
        return None;
    }
    let at = text.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(text.len());
    let (number, unit) = text.split_at(at);
    let factor = match unit.trim() {
        "ms" => 0.001,
        "" | "s" => 1.0,
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        _ => return None,
    };
    number.parse::<f64>().ok().map(|number| number * factor)
}

/// Whole seconds, rounded up: the database takes whole seconds.
pub(crate) fn whole(seconds: f64) -> i64 {
    seconds.ceil() as i64
}

#[cfg(test)]
mod tests {
    use super::{seconds, whole};
    use v2_sdk::Val;

    #[test]
    fn texts_and_numbers_are_seconds() {
        let text = |text: &str| seconds(&Val::Text(text.into()));
        assert_eq!(text("500ms"), Some(0.5));
        assert_eq!(text("30s"), Some(30.0));
        assert_eq!(text("5m"), Some(300.0));
        assert_eq!(text("2h"), Some(7200.0));
        assert_eq!(text("1d"), Some(86400.0));
        assert_eq!(seconds(&Val::Int(3)), Some(3.0));
        assert_eq!(text("5 weeks"), None);
        assert_eq!(seconds(&Val::Int(-1)), None);
        assert_eq!(whole(0.2), 1);
    }
}
