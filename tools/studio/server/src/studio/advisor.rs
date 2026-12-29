//! The tab "Advisor": the list on the left, one problem on the right.

use v2_studio_format::{Level, Problem};

use super::drawing;
use super::html::Html;
use super::pieces::empty;
use crate::features::change::{Blocked, FileChange};
use crate::features::circle::Circle;
use crate::features::names::short_line;
use crate::features::suggestions::key;

/// One way out. `change` is None for advice without edits.
pub struct Way<'a> {
    pub text: &'a str,
    pub change: Option<Result<Vec<FileChange>, Blocked>>,
}

pub struct Advice<'a> {
    pub key: &'a str,
    pub problem: &'a Problem,
    pub circle: Option<Circle>,
    pub ways: Vec<Way<'a>>,
    pub ignore: bool,
}

fn level(level: Level) -> (&'static str, &'static str) {
    match level {
        Level::Error | Level::Unknown => ("bad", "Error"),
        Level::Warning => ("warn", "Warning"),
        Level::Info => ("hint", "Info"),
    }
}

/// `note`: why the list may not be complete.
pub fn list(problems: &[Problem], selected: Option<&str>, note: Option<&str>) -> Html {
    let mut html = Html::new();
    if let Some(note) = note {
        html.raw("<p class=\"notice\">").text(note).raw("</p>");
    }
    if problems.is_empty() {
        if note.is_none() {
            html.raw("<p class=\"hint\">No suggestion.</p>");
        }
        return html;
    }
    html.raw("<ul>");
    for problem in problems {
        let key = key(problem);
        let (class, word) = level(problem.level);
        html.raw("<li><button type=\"button\" class=\"route item\" data-act=\"advise\"");
        html.attr("data-id", &key)
            .attr("data-key", &format!("advise:{key}"));
        if selected == Some(&*key) {
            html.attr("aria-current", "true");
        }
        html.raw("><span").attr("class", class).raw(">");
        html.raw(word).raw("</span> ").text(&short_line(&problem.text));
        if let Some(at) = &problem.at {
            html.raw("<span class=\"hint\"> ").text(&at.file).raw(":");
            html.number(at.line).raw("</span>");
        }
        html.raw("</button></li>");
    }
    html.raw("</ul>");
    html
}

fn button(html: &mut Html, act: &'static str, key: &str, part: Option<(&'static str, usize)>, words: &'static str) {
    html.raw("<button type=\"button\"")
        .attr("data-act", act)
        .attr("data-id", key);
    let number = part.map(|(name, number)| {
        html.attr(name, &number.to_string());
        number
    });
    let mut own = format!("{act}:{key}");
    if let Some(number) = number {
        own = format!("{own}:{number}");
    }
    html.attr("data-key", &own).raw(">").raw(words).raw("</button>");
}

/// The path as text, with a button for each step that has a line.
fn path(html: &mut Html, circle: &Circle, key: &str) {
    html.raw("<p>").text(&circle.path()).raw("</p><ol>");
    for (number, step) in circle.steps.iter().enumerate() {
        html.raw("<li>").text(&step.what);
        if number + 1 == circle.steps.len() {
            html.raw(" <strong>(cut here)</strong>");
        }
        if let Some((file, line)) = &step.at {
            html.raw(" <span class=\"hint\">").text(file).raw(":");
            html.number(*line).raw("</span> ");
            button(html, "step", key, Some(("data-step", number)), "Show");
        }
        html.raw("</li>");
    }
    html.raw("</ol>");
}

fn diff(html: &mut Html, files: &[FileChange]) {
    for file in files {
        html.raw("<h4>").text(&file.name).raw("</h4><pre class=\"diff\">");
        for (sign, line) in &file.diff {
            let (class, mark) = match sign {
                '+' => ("good", "+ "),
                '-' => ("bad", "- "),
                '@' => ("hint", "@ "),
                _ => ("", "  "),
            };
            html.raw("<span").attr("class", class).raw(">");
            html.raw(mark).text(line).raw("</span>\n");
        }
        html.raw("</pre>");
    }
}

pub fn detail(advice: Option<&Advice<'_>>) -> Html {
    let mut html = Html::new();
    let Some(advice) = advice else {
        empty(&mut html, "Choose a suggestion to see why it matters and how to fix it.");
        return html;
    };
    let problem = advice.problem;
    let (class, word) = level(problem.level);
    html.raw("<h2><span").attr("class", class).raw(">");
    html.raw(word).raw("</span> ").text(&problem.code).raw("</h2>");
    match &advice.circle {
        Some(circle) => {
            html.raw("<p>").text(&circle.title).raw("</p>");
            html.add(&drawing::svg(circle, advice.key));
            path(&mut html, circle, advice.key);
        }
        None => {
            html.raw("<p class=\"said\">").text(&problem.text).raw("</p>");
        }
    }
    if let Some(why) = &problem.why {
        html.raw("<h3>Why</h3><p>").text(why).raw("</p>");
    }
    html.raw("<div class=\"row\">");
    if problem.at.is_some() {
        button(&mut html, "show", advice.key, None, "Show");
    }
    button(&mut html, "ai", advice.key, None, "Copy for my AI agent");
    if advice.ignore {
        button(&mut html, "ignore", advice.key, None, "Ignore with a reason");
    }
    html.raw("</div>");
    if !advice.ways.is_empty() {
        html.raw("<h3>Ideas</h3><ol>");
        for (number, way) in advice.ways.iter().enumerate() {
            html.raw("<li><p>").text(way.text).raw("</p>");
            match &way.change {
                Some(Ok(files)) => {
                    diff(&mut html, files);
                    html.raw("<p class=\"hint\">Not checked yet: the check runs by itself after Apply. ");
                    html.raw("Undo of the editor takes it back.</p>");
                    button(&mut html, "apply", advice.key, Some(("data-idea", number)), "Apply");
                }
                Some(Err(blocked)) => {
                    html.raw("<p class=\"hint\">").raw(blocked.text()).raw("</p>");
                }
                None => {}
            }
            html.raw("</li>");
        }
        html.raw("</ol>");
    }
    html
}

#[cfg(test)]
mod tests {
    use v2_studio_format::Check;

    use super::{Advice, Way, detail, list};

    #[test]
    fn texts_of_the_app_are_escaped_and_no_apply_without_edits() {
        let text = r#"{"format":1,"problems":[{"code":"<b>","level":"warning",
          "text":"<img src=x>","why":"<script>","at":{"file":"<a>.py","line":1,"column":1}}]}"#;
        let check: Check = serde_json::from_str(&text.replace('\n', " ")).expect("sample");
        let advice = Advice {
            key: "0f",
            problem: &check.problems[0],
            circle: None,
            ways: vec![Way {
                text: "<i>",
                change: None,
            }],
            ignore: false,
        };
        let mut all = detail(Some(&advice)).finish();
        all.push_str(&list(&check.problems, None, Some("<u>")).finish());
        for bad in ["<img", "<script", "<b>", "<i>", "<u>", "<a>", "data-act=\"apply\""] {
            assert!(!all.contains(bad), "{bad}: {all}");
        }
    }
}
