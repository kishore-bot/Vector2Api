//! Batches, with the fake engine of `common`. Not run yet: tests run after all
//! coding.

mod common;

use std::time::Duration;

use common::{App, Def, Options, job, open};
use tempfile::TempDir;

const SEND: Def = job("Mail.send", &[]);
const DONE: Def = job("Mail.done", &["end"]);

fn app(jobs: Vec<Def>, lease: i64) -> (TempDir, App) {
    let data = TempDir::new().expect("temp");
    let app = open(data.path(), Options { jobs, lease, workers: 8 });
    (data, app)
}

/// Both answers arrive before either end is read: whichever closes the batch,
/// only one adds `then`. It cannot force both commits to come before both
/// closes.
#[test]
fn two_last_jobs_that_end_together_add_then_once() {
    let (_data, app) = app(vec![SEND, DONE], 60);
    let id = app.batch("Mail.send", 2, None, Some("Mail.done"));
    let (first, second) = (app.run_of("Mail.send"), app.run_of("Mail.send"));
    first.ok();
    second.ok();
    app.run_of("Mail.done").ok();
    app.quiet(Duration::from_secs(2));
    assert_eq!(app.ended(&id), (2, 2, 0, 0, "ended".into(), false));
}

#[test]
fn then_gets_the_numbers_of_the_batch() {
    let (_data, app) = app(vec![SEND, DONE], 60);
    let id = app.batch("Mail.send", 3, None, Some("Mail.done"));
    app.run_of("Mail.send").ok();
    app.run_of("Mail.send").ok();
    let broken = app.run_of("Mail.send");
    let dead = broken.id.clone();
    broken.fail();
    let then = app.run_of("Mail.done");
    let end = &then.input["end"];
    assert_eq!(end["batch"], id.as_str());
    assert_eq!((&end["total"], &end["done"], &end["dead"], &end["dropped"]), (&3.into(), &2.into(), &1.into(), &0.into()));
    assert_eq!(end["cancelled"], false);
    assert_eq!(end["failed"][0]["job"], dead.as_str());
    assert_eq!(end["failed"][0]["error"], "Broken");
    then.ok();
}

#[test]
fn a_cancel_drops_the_waiting_jobs_and_the_running_one_ends() {
    let one_at_a_time = Def { concurrency: 1, ..SEND };
    let (_data, app) = app(vec![one_at_a_time, DONE], 60);
    let id = app.batch("Mail.send", 3, None, Some("Mail.done"));
    let running = app.run_of("Mail.send");
    app.cancel(&id, "acme", "ann").expect("cancels");
    assert_eq!(app.progress(&id, "acme", "ann").expect("mine"), (3, 0, 0, 2, "cancelling".into(), true));
    running.ok();
    let then = app.run_of("Mail.done");
    let end = &then.input["end"];
    assert_eq!((&end["done"], &end["dropped"]), (&1.into(), &2.into()));
    assert_eq!(end["cancelled"], true);
    then.ok();
    assert_eq!(app.ended(&id), (3, 1, 0, 2, "ended".into(), true));
}

/// More than one block of 500: every job is stored and every waiting one goes.
#[test]
fn a_batch_of_several_blocks_is_stored_and_cancelled_whole() {
    let one_at_a_time = Def { concurrency: 1, ..SEND };
    let (_data, app) = app(vec![one_at_a_time], 60);
    let id = app.batch("Mail.send", 1201, None, None);
    let running = app.run_of("Mail.send");
    assert_eq!(app.progress(&id, "acme", "ann").expect("mine").0, 1201);
    app.cancel(&id, "acme", "ann").expect("cancels");
    running.ok();
    assert_eq!(app.ended(&id), (1201, 1, 0, 1200, "ended".into(), true));
}

#[test]
fn a_crash_of_the_last_job_ends_the_batch() {
    let (_data, app) = app(vec![SEND, DONE], 2);
    app.stall("Mail.send", Duration::from_secs(4));
    let id = app.batch("Mail.send", 1, None, Some("Mail.done"));
    // The answer of the stopped worker never counts: its lease is over.
    let _lost = app.run_of("Mail.send");
    let then = app.run_of("Mail.done");
    assert_eq!(then.input["end"]["dead"], 1);
    assert_eq!(then.input["end"]["failed"][0]["error"], "JobCrashed");
    then.ok();
    assert_eq!(app.ended(&id), (1, 0, 1, 0, "ended".into(), false));
}

#[test]
fn a_key_gives_the_running_batch_and_a_new_one_after_it() {
    let (_data, app) = app(vec![SEND], 60);
    let first = app.batch("Mail.send", 1, Some("day-1"), None);
    assert_eq!(app.batch("Mail.send", 1, Some("day-1"), None), first);
    app.run_of("Mail.send").ok();
    app.ended(&first);
    assert_ne!(app.batch("Mail.send", 1, Some("day-1"), None), first);
}

#[test]
fn another_user_and_another_tenant_find_no_batch() {
    let (_data, app) = app(vec![SEND], 60);
    let id = app.batch("Mail.send", 1, None, None);
    for (tenant, user) in [("acme", "bob"), ("other", "ann")] {
        assert_eq!(app.progress(&id, tenant, user), Err("E_NOT_FOUND".to_owned()));
        assert_eq!(app.cancel(&id, tenant, user), Err("E_NOT_FOUND".to_owned()));
    }
    assert!(app.progress(&id, "acme", "ann").is_ok());
}
