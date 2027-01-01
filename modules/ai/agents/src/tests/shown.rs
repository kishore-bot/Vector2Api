//! What Vector Studio and `vector2 pulse --agents` see of the runs of the real
//! loop.

use std::path::Path;

use v2_agent_journal::{Journal, read};
use v2_studio_format::AgentRun;

use super::{World, agent, ann, answer, block_on, calls};
use crate::declare::Agent;
use crate::fit::Input;

fn recorded(says: impl IntoIterator<Item = crate::model::Said>, app: &Path, texts: bool) -> World {
    let mut world = World::new(says);
    world.fake.journal = Some(Journal::new(app, texts));
    world
}

fn runs(app: &Path) -> Vec<AgentRun> {
    read(app, false).agents
}

fn steps(run: &AgentRun) -> Vec<(&str, &str, &str)> {
    run.steps.iter().map(|one| (one.kind.as_str(), one.name.as_str(), one.status.as_str())).collect()
}

fn written(app: &Path) -> String {
    let files = std::fs::read_dir(app.join(".vector/pulse/agents")).expect("folder").flatten();
    files.map(|one| std::fs::read_to_string(one.path()).expect("file")).collect()
}

#[test]
fn a_tool_call_an_approval_and_the_answer_are_steps_in_order() {
    let app = tempfile::tempdir().expect("app");
    let says = [calls(&[("Orders__get", "{}")]), calls(&[("Orders__cancel", r#"{"order":7}"#)]), answer("done")];
    let world = recorded(says, app.path(), false);
    block_on(async {
        let run = world.run().start(&ann(), &agent(), "cancel 7", "t1").await.expect("runs");
        assert_eq!(runs(app.path())[0].state, "waiting");
        let approval = run.digest.clone();
        world.run().decide(&ann(), &run.id, &approval, true).await.expect("yes");
        let run = world.run().seen(&ann(), &run.id).await.expect("seen");
        world.run().resume(&ann(), &agent(), run, "t2").await.expect("goes on");
    });
    let found = runs(app.path());
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].state.as_str(), found[0].input_tokens, found[0].output_tokens), ("done", 30, 15));
    let expected = [
        ("model", "model", "done"),
        ("tool", "Orders.get", "done"),
        ("model", "model", "done"),
        ("approval", "Orders.cancel", "asked"),
        ("approval", "Orders.cancel", "approved"),
        ("tool", "Orders.cancel", "done"),
        ("model", "model", "done"),
    ];
    assert_eq!(steps(&found[0]), expected);
    assert!(found[0].steps.iter().all(|one| one.ms.is_some()));
}

#[test]
fn a_result_that_is_sent_shorter_is_a_step() {
    let app = tempfile::tempdir().expect("app");
    let world = recorded([calls(&[("Orders__get", "{}")]), answer("done")], app.path(), false);
    "x".repeat(3000).clone_into(&mut world.fake.data.borrow_mut());
    let small = Agent { input: Some(Input { most: 2000, redacts: false }), ..agent() };
    block_on(world.run().start(&ann(), &small, "show", "t1")).expect("runs");
    let expected =
        [("model", "model", "done"), ("tool", "Orders.get", "done"), ("result", "Orders.get", "cut"), ("model", "model", "done")];
    assert_eq!(steps(&runs(app.path())[0]), expected);
}

#[test]
fn a_failure_a_limit_and_a_stop_are_said_with_their_names() {
    let app = tempfile::tempdir().expect("app");
    // No answer of the model at all: it cannot be asked.
    let world = recorded([], app.path(), false);
    block_on(world.run().start(&ann(), &agent(), "MARK", "t1")).expect("runs");
    let failed = &runs(app.path())[0];
    assert_eq!((failed.state.as_str(), failed.limit.as_deref()), ("failed", None));
    assert!(failed.error.is_some(), "{failed:?}");
    assert_eq!(steps(failed), [("model", "model", "failed")]);
    assert!(!written(app.path()).contains("MARK"));

    let app = tempfile::tempdir().expect("app");
    let many = (0..4).map(|_| calls(&[("Orders__get", "{}")]));
    let world = recorded(many, app.path(), false);
    block_on(world.run().start(&ann(), &agent(), "again", "t1")).expect("runs");
    assert_eq!(runs(app.path())[0].limit.as_deref(), Some("max_rounds"));

    let app = tempfile::tempdir().expect("app");
    let world = recorded([calls(&[("Orders__cancel", "{}")])], app.path(), false);
    block_on(async {
        let run = world.run().start(&ann(), &agent(), "cancel", "t1").await.expect("runs");
        assert!(world.run().stop(&ann(), &run.id).await.expect("stop"));
    });
    assert_eq!(runs(app.path())[0].state, "stopped");
}

#[test]
fn a_tool_the_agent_does_not_have_keeps_no_words_of_the_model() {
    let app = tempfile::tempdir().expect("app");
    let says = [calls(&[("MARK_<img>", "{}")]), answer("no")];
    let world = recorded(says, app.path(), true);
    block_on(world.run().start(&ann(), &agent(), "go", "t1")).expect("runs");
    let run = &runs(app.path())[0];
    assert_eq!(steps(run)[1], ("guard", "unknown tool", "refused"));
    assert!(!written(app.path()).contains("MARK"));
}

#[test]
fn texts_are_written_only_when_asked_for() {
    for texts in [false, true] {
        let app = tempfile::tempdir().expect("app");
        let says = [calls(&[("Orders__get", r#"{"note":"MARK-arguments"}"#)]), answer("MARK-answer")];
        let world = recorded(says, app.path(), texts);
        block_on(world.run().start(&ann(), &agent(), "MARK-question", "t1")).expect("runs");
        let files = written(app.path());
        for mark in ["MARK-arguments", "MARK-answer", "MARK-question"] {
            assert_eq!(files.contains(mark), texts, "{mark}: {files}");
        }
    }
}

#[test]
fn a_cancelled_request_leaves_no_step_running() {
    let app = tempfile::tempdir().expect("app");
    let world = recorded([], app.path(), false);
    world.fake.hangs.set(true);
    block_on(async {
        let agent = agent();
        let who = ann();
        let run = world.run();
        let cancelled = tokio::time::timeout(std::time::Duration::from_millis(20), run.start(&who, &agent, "go", "t1"));
        assert!(cancelled.await.is_err());
    });
    let run = &runs(app.path())[0];
    assert_eq!((run.state.as_str(), run.input_tokens), ("stopped", 0));
    assert_eq!(steps(run), [("model", "model", "uncertain")]);
}
