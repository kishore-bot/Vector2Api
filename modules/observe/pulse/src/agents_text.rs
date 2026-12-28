//! `vector2 pulse --agents` as plain lines.

use v2_studio_format::{AgentRun, AgentStep, AgentsView};

const NONE: &str = "No agent run is recorded. Declare an agent with @agent of vector2.agents, \
set [pulse] enabled = true, and ask it from the running app.\n";

/// A text of a run on one line: no control character reaches the terminal.
fn flat(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn took(ms: Option<u64>) -> String {
    ms.map_or_else(|| "running".to_owned(), |ms| format!("{ms} ms"))
}

fn step(one: &AgentStep, out: &mut String) {
    out.push_str(&format!("  {} {}  {}  {}", one.kind, flat(&one.name), one.status, took(one.ms)));
    if one.input_tokens + one.output_tokens > 0 {
        out.push_str(&format!("  tokens {} in {} out", one.input_tokens, one.output_tokens));
    }
    if let Some(code) = &one.code {
        out.push_str(&format!("  {}", flat(code)));
    }
    if let Some(text) = &one.text {
        out.push_str(&format!("  {}", flat(text)));
    }
    out.push('\n');
}

fn run(run: &AgentRun, out: &mut String) {
    out.push_str(&format!(
        "{}  {}  {}  tokens {} in {} out  cost unknown",
        flat(&run.agent),
        run.state,
        flat(&run.run),
        run.input_tokens,
        run.output_tokens
    ));
    if let Some(limit) = &run.limit {
        out.push_str(&format!("  limit {}", flat(limit)));
    }
    if let Some(code) = &run.error {
        out.push_str(&format!("  error {}", flat(code)));
    }
    out.push('\n');
    for (name, text) in [("question", &run.question), ("answer", &run.answer)] {
        if let Some(text) = text {
            out.push_str(&format!("  {name}: {}\n", flat(text)));
        }
    }
    if run.dropped_steps > 0 {
        out.push_str(&format!("  ({} older steps are not kept)\n", run.dropped_steps));
    }
    run.steps.iter().for_each(|one| step(one, out));
}

pub(crate) fn view(view: &AgentsView) -> String {
    let mut out = String::new();
    view.agents.iter().for_each(|one| run(one, &mut out));
    if view.agents.is_empty() {
        out.push_str(NONE);
    }
    if !view.coding.is_empty() {
        out.push_str("Coding agents, the newest first:\n");
        for ask in &view.coding {
            let ok = if ask.ok { "ok" } else { "not ok" };
            out.push_str(&format!("  {}  {} ms  {ok}\n", flat(&ask.tool), ask.ms));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{AgentRun, AgentStep, AgentsView};

    #[test]
    fn no_control_character_reaches_the_terminal_and_an_empty_view_says_how() {
        assert!(super::view(&AgentsView::default()).contains("@agent"));
        let step = AgentStep { name: "a\u{1b}[2J\nb".to_owned(), ..AgentStep::default() };
        let run = AgentRun { steps: vec![step], ..AgentRun::default() };
        let text = super::view(&AgentsView { agents: vec![run], ..AgentsView::default() });
        assert!(!text.contains('\u{1b}') && text.lines().count() == 2, "{text:?}");
    }
}
