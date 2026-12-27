//! The CloudEvents 1.0 form of a stored event (JSON format, structured mode), as
//! version 1.0.0 made it. Brokers send this.

use v2_db_use::Time;

/// The media type of the text of [`envelope`].
pub(crate) const STRUCTURED: &str = "application/cloudevents+json";

/// `data` is the stored JSON and goes in as it is.
pub(crate) fn envelope(id: &str, kind: &str, source: &str, made: Time, data: &str) -> String {
    let text = |value: &str| serde_json::Value::from(value).to_string();
    let time = chrono::DateTime::from_timestamp_micros(made.0).unwrap_or_default();
    format!(
        "{{\"specversion\":\"1.0\",\"id\":{},\"source\":{},\"type\":{},\"time\":\"{}\",\
         \"datacontenttype\":\"application/json\",\"data\":{data}}}",
        text(id),
        text(source),
        text(kind),
        time.format("%Y-%m-%dT%H:%M:%S%.6f+00:00"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_is_json_with_the_four_needed_fields() {
        let made = envelope("e1", "Paid", "vector2", Time(1_000_000), r#"{"order":1}"#);
        let found: serde_json::Value = serde_json::from_str(&made).expect("JSON");
        assert_eq!(found["specversion"], "1.0");
        assert_eq!(found["type"], "Paid");
        assert_eq!(found["data"]["order"], 1);
        assert_eq!(found["time"], "1970-01-01T00:00:01.000000+00:00");
    }
}
