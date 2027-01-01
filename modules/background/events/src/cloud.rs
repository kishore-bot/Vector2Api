//! The CloudEvents 1.0 form of a stored event (JSON format, structured mode), as
//! version 1.0.0 made it. Brokers send this.

use v2_db_use::Time;

/// The media type of the text of [`envelope`].
pub(crate) const STRUCTURED: &str = "application/cloudevents+json";

/// `data` is the stored JSON and goes in as it is.
pub(crate) fn envelope(id: &str, kind: &str, source: &str, made: Time, data: &str) -> String {
    let text = |value: &str| serde_json::Value::from(value).to_string();
    let time = jiff::Timestamp::from_microsecond(made.0).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    format!(
        "{{\"specversion\":\"1.0\",\"id\":{},\"source\":{},\"type\":{},\"time\":\"{}\",\
         \"datacontenttype\":\"application/json\",\"data\":{data}}}",
        text(id),
        text(source),
        text(kind),
        time.strftime("%Y-%m-%dT%H:%M:%S%.6f+00:00"),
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

    #[test]
    fn the_time_has_six_digits_and_a_written_offset() {
        for (micros, wanted) in [
            (0, "1970-01-01T00:00:00.000000+00:00"),
            (1, "1970-01-01T00:00:00.000001+00:00"),
            (1_234_567, "1970-01-01T00:00:01.234567+00:00"),
            (-1, "1969-12-31T23:59:59.999999+00:00"),
            (1_835_395_200_123_000, "2028-02-29T00:00:00.123000+00:00"),
            (253_402_207_199_999_999, "9999-12-30T21:59:59.999999+00:00"),
            (-62_135_596_800_000_000, "0001-01-01T00:00:00.000000+00:00"),
            // Past what `jiff` holds (the last day and two hours of the year 9999): 1970.
            // A time here is the moment an event was made, never one an app chooses.
            (i64::MAX, "1970-01-01T00:00:00.000000+00:00"),
        ] {
            let made = envelope("e", "k", "s", Time(micros), "null");
            assert!(made.contains(&format!("\"time\":\"{wanted}\"")), "{micros}: {made}");
        }
    }
}
