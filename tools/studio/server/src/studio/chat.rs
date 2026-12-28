//! The assistant of the tab "Advisor". The model's words are shown as text; only
//! code blocks and lists get a form, made here. Nothing becomes a link.

use super::html::Html;

/// Starting questions about the whole app.
const STARTS: [(&str, &str); 4] = [
    ("What does check say?", "What does the check say? The most important first."),
    ("Open routes", "Which routes are open to everybody, and is that right?"),
    ("Slow routes", "Which routes may be slow, and why?"),
    ("Next step", "What should I do next in this app?"),
];

/// Paragraphs, lists and fenced code of an answer.
pub fn formatted(html: &mut Html, text: &str) {
    let mut code = false;
    let mut list = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if std::mem::take(&mut list) {
                html.raw("</ul>");
            }
            code = !code;
            html.raw(if code { "<pre>" } else { "</pre>" });
            continue;
        }
        if code {
            html.text(line).raw("\n");
            continue;
        }
        let trimmed = line.trim_start();
        let number = trimmed.split_once(". ").filter(|(start, _)| {
            !start.is_empty() && start.len() < 3 && start.bytes().all(|byte| byte.is_ascii_digit())
        });
        let item = ["- ", "* "].iter().find_map(|mark| trimmed.strip_prefix(mark));
        match item.or(number.map(|(_, rest)| rest)) {
            Some(item) => {
                if !std::mem::replace(&mut list, true) {
                    html.raw("<ul>");
                }
                html.raw("<li>").text(item).raw("</li>");
            }
            None => {
                if std::mem::take(&mut list) {
                    html.raw("</ul>");
                }
                if !trimmed.is_empty() {
                    html.raw("<p>").text(line).raw("</p>");
                }
            }
        }
    }
    if list {
        html.raw("</ul>");
    }
    if code {
        html.raw("</pre>");
    }
}

/// The answered questions, the oldest first.
pub fn talk(turns: &[(String, String)]) -> Html {
    let mut html = Html::new();
    for (who, text) in turns {
        if who == "user" {
            html.raw("<h4>You</h4><p class=\"said\">").text(text).raw("</p>");
        } else {
            html.raw("<h4>AI</h4>");
            formatted(&mut html, text);
        }
    }
    html
}

/// What is coming, or what would be sent.
pub fn live(asked: Option<&(String, String)>, sent: Option<&str>) -> Html {
    let mut html = Html::new();
    if let Some((question, answer)) = asked {
        html.raw("<h4>You</h4><p class=\"said\">").text(question).raw("</p><h4>AI</h4>");
        formatted(&mut html, answer);
        html.raw("<p class=\"hint\">Answering...</p>");
    }
    if let Some(sent) = sent {
        html.raw("<h4>What would be sent. Nothing was sent.</h4><pre>").text(sent).raw("</pre>");
    }
    html
}

fn button(html: &mut Html, act: &'static str, key: &str, words: &'static str, off: bool) {
    html.raw("<button type=\"button\"").attr("data-act", act).attr("data-key", key);
    if off {
        html.raw(" disabled");
    }
    html.raw(">").raw(words).raw("</button>");
}

fn ask_button(html: &mut Html, words: &'static str, question: &str, off: bool) {
    html.raw("<button type=\"button\" data-act=\"chat_ask\"");
    html.attr("data-question", question).attr("data-key", words);
    if off {
        html.raw(" disabled");
    }
    html.raw(">").raw(words).raw("</button>");
}

/// Stop, New talk and the questions that a click asks. `chosen`: the problem
/// that the tab shows, as words for a question.
pub fn controls(ready: bool, running: bool, chosen: Option<&str>) -> Html {
    let mut html = Html::new();
    html.raw("<div class=\"row\">");
    button(&mut html, "chat_stop", "chat_stop", "Stop", !running);
    button(&mut html, "chat_new", "chat_new", "New talk", running);
    html.raw("</div><div class=\"row\">");
    let off = running || !ready;
    if let Some(chosen) = chosen {
        ask_button(&mut html, "Explain this", &format!("Explain this problem: {chosen}"), off);
        ask_button(&mut html, "How do I fix it?", &format!("How do I fix this problem: {chosen}"), off);
    }
    for (words, question) in STARTS {
        ask_button(&mut html, words, question, off);
    }
    html.raw("</div>");
    html
}

/// The parts that stay while the others are put in again, so typed text stays.
pub fn frame(controls: &Html, talk: &Html, live: &Html) -> String {
    let mut html = Html::new();
    html.raw("<section id=\"ai\" tabindex=\"-1\" aria-label=\"AI\">").add(controls).raw("</section>");
    html.raw("<div id=\"talk\" tabindex=\"-1\" role=\"log\" aria-label=\"Talk\" aria-live=\"polite\">");
    html.add(talk).raw("</div><div id=\"live\" tabindex=\"-1\" aria-label=\"Answer that is coming\">");
    html.add(live).raw("</div><form id=\"ask\" data-ask=\"1\"><label for=\"question\">Ask about your app</label>");
    html.raw("<textarea id=\"question\" name=\"question\" rows=\"3\" maxlength=\"4000\" required></textarea>");
    html.raw("<div class=\"row\"><button type=\"submit\">Ask (Ctrl+Enter)</button>");
    html.raw("<button type=\"submit\" data-send=\"chat_show\">Show what would be sent</button></div></form>");
    html.finish()
}

#[cfg(test)]
mod tests {
    use super::{Html, controls, formatted, talk};

    #[test]
    fn an_answer_is_text_with_our_own_forms() {
        let mut html = Html::new();
        formatted(&mut html, "Hi <script>x</script>\n- <img src=x>\n2. b\n```\n</pre><a href=y>\n```\n[go](https://x)");
        let text = html.finish();
        for bad in ["<script", "<img", "<a ", "href=\""] {
            assert!(!text.contains(bad), "{bad}: {text}");
        }
        assert!(text.contains("<ul><li>&lt;img") && text.contains("<pre>&lt;/pre&gt;"), "{text}");
        let turns = [("user".to_owned(), "<b>".to_owned())];
        assert!(!talk(&turns).finish().contains("<b>"));
        let off = controls(false, false, Some("\"><x>")).finish();
        assert!(off.contains("disabled") && !off.contains("\"><x>"), "{off}");
    }
}
