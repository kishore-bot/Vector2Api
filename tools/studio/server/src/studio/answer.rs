//! The answer of one call: status, time, headers and body.

use v2_studio_format::Call;

use super::html::Html;
use crate::safety::token::Token;

const MAX_SHOWN: usize = 200_000;

/// A message in place of an answer.
pub fn notice(text: &str) -> Html {
    let mut html = Html::new();
    html.raw("<p class=\"notice\">").text(text).raw("</p>");
    html
}

fn class(status: u16) -> &'static str {
    match status {
        200..=299 => "good",
        400..=499 => "warn",
        500..=599 => "bad",
        _ => "plain",
    }
}

/// The token is taken out of everything, should the app send it back.
pub fn answer(call: &Call, token: Option<&Token>) -> Html {
    let hide = |text: &str| token.map_or_else(|| text.to_string(), |token| token.hide(text));
    if let Some(error) = &call.error {
        return notice(&hide(error));
    }
    let mut html = Html::new();
    html.raw("<h2><span")
        .attr("class", class(call.status))
        .raw(">")
        .number(call.status);
    html.raw("</span> <span class=\"hint\">")
        .text(&format!("{:.1} ms", call.time_ms))
        .raw("</span></h2>");
    html.raw("<details><summary>Headers</summary><dl>");
    for header in &call.headers {
        html.raw("<dt>")
            .text(&hide(&header.name))
            .raw("</dt><dd>")
            .text(&hide(&header.value))
            .raw("</dd>");
    }
    html.raw("</dl></details>");
    let body = hide(&call.body);
    let pretty = serde_json::from_str::<serde_json::Value>(&body)
        .and_then(|value| serde_json::to_string_pretty(&value));
    let mut shown = pretty.unwrap_or(body);
    let mut cut = call.cut;
    if shown.len() > MAX_SHOWN {
        let end = (0..=MAX_SHOWN)
            .rev()
            .find(|at| shown.is_char_boundary(*at))
            .unwrap_or(0);
        shown.truncate(end);
        cut = true;
    }
    html.raw("<pre tabindex=\"0\" aria-label=\"Body\">")
        .text(&shown)
        .raw("</pre>");
    if cut {
        html.raw("<p class=\"hint\">The body is cut.</p>");
    }
    html
}

#[cfg(test)]
mod tests {
    use v2_studio_format::Call;

    use super::answer;
    use crate::safety::token::Token;

    #[test]
    fn the_answer_is_escaped_and_holds_no_token() {
        let call: Call = serde_json::from_str(
            r#"{"format":1,"status":401,"time_ms":1.5,"body":"<b>s3cret</b>",
                "headers":[{"name":"x","value":"s3cret"}]}"#,
        )
        .expect("sample");
        let token = Token::new("s3cret".into()).expect("token");
        let text = answer(&call, Some(&token)).finish();
        assert!(!text.contains("s3cret") && !text.contains("<b>"), "{text}");
        assert!(text.contains("class=\"warn\">401"));
    }
}
