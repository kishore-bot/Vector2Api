//! The tab "Agents": the runs of the agents of the app, and the tools coding
//! agents asked for. Every name and text is text, never markup.

use v2_studio_format::{AgentRun, AgentStep, AgentsView};

use super::html::Html;

/// The tab and its panel. Empty until the tab is chosen.
pub fn panel(html: &mut Html) {
    html.raw("<div id=\"panel-agents\" class=\"panel agents\" role=\"tabpanel\" aria-labelledby=\"tab-agents\" hidden>");
    html.raw("<main id=\"agents\" tabindex=\"-1\" aria-label=\"Agent runs\">");
    html.raw("<p class=\"hint\">Reading...</p></main></div>");
}

fn state_word(state: &str) -> &'static str {
    match state {
        "thinking" => "thinking",
        "tool" => "calls a tool",
        "waiting" => "waits for a person",
        "done" => "done",
        "failed" => "failed",
        "stopped" => "stopped",
        "lost" => "lost: its worker ended",
        _ => "unknown",
    }
}

fn color(word: &str) -> &'static str {
    match word {
        "done" | "approved" => "good",
        "failed" | "refused" | "declined" | "lost" => "bad",
        "waiting" | "uncertain" | "asked" => "warn",
        _ => "hint",
    }
}

/// The time of day in UTC.
fn clock(ms: u64) -> String {
    let second = ms / 1000 % 86_400;
    format!("{:02}:{:02}:{:02} UTC", second / 3600, second / 60 % 60, second % 60)
}

fn took(ms: Option<u64>) -> String {
    match ms {
        None => "running".to_owned(),
        Some(ms) if ms < 10_000 => format!("{ms} ms"),
        Some(ms) => format!("{} s", ms / 1000),
    }
}

fn step(html: &mut Html, one: &AgentStep) {
    html.raw("<li><span class=\"method\">").text(&one.kind).raw("</span> ").text(&one.name);
    html.raw(" <span").attr("class", color(&one.status)).raw(">").text(&one.status).raw("</span>");
    html.raw(" <span class=\"hint\">").text(&took(one.ms));
    if one.input_tokens + one.output_tokens > 0 {
        html.text(&format!(", tokens {} in, {} out", one.input_tokens, one.output_tokens));
    }
    html.raw("</span>");
    if let Some(code) = &one.code {
        html.raw(" <span class=\"bad\">").text(code).raw("</span>");
    }
    if let Some(text) = &one.text {
        html.raw("<div class=\"said\">").text(text).raw("</div>");
    }
    html.raw("</li>");
}

fn run(html: &mut Html, one: &AgentRun, open: bool) {
    let word = state_word(&one.state);
    html.raw("<li><button type=\"button\" class=\"route\" data-act=\"agent_open\"");
    html.attr("data-run", &one.run)
        .attr("data-key", &format!("run-{}", one.run))
        .attr("aria-expanded", if open { "true" } else { "false" })
        .raw("><span class=\"method\">");
    html.text(&one.agent).raw("</span> <span").attr("class", color(&one.state)).raw(">");
    html.text(word).raw("</span> <span class=\"hint\">");
    let ms = one.updated_ms.saturating_sub(one.started_ms);
    html.text(&format!("{}, {}, ", clock(one.started_ms), took(Some(ms))));
    html.text(&format!("tokens {} in, {} out, cost unknown", one.input_tokens, one.output_tokens));
    html.raw("</span>");
    if let Some(limit) = &one.limit {
        html.raw(" <span class=\"warn\">stopped by the limit ").text(limit).raw("</span>");
    }
    if let Some(code) = &one.error {
        html.raw(" <span class=\"bad\">").text(code).raw("</span>");
    }
    html.raw("</button>");
    if open {
        for (name, text) in [("Question: ", &one.question), ("Answer: ", &one.answer)] {
            if let Some(text) = text {
                html.raw("<div class=\"said\">").raw(name).text(text).raw("</div>");
            }
        }
        if one.dropped_steps > 0 {
            html.raw("<p class=\"hint\">");
            html.text(&format!("{} older steps are not kept.", one.dropped_steps)).raw("</p>");
        }
        html.raw("<ol aria-label=\"Steps\" class=\"steps\">");
        one.steps.iter().for_each(|one| step(html, one));
        html.raw("</ol>");
    }
    html.raw("</li>");
}

/// `open` is the run whose steps are shown. `dev` also lists the coding agents.
pub fn view(view: &AgentsView, open: Option<&str>, dev: bool) -> Html {
    let mut html = Html::new();
    html.raw("<h2>Agents of the app</h2>");
    if view.agents.is_empty() {
        html.raw("<p class=\"hint\">No run yet. Declare an agent with <code>@agent</code> of ");
        html.raw("<code>vector2.agents</code>, set <code>[pulse] enabled = true</code> in vector.toml, ");
        html.raw("run the app and ask the agent.</p>");
    } else {
        html.raw("<ul>");
        for one in &view.agents {
            run(&mut html, one, open == Some(one.run.as_str()));
        }
        html.raw("</ul>");
    }
    if dev {
        html.raw("<h2>Coding agents</h2>");
        if view.coding.is_empty() {
            html.raw("<p class=\"hint\">No tool of the MCP server <code>vector2 context</code> was asked yet.</p>");
        } else {
            html.raw("<ul>");
            for ask in &view.coding {
                html.raw("<li><span class=\"method\">").text(&ask.tool).raw("</span> <span");
                html.attr("class", if ask.ok { "good" } else { "bad" }).raw(">");
                html.raw(if ask.ok { "ok" } else { "not ok" }).raw("</span> <span class=\"hint\">");
                html.text(&format!("{}, {}", clock(ask.at_ms), took(Some(ask.ms)))).raw("</span></li>");
            }
            html.raw("</ul>");
        }
    }
    html
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{AgentRun, AgentStep, AgentsView, ToolAsk};

    use super::view;

    fn sample() -> AgentsView {
        let step = AgentStep {
            kind: "tool".into(),
            name: "<img src=x onerror=a()>".into(),
            status: "running".into(),
            ..AgentStep::default()
        };
        let run = AgentRun {
            run: "r\"1".into(),
            agent: "<b>Help</b>".into(),
            state: "tool".into(),
            limit: Some("max_rounds".into()),
            steps: vec![step],
            ..AgentRun::default()
        };
        let ask = ToolAsk { tool: "find".into(), ok: true, ..ToolAsk::default() };
        AgentsView { agents: vec![run], coding: vec![ask], ..AgentsView::default() }
    }

    #[test]
    fn names_stay_text_and_a_run_opens_to_its_steps() {
        let closed = view(&sample(), None, true).finish();
        assert!(!closed.contains("<img") && !closed.contains("<b>"), "{closed}");
        assert!(closed.contains("calls a tool") && closed.contains("max_rounds"));
        assert!(closed.contains("aria-expanded=\"false\"") && !closed.contains("<ol"));
        let open = view(&sample(), Some("r\"1"), false).finish();
        assert!(open.contains("&lt;img") && !open.contains("<img"), "{open}");
        assert!(open.contains("running") && !open.contains("Coding agents"));
    }

    #[test]
    fn an_empty_view_says_how_to_make_an_agent() {
        let text = view(&AgentsView::default(), None, true).finish();
        assert!(text.contains("@agent") && text.contains("Coding agents"));
    }
}
