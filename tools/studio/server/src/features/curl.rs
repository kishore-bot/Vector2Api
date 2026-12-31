//! Copy as curl. The text is pasted into a shell, so every value from the
//! project is quoted. The token stays the variable `VECTOR_TOKEN`.

use v2_studio_format::{In, Route};

use crate::studio::sample_body::sample;

/// One value between single quotes, as `sh` or PowerShell read it.
fn quote(text: &str, windows: bool) -> String {
    let inner = if windows {
        // PowerShell also ends a text at the typographic quotes.
        text.chars()
            .flat_map(|c| {
                let twice = matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}');
                std::iter::repeat_n(c, if twice { 2 } else { 1 })
            })
            .collect()
    } else {
        text.replace('\'', "'\\''")
    };
    format!("'{inner}'")
}

/// JSON with every other character written as `\uXXXX`: PowerShell 5.1 sends
/// text to a program as ASCII.
fn ascii(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for one in json.chars() {
        if one.is_ascii() {
            out.push(one);
            continue;
        }
        for unit in one.encode_utf16(&mut [0; 2]) {
            out.push_str(&format!("\\u{unit:04x}"));
        }
    }
    out
}

pub fn curl(route: &Route, base: &str, certificate: Option<&str>, windows: bool) -> String {
    let program = if windows { "curl.exe" } else { "curl" };
    let url = format!("{}{}", base.trim_end_matches('/'), route.path);
    let method: String = route
        .method
        .chars()
        .filter(char::is_ascii_uppercase)
        .collect();
    let mut text = format!("{program} --globoff -X {method} {}", quote(&url, windows));
    if let Some(file) = certificate {
        text.push_str(&format!(" --cacert {}", quote(file, windows)));
    }
    if !route.public {
        let name = if windows {
            "$env:VECTOR_TOKEN"
        } else {
            "$VECTOR_TOKEN"
        };
        text.push_str(&format!(" -H \"Authorization: Bearer {name}\""));
    }
    for param in route.input.iter().filter(|p| p.required) {
        match param.place {
            In::Header => {
                text.push_str(&format!(" -H {}", quote(&format!("{}: value", param.name), windows)));
            }
            In::Cookie => {
                text.push_str(&format!(" --cookie {}", quote(&format!("{}=value", param.name), windows)));
            }
            _ => {}
        }
    }
    if let Some(body) = route.input.iter().find(|p| p.place == In::Body) {
        let json = sample(&body.schema).to_string();
        text.push_str(" -H 'content-type: application/json' ");
        if windows {
            text.push_str("--data-binary '@-'");
            text = format!("{} | {text}", quote(&ascii(&json), windows));
        } else {
            text.push_str("--data ");
            text.push_str(&quote(&json, windows));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{ascii, curl, quote};
    use crate::features::sample;

    #[test]
    fn a_path_cannot_leave_its_quotes() {
        assert_eq!(quote("a'; rm -rf ~; '", false), "'a'\\''; rm -rf ~; '\\'''");
        assert_eq!(quote("a'b\u{2019}", true), "'a''b\u{2019}\u{2019}'");
    }

    /// PowerShell 5.1 takes the double quotes out of an argument of a program,
    /// so the body goes on standard input, as plain ASCII.
    #[test]
    fn a_body_in_powershell_is_not_an_argument() {
        let explain = sample::explain();
        let text = curl(&explain.routes[0], "https://localhost:8443/", None, true);
        assert!(text.starts_with("'{"), "{text}");
        assert!(text.contains("}' | curl.exe --globoff -X POST"), "{text}");
        assert!(text.ends_with("--data-binary '@-'"), "{text}");
        assert_eq!(ascii("{\"name\":\"a\u{e9}\u{1f600}\"}"), "{\"name\":\"a\\u00e9\\ud83d\\ude00\"}");
    }

    #[test]
    fn the_token_is_a_variable() {
        let explain = sample::explain();
        let text = curl(&explain.routes[0], "https://localhost:8443/", None, false);
        assert!(text.contains("-X POST 'https://localhost:8443/orders'"));
        assert!(text.contains("Bearer $VECTOR_TOKEN"));
        assert!(text.contains("--data '{"));
    }
}
