//! The assistant of the tab "Advisor": its talk, its buttons and its box.

use super::html::Html;
use super::markdown::formatted;
use super::pieces::waiting;

/// Starting questions about the whole app.
const STARTS: [(&str, &str); 4] = [
    ("What does check say?", "What does the check say? The most important first."),
    ("Open routes", "Which routes are open to everybody, and is that right?"),
    ("Slow routes", "Which routes may be slow, and why?"),
    ("Next step", "What should I do next in this app?"),
];

fn you(html: &mut Html, text: &str) {
    html.raw("<div class=\"you\"><h4 class=\"reader\">You</h4><p class=\"said\">").text(text).raw("</p></div>");
}

/// The answered questions, the oldest first.
pub fn talk(turns: &[(String, String)]) -> Html {
    let mut html = Html::new();
    for (who, text) in turns {
        if who == "user" {
            you(&mut html, text);
        } else {
            html.raw("<div class=\"ai\"><h4 class=\"reader\">AI</h4>");
            formatted(&mut html, text);
            html.raw("</div>");
        }
    }
    html
}

/// What is coming, or what would be sent.
pub fn live(asked: Option<&(String, String)>, sent: Option<&str>) -> Html {
    let mut html = Html::new();
    if let Some((question, answer)) = asked {
        you(&mut html, question);
        html.raw("<div class=\"ai\"><h4 class=\"reader\">AI</h4>");
        if answer.is_empty() {
            waiting(&mut html, "Thinking");
        } else {
            formatted(&mut html, answer);
            html.raw("<p class=\"reader\">Answering</p>");
        }
        html.raw("</div>");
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
    html.raw("</div><div class=\"row chips\">");
    let off = running || !ready;
    if let Some(chosen) = chosen {
        ask_button(&mut html, "Explain this", &format!("Explain this problem: {chosen}"), off);
        ask_button(&mut html, "How do I fix it?", &format!("How do I fix this problem: {chosen}"), off);
    }
    html.raw("</div><div class=\"row chips starts\">");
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
    html.raw("<div class=\"chat\"><div id=\"talk\" tabindex=\"-1\" role=\"log\" aria-label=\"Talk\" aria-live=\"polite\">");
    html.add(talk).raw("</div><div id=\"live\" tabindex=\"-1\" aria-label=\"Answer that is coming\">");
    html.add(live).raw("</div></div><form id=\"ask\" class=\"composer\" data-ask=\"1\"><label class=\"reader\" for=\"question\">Ask about your app</label>");
    html.raw("<textarea id=\"question\" name=\"question\" rows=\"2\" maxlength=\"4000\" placeholder=\"Ask about your app\" required></textarea>");
    html.raw("<div class=\"row\"><button type=\"submit\" class=\"text\" data-send=\"chat_show\">Show what would be sent</button>");
    html.raw("<button type=\"submit\" class=\"send\" aria-label=\"Ask\" title=\"Ask (Ctrl+Enter)\"><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M12 19V5M6 11l6-6 6 6\"></path></svg></button></div></form>");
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
