//! The part "Slow code": where the Python code of the app used the CPU in ten
//! seconds, as `vector2 profiler --json` gives it.

use serde::Deserialize;

use crate::studio::html::Html;

/// What is proven on Windows, said there and nowhere else.
pub const WINDOWS: &str = "Windows: the sampler of Python was tried here, the whole vector2 profiler with a \
running app is not yet proven.";

#[derive(Debug, Clone, Deserialize)]
pub struct Function {
    pub name: String,
    pub file: String,
    pub line: u32,
    pub own: u64,
    pub library: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct Profile {
    pub samples: u64,
    pub functions: Vec<Function>,
}

pub fn panel(html: &mut Html) {
    html.raw("<main tabindex=\"-1\" aria-label=\"Slow code\"><section id=\"inspectslow\" tabindex=\"-1\" ");
    html.raw("aria-label=\"Functions with the most CPU time\"></section></main>");
}

/// `last`: what the last look gave. `openable`: the file is in the project.
pub fn view(running: bool, last: Option<&Result<Profile, String>>, openable: impl Fn(&str) -> bool) -> Html {
    let mut html = Html::new();
    html.raw("<p class=\"hint\">The app must get requests during the 10 seconds, or there is nothing to see. ");
    html.raw("Only CPU time of Python code is counted, not waiting and not the Rust engine.</p>");
    if cfg!(windows) {
        html.raw("<p class=\"hint\">").raw(WINDOWS).raw("</p>");
    }
    if running {
        html.raw("<p class=\"notice\" aria-live=\"polite\">Watching the app for 10 seconds. Send it requests now.</p>");
        return html;
    }
    html.raw("<div class=\"row\"><button type=\"button\" class=\"quiet\" data-act=\"inspect_slow\" ");
    html.raw("data-key=\"slow-look\">Look for 10 seconds</button></div>");
    let profile = match last {
        None => return html,
        Some(Err(why)) => {
            html.raw("<p class=\"notice\" aria-live=\"polite\">").text(why).raw("</p>");
            return html;
        }
        Some(Ok(profile)) => profile,
    };
    if profile.functions.is_empty() {
        html.raw("<p class=\"notice\">No CPU time in Python was seen. Send the app requests while it is watched.</p>");
        return html;
    }
    html.raw("<table class=\"parts\"><tr><th scope=\"col\">Own time</th><th scope=\"col\">Function</th>");
    html.raw("<th scope=\"col\">File and line</th><th scope=\"col\">Code of</th></tr>");
    for (number, one) in profile.functions.iter().enumerate() {
        let share = one.own as f64 * 100.0 / profile.samples.max(1) as f64;
        let place = format!("{}:{}", one.file, one.line);
        html.raw("<tr><td>").text(&format!("{share:.1} %")).raw("</td><th scope=\"row\">").text(&one.name);
        html.raw("</th><td>");
        if openable(&one.file) {
            html.raw("<button type=\"button\" class=\"quiet row-button\" data-act=\"inspect_line\"");
            html.attr("data-number", &number.to_string()).attr("data-key", &format!("slow-{number}"));
            html.raw(">").text(&place).raw("</button>");
        } else {
            html.text(&place);
        }
        html.raw("</td><td>").raw(if one.library { "library" } else { "the app" }).raw("</td></tr>");
    }
    html.raw("</table>");
    html
}

#[cfg(test)]
mod tests {
    use super::{Function, Profile, view};

    #[test]
    fn names_stay_text_and_only_a_file_of_the_project_has_a_button() {
        let one = |name: &str, file: &str| Function { name: name.into(), file: file.into(), line: 3, own: 5, library: false };
        let last = Ok(Profile { samples: 10, functions: vec![one("<module>", "a.py"), one("f", "/usr/x.py")] });
        let text = view(false, Some(&last), |file| file == "a.py").finish();
        assert!(text.contains("&lt;module&gt;") && text.contains("50.0 %") && text.contains("slow-0"), "{text}");
        assert!(!text.contains("slow-1") && text.contains("/usr/x.py:3"));
        assert!(!view(true, None, |_| false).finish().contains("data-act"));
    }
}
