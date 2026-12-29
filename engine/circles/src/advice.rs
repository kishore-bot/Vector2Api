//! Why each kind of circle is bad, and how to break it. Every idea names things
//! of the app; the best one for the kind is first.

use crate::{Found, Kind};

pub(crate) fn title(kind: Kind) -> &'static str {
    match kind {
        Kind::Objects => "these need each other in a circle",
        Kind::Features => "the features need each other in a circle",
        Kind::Modules => "the modules need each other in a circle",
        Kind::Needs => "circular needs",
        Kind::Events => "these events may send each other in a circle",
        Kind::Jobs => "these jobs may start each other in a circle",
        Kind::Services => "these services need each other in a circle",
        Kind::Imports => "these files import each other in a circle",
        Kind::Models => "these models need each other in a circle",
        Kind::Cascade => "these cascades go in a circle",
    }
}

pub(crate) fn why(kind: Kind, steps: usize) -> &'static str {
    match kind {
        Kind::Objects => "None of them can be made first, so the app cannot start.",
        Kind::Features => "No feature of the circle can be changed, tested or split off without the others.",
        Kind::Modules => "No module of the circle can be opened first.",
        Kind::Needs => "Installing or removing one of them would need the other one first.",
        Kind::Events => "One event can start a chain that never ends; the engine only cuts it after many steps.",
        Kind::Jobs => "One job can start a chain that never ends, and each turn of it stores a new job.",
        Kind::Services => "A call can go round the services and wait for itself; the engine only cuts it after 8 calls in a row.",
        Kind::Imports => "Which file works depends on which one is imported first.",
        Kind::Models if steps == 1 => "The first row would have to point at itself, so it can hardly ever be added.",
        Kind::Models => "Each row needs the other one to exist first, so no first row can ever be added.",
        Kind::Cascade => "Removing one row can remove rows all the way round, far more than expected.",
    }
}

pub(crate) fn ideas(found: &Found) -> Vec<String> {
    let steps = &found.steps;
    let Some(last) = steps.last() else {
        return Vec::new();
    };
    // The step that closes the circle is the one to turn around.
    let (a, b) = (&steps[0].from, &last.from);
    let alone = steps.len() == 1;
    match found.kind {
        Kind::Objects if alone => vec![format!(
            "Take out of {a} what it asks of itself, or give it that value as a method argument."
        )],
        Kind::Objects => vec![
            format!("Move what {a} and {b} share into a third class, named for that job, and let both ask for it."),
            format!("Do not let {b} ask for {a}: pass the id or the value that it needs as a method argument."),
        ],
        Kind::Features => vec![
            format!(
                "Keep the call {a} -> {}, and send a durable event back instead of the call from {b} to {a}: \
                 {b} takes Send[...], and a @listen method of {a} reads it.",
                steps[0].to
            ),
            format!("Move what {a} and {b} both use into a third feature, named after it, with its own contract."),
            format!("Merge {a} and {b} into one feature, if they change together."),
        ],
        Kind::Modules => vec![
            format!("Remove the need \"{a}\" from modules/{b}/module.toml."),
            format!("Move what {a} and {b} both use into a third module that each of them needs."),
        ],
        Kind::Needs => vec![
            format!("Remove the need \"{a}\" from the module.toml of {b}."),
            format!("Move what {a} and {b} both use into a third module that each of them needs."),
        ],
        Kind::Events => vec![
            format!(
                "Let the listener of {b} send another event than {a}, one that says what was done and \
                 that no listener of this circle reads."
            ),
            "Do the steps in one @saga, which runs them in order and can undo them.".to_owned(),
            "If the circle ends by itself, write `# vector2: allow circle.events REASON` above the listener."
                .to_owned(),
        ],
        Kind::Jobs => vec![
            format!("Do the work of {a} and {b} in one job, with a loop and a limit."),
            "Make them the steps of one @saga, which runs each step once, in order, and can undo them.".to_owned(),
            "Add the jobs as one batch, and do what comes after it in the job of then=, which runs once."
                .to_owned(),
            "If the circle ends by itself, write `# vector2: allow circle.jobs REASON` above one of these methods."
                .to_owned(),
        ],
        Kind::Services => vec![
            format!("Let {b} send a durable event that {a} reads, and take that feature out of needs= there."),
            format!("Put the features that {a} and {b} need from each other into one service in [services]."),
        ],
        Kind::Imports => vec![
            format!("Move what {a} and {b} both use into a third file, named after it, and let both import that."),
            format!("In {b}, import {a} inside the function that uses it, not at the top of the file."),
        ],
        Kind::Models if alone => vec![format!(
            "Let {} be empty, such as `int | None` with `= None`: the first row points at nothing.",
            last.what
        )],
        Kind::Models => vec![
            format!(
                "Let {} be empty, such as `int | None` with `= None`: add that row first and set the \
                 field afterwards.",
                last.what
            ),
            format!("Keep only one of the two directions: {a} can be found by asking for the rows that point at it."),
            format!("Put the pair in a third model that has a Ref to {a} and one to {b}."),
        ],
        Kind::Cascade => vec![
            format!("Set on_delete=\"restrict\" or \"set_null\" on {}.", last.what),
        ],
    }
}

#[cfg(test)]
mod tests {
    use crate::{Graph, Kind, Sure, allowed};

    fn two(kind: Kind) -> crate::Found {
        let mut graph = Graph::default();
        let (a, b) = (graph.node("orders"), graph.node("payments"));
        graph.edge_at(a, b, Sure::Always, "a".into(), Some(("x.py".into(), 3)));
        graph.edge(b, a, Sure::Always, "b".into());
        graph.found(kind).remove(0)
    }

    #[test]
    fn every_kind_has_the_path_a_reason_and_ideas_with_the_names() {
        use Kind::*;
        for kind in [Objects, Features, Modules, Needs, Events, Jobs, Services, Imports, Models, Cascade] {
            let found = two(kind);
            assert_eq!(found.path(), "orders -> payments -> orders");
            assert_eq!(found.lines(), "a (x.py:3); b");
            assert!(!found.why().is_empty() && !found.ideas().is_empty(), "{}", kind.code());
            assert!(found.ideas()[0].contains("payments") || kind == Cascade || kind == Models);
        }
    }

    #[test]
    fn a_step_that_only_may_happen_is_not_sure() {
        let mut graph = Graph::default();
        let a = graph.node("A");
        graph.edge(a, a, Sure::May, "A may send A".into());
        assert!(!graph.found(Kind::Events)[0].sure);
    }

    #[test]
    fn only_a_comment_with_the_code_and_a_reason_allows() {
        assert!(allowed("    # vector2: allow circle.events ends after one", "circle.events"));
        assert!(!allowed("# vector2: allow circle.events", "circle.events"));
        assert!(!allowed("# vector2: allow circle.models ok", "circle.events"));
        assert!(!allowed("vector2: allow circle.events ok", "circle.events"));
    }
}
