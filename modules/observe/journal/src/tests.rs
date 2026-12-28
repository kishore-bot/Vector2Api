//! Bounded lists, hidden secrets, joined parts and ended workers.

use std::fs;

use crate::{Coding, Ended, Journal, MOST_RUNS, MOST_STEPS, MOST_TEXT, read, safe_text};

fn raw(app: &std::path::Path) -> String {
    let folder = app.join(".vector/pulse/agents");
    let files = fs::read_dir(folder).expect("folder").flatten();
    files.map(|one| fs::read_to_string(one.path()).expect("file")).collect()
}

#[test]
fn the_newest_runs_and_steps_stay() {
    let app = tempfile::tempdir().expect("folder");
    let journal = Journal::new(app.path(), false);
    for number in 0..MOST_RUNS + 1 {
        journal.run(&format!("r{number:03}"), "Help.ask");
    }
    let last = format!("r{MOST_RUNS:03}");
    for _ in 0..MOST_STEPS + 1 {
        let step = journal.step(&last, "tool", "Orders.get", "running", None);
        journal.end(&last, step, &Ended { status: "done", ..Ended::default() });
    }
    journal.flush().expect("write");
    let view = read(app.path(), true);
    assert_eq!(view.agents.len(), MOST_RUNS);
    assert!(!view.agents.iter().any(|run| run.run == "r000"));
    let run = view.agents.iter().find(|run| run.run == last).expect("the newest");
    assert_eq!((run.steps.len(), run.dropped_steps), (MOST_STEPS, 1));
}

#[test]
fn texts_are_off_by_default_and_redacted_when_on() {
    let app = tempfile::tempdir().expect("folder");
    let journal = Journal::new(app.path(), false);
    journal.run("r1", "Help.ask");
    journal.question("r1", "MARK-question");
    journal.answer("r1", "MARK-answer");
    journal.step("r1", "tool", "Orders.get", "done", Some(r#"{"note":"MARK-arguments"}"#));
    journal.flush().expect("write");
    assert!(!raw(app.path()).contains("MARK"), "{}", raw(app.path()));

    let journal = Journal::new(app.path(), true);
    journal.run("r2", "Help.ask");
    // The key stands over the cut: it is hidden before the cut is made.
    let secret = "sk-ant-abcdefghijklmnopqrstuvwxyz012345";
    journal.question("r2", &format!("{} {secret}", "a".repeat(MOST_TEXT - 12)));
    journal.step("r2", "tool", "Orders.get", "done", Some(r#"{"password":"hunter2hunter2"}"#));
    journal.flush().expect("write");
    let written = raw(app.path());
    assert!(!written.contains("sk-ant") && !written.contains("hunter2"), "{written}");
    assert!(written.contains("aaaa"));
    assert!(safe_text(&"é".repeat(400)).len() <= MOST_TEXT);
}

#[test]
fn parts_of_one_run_are_joined_and_an_ended_worker_is_seen() {
    let app = tempfile::tempdir().expect("folder");
    let journal = Journal::new(app.path(), false);
    journal.run("r1", "Help.ask");
    journal.step("r1", "model", "model", "running", None);
    journal.flush().expect("write");
    let folder = app.path().join(".vector/pulse/agents");
    let own = folder.join(format!("run-{}.json", std::process::id()));
    let text = fs::read_to_string(&own).expect("file");
    let mut view: v2_studio_format::AgentsView = serde_json::from_str(&text).expect("json");
    // The same run in the file of another worker, which ended long ago.
    view.written_ms = 1;
    view.agents[0].updated_ms = 1;
    view.agents[0].state = "waiting".to_owned();
    fs::write(folder.join("run-1.json"), serde_json::to_vec(&view).expect("json")).expect("write");
    let joined = read(app.path(), true);
    assert_eq!((joined.agents.len(), joined.agents[0].steps.len()), (1, 2));
    assert_eq!(joined.agents[0].state, "thinking");
    // Alone, the part of an ended worker does not think for ever.
    fs::remove_file(&own).expect("remove");
    view.agents[0].state = "thinking".to_owned();
    fs::write(folder.join("run-1.json"), serde_json::to_vec(&view).expect("json")).expect("write");
    let lost = read(app.path(), true);
    assert_eq!((lost.agents[0].state.as_str(), lost.agents[0].steps[0].status.as_str()), ("lost", "uncertain"));
}

#[test]
fn coding_calls_are_listed_only_when_asked_for() {
    let app = tempfile::tempdir().expect("folder");
    let coding = Coding::new(app.path());
    coding.asked("find", 5, true).expect("write");
    coding.asked("check", 9, false).expect("write");
    let view = read(app.path(), true);
    let seen: Vec<_> = view.coding.iter().map(|one| (one.tool.as_str(), one.ok)).collect();
    assert_eq!(seen, [("check", false), ("find", true)]);
    assert!(read(app.path(), false).coding.is_empty());
    assert!(app.path().join(".vector/.gitignore").exists());
}

#[test]
fn names_of_runs_without_a_database_do_not_meet() {
    let app = tempfile::tempdir().expect("folder");
    let journal = Journal::new(app.path(), false);
    journal.run("m1", "Help.ask");
    journal.step("m1", "model", "model", "running", None);
    journal.state("m1", "stopped", None, None);
    journal.flush().expect("write");
    let run = &read(app.path(), false).agents[0];
    assert!(run.run.starts_with("m1-"), "{}", run.run);
    assert_eq!(run.steps[0].status, "uncertain");
}
