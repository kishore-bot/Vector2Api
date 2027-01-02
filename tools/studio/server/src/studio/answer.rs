//! The answer of one call: status, time, headers and body.

use v2_studio_format::{Call, Step};

use super::html::Html;
use crate::safety::token::Token;

const MAX_SHOWN: usize = 200_000;

/// Headers whose value logs a caller in. It is not shown, whoever sent it.
const LOGIN: [&str; 4] = ["set-cookie", "authorization", "proxy-authorization", "cookie"];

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

/// What the request passed, and what refused it.
fn way(html: &mut Html, steps: &[Step], hide: &dyn Fn(&str) -> String) {
    if steps.is_empty() {
        return;
    }
    html.raw("<table class=\"parts way\" aria-label=\"The way of the request\">");
    html.raw("<tr><th scope=\"col\">Step</th><th scope=\"col\">Result</th>");
    html.raw("<th scope=\"col\">What</th><th scope=\"col\">ms</th></tr>");
    for step in steps {
        let (class, word) = match (step.ok, step.step.as_str()) {
            (true, _) => ("good", "ok"),
            (false, "handler") => ("bad", "failed"),
            (false, _) => ("warn", "refused"),
        };
        html.raw(if step.ok { "<tr>" } else { "<tr class=\"stopped\">" });
        html.raw("<th scope=\"row\">").text(&hide(&step.step));
        html.raw("</th><td").attr("class", class).raw(">").text(word);
        html.raw("</td><td class=\"said\">").text(&hide(&step.said));
        html.raw("</td><td>").text(&format!("{:.2}", step.ms)).raw("</td></tr>");
    }
    html.raw("</table>");
    if steps.last().is_some_and(|last| !last.ok && last.step != "handler") {
        html.raw("<p class=\"warn\">The handler was not reached.</p>");
    }
}

/// The token is taken out of everything, should the app send it back. `again`: the
/// route of the call, when the debugger can stop in it.
pub fn answer(call: &Call, token: Option<&Token>, again: Option<&str>) -> Html {
    let hide = |text: &str| token.map_or_else(|| text.to_string(), |token| token.hide(text));
    if let Some(error) = &call.error {
        return notice(&hide(error));
    }
    let mut html = Html::new();
    html.raw("<div class=\"row\"><h2><span")
        .attr("class", class(call.status))
        .raw(">")
        .number(call.status);
    html.raw("</span> <span class=\"hint\">")
        .text(&format!("{:.1} ms", call.time_ms))
        .raw("</span></h2>");
    // Only when the call got to the handler: else a breakpoint is never reached.
    let reached = call.way.last().is_some_and(|last| last.step == "handler");
    if let Some(route) = again.filter(|_| reached && call.status >= 400) {
        html.raw("<button type=\"button\" data-act=\"debug_again\"")
            .attr("data-route", route)
            .raw(" title=\"Stops in the handler and sends the same call again\">Debug again</button>");
    }
    html.raw("</div>");
    way(&mut html, &call.way, &hide);
    html.raw("<details><summary>Headers</summary><dl>");
    for header in &call.headers {
        html.raw("<dt>")
            .text(&hide(&header.name))
            .raw("</dt><dd>")
            .text(&match LOGIN.iter().any(|name| header.name.eq_ignore_ascii_case(name)) {
                true => "[hidden]".to_owned(),
                false => hide(&header.value),
            })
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
        let text = answer(&call, Some(&token), None).finish();
        assert!(!text.contains("s3cret") && !text.contains("<b>"), "{text}");
        assert!(text.contains("class=\"warn\">401"));
    }

    #[test]
    fn a_header_that_carries_a_login_is_not_shown() {
        let names = ["Set-Cookie", "authorization", "Proxy-Authorization", "COOKIE"];
        let headers: Vec<String> =
            names.iter().map(|name| format!(r#"{{"name":"{name}","value":"k3pt-{name}"}}"#)).collect();
        let call = format!(
            r#"{{"format":1,"status":200,"headers":[{},{{"name":"x-shop","value":"open"}}]}}"#,
            headers.join(",")
        );
        let call: Call = serde_json::from_str(&call).expect("sample");
        let text = answer(&call, None, None).finish();
        assert!(!text.contains("k3pt"), "{text}");
        for name in names {
            assert!(text.contains(&format!("<dt>{name}</dt><dd>[hidden]</dd>")), "{name}: {text}");
        }
        assert!(text.contains("<dd>open</dd>"), "{text}");
    }

    fn shown(status: u16, way: &str, again: Option<&str>) -> String {
        let call = format!(r#"{{"format":1,"status":{status},"way":[{way}]}}"#);
        let call: Call = serde_json::from_str(&call).expect("sample");
        let token = Token::new("s3cret".into()).expect("token");
        answer(&call, Some(&token), again).finish()
    }

    const LOGIN: &str = r#"{"step":"login","ok":true,"said":"<b>s3cret</b>","ms":0.456}"#;
    const REFUSED: &str = r#"{"step":"permission","ok":false,"said":"E_FORBIDDEN","ms":0.01}"#;
    const FAILED: &str = r#"{"step":"handler","ok":false,"said":"E_BOOM","ms":3}"#;

    #[test]
    fn the_way_is_a_table_that_is_escaped_and_holds_no_token() {
        let text = shown(403, &format!("{LOGIN},{REFUSED}"), Some("POST /orders"));
        assert!(!text.contains("s3cret") && !text.contains("<b>s"), "{text}");
        assert!(text.contains("&lt;b&gt;") && text.contains("0.46") && text.contains("0.01"), "{text}");
        assert!(text.contains("class=\"warn\">refused") && text.contains(">ok<"), "{text}");
        assert!(text.contains("The handler was not reached."), "{text}");
        assert!(!text.contains("debug_again"), "a breakpoint would never be reached: {text}");
        assert!(text.find("</h2>") < text.find("permission") && text.find("permission") < text.find("Headers"));
    }

    #[test]
    fn debug_again_is_offered_when_the_call_failed_in_the_handler() {
        let way = format!("{LOGIN},{FAILED}");
        let text = shown(500, &way, Some("POST /orders/\"x"));
        assert!(text.contains("data-act=\"debug_again\"") && text.contains("data-route=\"POST /orders/&quot;x\""), "{text}");
        assert!(text.contains("class=\"bad\">failed") && !text.contains("not reached"), "{text}");
        assert!(!shown(500, &way, None).contains("debug_again"), "no debugger");
        let fine = r#"{"step":"handler","ok":true,"ms":1}"#;
        assert!(!shown(200, fine, Some("r")).contains("debug_again"), "nothing failed");
    }

    #[test]
    fn without_a_way_nothing_is_added() {
        let text = shown(500, "", Some("r"));
        assert!(!text.contains("<table") && !text.contains("debug_again") && !text.contains("not reached"), "{text}");
    }
}
