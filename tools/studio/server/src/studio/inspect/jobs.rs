//! The part "Jobs": the background jobs that wait, run or failed, as
//! `vector2 jobs` lists them. No input of a job is read or shown.

use serde::Deserialize;

use crate::studio::html::Html;

/// The most that one list of `vector2 jobs` gives.
const MOST: usize = 100;

#[derive(Debug, Clone, Deserialize)]
pub struct Job {
    pub id: String,
    pub name: String,
    pub state: String,
    pub tries: i64,
    pub left: i64,
    pub next: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Jobs {
    pub jobs: Vec<Job>,
}

#[derive(Debug, Default)]
pub struct Listing {
    pub open: Vec<Job>,
    pub failed: Vec<Job>,
}

pub fn panel(html: &mut Html) {
    html.raw("<div class=\"row\"><button type=\"button\" class=\"quiet\" data-act=\"inspect_jobs\">Refresh</button>");
    html.raw("</div><main tabindex=\"-1\" aria-label=\"Jobs\"><section id=\"inspectjobs\" tabindex=\"-1\" ");
    html.raw("aria-label=\"Background jobs\"></section></main>");
}

fn button(html: &mut Html, what: &str, id: &str, words: &str) {
    html.raw("<button type=\"button\" class=\"quiet\" data-act=\"inspect_job\"").attr("data-do", what);
    html.attr("data-id", id).attr("data-key", &format!("{what}-{id}"));
    if what == "drop" {
        html.attr("data-sure", "Remove for good?");
    }
    html.raw(">").text(words).raw("</button>");
}

/// `said`: what the last command answered. `trouble`: why there is no new list.
pub fn view(list: Option<&Listing>, said: Option<&str>, trouble: Option<&str>) -> Html {
    let mut html = Html::new();
    for note in [said, trouble].into_iter().flatten() {
        html.raw("<p class=\"notice\" aria-live=\"polite\">").text(note).raw("</p>");
    }
    let Some(list) = list else {
        if trouble.is_none() {
            html.raw("<p class=\"hint\">Reading the jobs.</p>");
        }
        return html;
    };
    if list.open.is_empty() && list.failed.is_empty() {
        html.raw("<p class=\"hint\">No job waits, runs or has failed.</p>");
        return html;
    }
    if list.open.len() >= MOST || list.failed.len() >= MOST {
        html.raw("<p class=\"hint\">Only the first 100 of each list are shown.</p>");
    }
    html.raw("<table class=\"parts\"><tr><th scope=\"col\">Name</th><th scope=\"col\">State</th>");
    html.raw("<th scope=\"col\">Tries</th><th scope=\"col\">Next (UTC)</th><th scope=\"col\">Last error</th>");
    html.raw("<th scope=\"col\">Id</th><td></td></tr>");
    let failed = list.failed.iter().map(|job| (job, true));
    for (job, dead) in failed.chain(list.open.iter().map(|job| (job, false))) {
        let state = if dead { "failed" } else { &job.state };
        html.raw("<tr><th scope=\"row\">").text(&job.name).raw("</th><td>").text(state);
        html.raw("</td><td>").text(&format!("{}, {} left", job.tries, job.left));
        html.raw("</td><td>").text(job.next.as_deref().unwrap_or("-"));
        html.raw("</td><td>").text(job.error.as_deref().unwrap_or("-"));
        html.raw("</td><td>").text(&job.id).raw("</td><td>");
        if dead {
            button(&mut html, "retry", &job.id, "Run again");
            button(&mut html, "drop", &job.id, "Remove");
        }
        html.raw("</td></tr>");
    }
    html.raw("</table>");
    html
}

#[cfg(test)]
mod tests {
    use super::{Job, Listing, view};

    fn job(id: &str, name: &str) -> Job {
        let (id, name, state) = (id.into(), name.into(), "waiting".into());
        Job { id, name, state, tries: 1, left: 2, next: None, error: None }
    }

    #[test]
    fn only_failed_jobs_have_buttons_and_names_stay_text() {
        let list = Listing { open: vec![job("w1", "<b>")], failed: vec![job("d1", "Orders.send")] };
        let text = view(Some(&list), None, None).finish();
        assert!(text.contains("retry-d1") && text.contains("drop-d1") && !text.contains("-w1"), "{text}");
        assert!(text.contains("&lt;b&gt;") && !text.contains("<b>"));
    }

    #[test]
    fn an_empty_list_says_so() {
        let text = view(Some(&Listing::default()), None, None).finish();
        assert!(text.contains("No job waits"), "{text}");
        assert!(view(None, None, None).finish().contains("Reading"));
    }
}
