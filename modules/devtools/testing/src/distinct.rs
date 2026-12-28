//! The items of a `set[T]` in a made request. The same value twice is refused
//! before the handler, so a made list must not repeat one.

use serde_json::{Value, json};

/// Changes each item that stands earlier in the list, when the list is a set.
/// One that cannot be made different, such as a third `bool`, is left out.
pub(crate) fn distinct(schema: &Value, items: Vec<Value>) -> Vec<Value> {
    if schema["uniqueItems"] != true {
        return items;
    }
    let mut made: Vec<Value> = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let one = match made.contains(&item) {
            true => other(&schema["items"], &item, index),
            false => item,
        };
        if !made.contains(&one) {
            made.push(one);
        }
    }
    made
}

/// Another value of the same kind as `item`, one for each `index`.
fn other(schema: &Value, item: &Value, index: usize) -> Value {
    if let Some(choices) = schema["enum"].as_array().filter(|choices| !choices.is_empty()) {
        return choices[index % choices.len()].clone();
    }
    let step = i64::try_from(index).unwrap_or(0);
    match item {
        Value::Bool(flag) => json!(!flag),
        Value::Number(number) => match number.as_i64() {
            Some(number) => json!(number.saturating_add(step)),
            None => json!(number.as_f64().unwrap_or(0.0) + step as f64),
        },
        Value::String(text) => {
            let (minute, second) = (index / 60 % 60, index % 60);
            Value::String(match schema["format"].as_str() {
                Some("date") => format!("2030-{:02}-{:02}", 1 + index / 28 % 12, 1 + index % 28),
                Some("date-time") => format!("2030-01-02T00:{minute:02}:{second:02}Z"),
                Some("time-local") => format!("00:{minute:02}:{second:02}"),
                Some("iso8601-duration") => format!("PT{}S", index + 2),
                Some("uuid") => format!("00000000-0000-4000-8000-{index:012}"),
                // The same length, so that the limits of the text still hold.
                _ => {
                    let digits = index.to_string();
                    let keep = text.chars().count().saturating_sub(digits.len());
                    text.chars().take(keep).chain(digits.chars()).collect()
                }
            })
        }
        _ => item.clone(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::distinct;

    #[test]
    fn the_items_of_a_set_are_all_different() {
        for (items, item) in [
            (json!({"type": "integer"}), json!(1)),
            (json!({"type": "string"}), json!("aaaa")),
            (json!({"type": "string", "format": "time-local"}), json!("00:00:00")),
            (json!({"enum": ["a", "b", "c"]}), json!("a")),
        ] {
            let schema = json!({"type": "array", "uniqueItems": true, "items": items});
            let made = distinct(&schema, vec![item; 3]);
            assert_eq!(made.len(), 3, "{made:?}");
            assert!(made.iter().enumerate().all(|(at, one)| !made[..at].contains(one)), "{made:?}");
        }
        let flags = json!({"type": "array", "uniqueItems": true, "items": {"type": "boolean"}});
        assert_eq!(distinct(&flags, vec![Value::Bool(true); 3]).len(), 2);
        let plain = json!({"type": "array"});
        assert_eq!(distinct(&plain, vec![json!(1); 3]).len(), 3);
    }
}
