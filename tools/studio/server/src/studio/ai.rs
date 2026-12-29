//! The part of the tab "Advisor" that speaks to an AI. Every text of the app and
//! of the model goes in as text, never as markup.

use v2_studio_format::{Advise, AiStatus};

use super::html::Html;
use super::markdown::{formatted, inline};
use super::pieces::waiting;
use crate::features::change::{Blocked, FileChange};

/// A proposed change, and whether it may be made now.
pub struct Offer<'a> {
    pub title: &'a str,
    pub files: Result<Vec<FileChange>, Blocked>,
}

#[derive(Default)]
pub struct View<'a> {
    pub status: Option<&'a AiStatus>,
    pub answer: Option<&'a Advise>,
    /// What the model says about the chosen problem.
    pub chosen: Option<(&'a str, &'a [String])>,
    pub offers: Vec<Offer<'a>>,
    pub busy: bool,
    pub note: Option<&'a str>,
}

fn button(html: &mut Html, act: &'static str, words: &'static str, off: bool) {
    html.raw("<button type=\"button\"").attr("data-act", act).attr("data-key", act);
    if off {
        html.raw(" disabled");
    }
    html.raw(">").raw(words).raw("</button>");
}

fn list(html: &mut Html, ideas: &[String]) {
    html.raw("<ol>");
    for idea in ideas {
        html.raw("<li>");
        inline(html, idea);
        html.raw("</li>");
    }
    html.raw("</ol>");
}

pub fn part(view: &View<'_>) -> Html {
    let mut html = Html::new();
    let notice = view.status.and_then(|status| status.notice.as_deref());
    let hosted = view.status.is_some_and(|status| status.hosted);
    let status = view.status.filter(|status| status.configured);
    html.raw("<div class=\"who\"><span class=\"orb\" aria-hidden=\"true\"><i></i><i></i><i></i></span><div><h2>Assistant</h2>");
    match status {
        Some(status) => {
            html.raw("<p class=\"hint\">").text(&status.model).raw("</p></div></div>");
            let share = status.used as f64 * 100.0 / status.limit.max(1) as f64;
            html.raw("<svg class=\"meter\" viewBox=\"0 0 100 2\" preserveAspectRatio=\"none\" aria-hidden=\"true\"><rect width=\"100\" height=\"2\"></rect>");
            html.raw("<rect class=\"full\" height=\"2\"").attr("width", &format!("{:.1}", share.min(100.0)));
            html.raw("></rect></svg><p class=\"hint\">Tokens of today: ");
            html.number(status.used).raw(" of ").number(status.limit).raw("</p>");
        }
        None if notice.is_some() => {
            html.raw("<p class=\"hint\">Vector2 AI, waiting for your yes</p></div></div><p>").text(notice.unwrap_or_default()).raw("</p>");
        }
        None => {
            html.raw("<p class=\"hint\">Not connected</p></div></div><p class=\"hint\">Everything else works without it. Press Connect an AI ");
            html.raw("and choose Google Gemini, NVIDIA Nemotron, Anthropic Claude, OpenAI or a model on this computer.</p>");
        }
    }
    html.raw("<div class=\"row\">");
    if notice.is_some() {
        button(&mut html, "ai_allow", "Allow Vector2 AI", view.busy);
    } else {
        button(&mut html, "ai_ask", "Explain with AI", view.busy || status.is_none());
    }
    button(&mut html, "ai_show", "Show what is sent", view.busy || (status.is_none() && notice.is_none()));
    button(&mut html, "ai_connect", if hosted { "Use another AI" } else { "Connect an AI" }, view.busy);
    if hosted && status.is_some() {
        button(&mut html, "ai_forbid", "Stop using it", view.busy);
    }
    html.raw("</div>");
    if view.busy {
        waiting(&mut html, "Working");
    }
    if let Some(note) = view.note {
        html.raw("<p class=\"notice\">").text(note).raw("</p>");
    }
    if let Some((why, ideas)) = view.chosen {
        html.raw("<h3>AI about the chosen suggestion</h3>");
        formatted(&mut html, why);
        list(&mut html, ideas);
    }
    let Some(answer) = view.answer else {
        return html;
    };
    if let Some(sent) = &answer.sent {
        html.raw("<h3>What would be sent. Nothing was sent.</h3><pre>").text(sent).raw("</pre>");
    }
    if !answer.summary.is_empty() {
        html.raw("<h3>AI</h3>");
        formatted(&mut html, &answer.summary);
        list(&mut html, &answer.ideas);
    }
    for (number, offer) in view.offers.iter().enumerate() {
        html.raw("<h4>").text(offer.title).raw("</h4>");
        match &offer.files {
            Ok(files) => {
                for file in files {
                    html.raw("<h4>").text(&file.name).raw("</h4><pre class=\"diff\">");
                    for (sign, line) in &file.diff {
                        let (class, mark) = match sign {
                            '+' => ("good", "+ "),
                            '-' => ("bad", "- "),
                            _ => ("hint", "  "),
                        };
                        html.raw("<span").attr("class", class).raw(">").raw(mark).text(line).raw("</span>\n");
                    }
                    html.raw("</pre>");
                }
                html.raw("<p class=\"notice\">Not checked yet. Read it first. ");
                html.raw("The check runs this code on your computer. Undo of the editor takes it back.</p>");
                html.raw("<button type=\"button\" data-act=\"ai_apply\"");
                html.attr("data-id", &number.to_string()).attr("data-key", &format!("ai_apply:{number}"));
                if view.busy {
                    html.raw(" disabled");
                }
                html.raw(">Check and apply</button>");
            }
            Err(blocked) => {
                html.raw("<p class=\"hint\">").raw(blocked.text()).raw("</p>");
            }
        }
    }
    for note in &answer.notes {
        html.raw("<p class=\"hint\">").text(note).raw("</p>");
    }
    html
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{Advise, AiStatus};

    use super::{View, part};

    #[test]
    fn a_change_says_that_it_was_not_checked() {
        let offers = vec![super::Offer { title: "<t>", files: Ok(Vec::new()) }];
        let answer = Advise::default();
        let text = part(&View { answer: Some(&answer), offers, ..View::default() }).finish();
        assert!(text.contains("Not checked yet. Read it first.") && text.contains(">Check and apply<"), "{text}");
        assert!(!text.contains("<t>"));
    }

    #[test]
    fn vector2_ai_asks_first_and_can_be_stopped() {
        let waits = AiStatus { hosted: true, notice: Some("goes to <ai>".into()), ..AiStatus::default() };
        let text = part(&View { status: Some(&waits), ..View::default() }).finish();
        assert!(text.contains("goes to &lt;ai&gt;") && text.contains("ai_allow") && !text.contains("ai_ask") && !text.contains("disabled"), "{text}");
        let runs = AiStatus { hosted: true, configured: true, model: "Vector2 AI".into(), limit: 9, ..AiStatus::default() };
        let text = part(&View { status: Some(&runs), ..View::default() }).finish();
        assert!(text.contains("ai_ask") && text.contains("ai_forbid") && !text.contains("ai_allow"), "{text}");
    }

    #[test]
    fn the_model_is_text_and_buttons_wait_for_a_setup() {
        let none = part(&View::default()).finish();
        assert!(none.contains("Connect an AI") && none.contains("data-key=\"ai_ask\" disabled"), "{none}");
        let status = AiStatus { configured: true, model: "<m>".into(), limit: 9, ..AiStatus::default() };
        let answer = Advise {
            summary: "<img src=x>".into(),
            sent: Some("<script>".into()),
            ..Advise::default()
        };
        let text = part(&View { status: Some(&status), answer: Some(&answer), ..View::default() }).finish();
        for bad in ["<img", "<script", "<m>", "disabled"] {
            assert!(!text.contains(bad), "{bad}: {text}");
        }
    }
}
