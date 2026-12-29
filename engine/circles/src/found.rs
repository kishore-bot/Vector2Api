//! One circle, told: what, why it is bad and the ways out.

use crate::{Graph, Kind, Sure, advice};

/// One step of the path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub from: String,
    pub to: String,
    pub what: String,
    pub at: Option<(String, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    pub steps: Vec<Step>,
    /// Whether every step is sure. A step that only may happen never stops.
    pub sure: bool,
}

impl Found {
    pub(crate) fn of(graph: &Graph, kind: Kind, circle: &[usize]) -> Self {
        let steps = circle.iter().map(|&edge| {
            let edge = &graph.edges()[edge];
            Step {
                from: graph.name(edge.from).to_owned(),
                to: graph.name(edge.to).to_owned(),
                what: edge.what.clone(),
                at: edge.at.clone(),
            }
        });
        let sure = circle.iter().all(|&edge| graph.edges()[edge].sure == Sure::Always);
        Self {
            kind,
            steps: steps.collect(),
            sure,
        }
    }

    /// `orders -> payments -> orders`
    pub fn path(&self) -> String {
        let mut names: Vec<&str> = self.steps.iter().map(|step| &*step.from).collect();
        names.extend(self.steps.first().map(|step| &*step.from));
        names.join(" -> ")
    }

    /// Each step with its file and line.
    pub fn lines(&self) -> String {
        let line = |step: &Step| match &step.at {
            Some((file, line)) => format!("{} ({file}:{line})", step.what),
            None => step.what.clone(),
        };
        self.steps.iter().map(line).collect::<Vec<_>>().join("; ")
    }

    /// Why it is bad, in one line.
    pub fn why(&self) -> &'static str {
        advice::why(self.kind, self.steps.len())
    }

    /// The ways out with the names of the app, the best first.
    pub fn ideas(&self) -> Vec<String> {
        advice::ideas(self)
    }

    /// The place to show it at: the first step that has one.
    pub fn at(&self) -> Option<&(String, u32)> {
        self.steps.iter().find_map(|step| step.at.as_ref())
    }

    /// The path and its steps, after the word for the kind.
    pub fn text(&self) -> String {
        format!("{}: {}. {}", advice::title(self.kind), self.path(), self.lines())
    }
}

/// Whether a line of a file says `# vector2: allow CODE REASON` for this code.
/// A comment without a reason allows nothing.
pub fn allowed(line: &str, code: &str) -> bool {
    let Some((_, comment)) = line.split_once('#') else {
        return false;
    };
    let Some(rest) = comment.trim_start().strip_prefix("vector2:") else {
        return false;
    };
    let mut words = rest.split_whitespace();
    words.next() == Some("allow") && words.next() == Some(code) && words.next().is_some()
}
