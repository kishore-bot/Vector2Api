//! The form of a fuzz case. The case holds its values under `$form`, made from
//! the schema of the form like any other input; here they become the body, a
//! file from the text that the case made for it.

use serde_json::{Map, Value as Json};

/// The name of the form among the properties of a case. No parameter has it.
pub(crate) const FORM: &str = "$form";

/// Not in any made value: they hold no line of this form.
const BOUNDARY: &str = "vector2-fuzz-7f3a9c1e5b2d48a0";

/// The first bytes of each type that `Types(..)` knows, so that a case also
/// gets past the check of the type.
fn magic(media: &str) -> &'static [u8] {
    match media {
        "image/png" => b"\x89PNG\r\n\x1a\n",
        "image/jpeg" => b"\xff\xd8\xff\xe0",
        "image/gif" => b"GIF89a",
        "image/webp" => b"RIFF\0\0\0\0WEBP",
        "application/pdf" => b"%PDF-1.7\n",
        "application/zip" => b"PK\x03\x04",
        "application/gzip" => b"\x1f\x8b\x08",
        "video/mp4" => b"\0\0\0\x18ftypmp42",
        "video/webm" => b"\x1a\x45\xdf\xa3",
        "audio/wav" => b"RIFF\0\0\0\0WAVE",
        "audio/ogg" => b"OggS\0",
        _ => b"",
    }
}

/// The schema of the input with that of the form added under [`FORM`].
pub(crate) fn with_form(mut input: Json, places: &str) -> Json {
    let places: Json = serde_json::from_str(places).unwrap_or_default();
    let Some(form) = places.get(FORM) else { return input };
    input["properties"][FORM] = form.clone();
    match input["required"].as_array_mut() {
        Some(required) => required.push(FORM.into()),
        None => input["required"] = serde_json::json!([FORM]),
    }
    input
}

/// The input schema of a route as the run makes its cases, as JSON text.
pub(crate) fn input_of(input: &str, places: &str) -> String {
    match serde_json::from_str(input) {
        Ok(schema) => with_form(schema, places).to_string(),
        Err(_) => input.to_owned(),
    }
}

fn text(value: &Json) -> Vec<u8> {
    match value {
        Json::String(text) => text.clone().into_bytes(),
        Json::Null => Vec::new(),
        other => other.to_string().into_bytes(),
    }
}

fn part(body: &mut Vec<u8>, name: &str, file: bool, content: &[u8]) {
    let name = name.replace('"', "%22").replace(['\r', '\n'], " ");
    body.extend_from_slice(format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"").as_bytes());
    if file {
        body.extend_from_slice(b"; filename=\"fuzz.bin\"");
    }
    body.extend_from_slice(b"\r\n\r\n");
    body.extend_from_slice(content);
    body.extend_from_slice(b"\r\n");
}

/// The content type and the body of the values `given` for a form of `schema`.
pub(crate) fn body(given: &Map<String, Json>, schema: &Json) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    for (name, value) in given {
        let property = &schema["properties"][name];
        let one = match property["type"] == "array" {
            true => &property["items"],
            false => property,
        };
        let file = one["format"] == "binary";
        let items = match value {
            Json::Array(items) => items.iter().collect(),
            Json::Null => Vec::new(),
            other => vec![other],
        };
        for item in items {
            let mut content = text(item);
            if file {
                let start = magic(one["contentMediaType"].as_str().unwrap_or_default());
                content.splice(0..0, start.iter().copied());
            }
            part(&mut body, name, file, &content);
        }
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_case_of_a_form_becomes_its_parts() {
        let places = r#"{"$form":{"type":"object","properties":{"tags":{"type":"array","items":{"type":"string"}},"photo":{"type":"string","format":"binary","contentMediaType":"image/png"}},"required":["photo"]}}"#;
        let input = with_form(json!({"properties": {}}), places);
        assert_eq!(input["required"], json!(["$form"]));
        assert_eq!(with_form(json!({"a": 1}), "{}"), json!({"a": 1}));
        let given = json!({"tags": ["a", "b"], "photo": "x"});
        let (kind, made) = body(given.as_object().unwrap(), &input["properties"][FORM]);
        assert!(kind.starts_with("multipart/form-data; boundary="));
        let written = String::from_utf8_lossy(&made);
        assert_eq!(written.matches("name=\"tags\"").count(), 2);
        assert!(written.contains("name=\"photo\"; filename=\"fuzz.bin\""));
        assert!(made.windows(9).any(|one| one == b"\x89PNG\r\n\x1a\nx"));
    }
}
