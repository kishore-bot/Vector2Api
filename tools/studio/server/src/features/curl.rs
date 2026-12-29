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
        text.push_str(" -H 'content-type: application/json' --data ");
        text.push_str(&quote(&sample(&body.schema).to_string(), windows));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{curl, quote};
    use crate::features::sample;

    #[test]
    fn a_path_cannot_leave_its_quotes() {
        assert_eq!(quote("a'; rm -rf ~; '", false), "'a'\\''; rm -rf ~; '\\'''");
        assert_eq!(quote("a'b\u{2019}", true), "'a''b\u{2019}\u{2019}'");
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
