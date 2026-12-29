//! Sagas, with the fake engine of `common`. Not run yet: tests run after all
//! coding.

mod common;

use std::time::{Duration, Instant};

use common::{App, Def, Options, Part, job, open};
use tempfile::TempDir;

const fn step(name: &'static str, place: i64, undo: &'static str, parameters: &'static [&'static str]) -> Def {
    Def { part: Part::Step(place, undo), ..job(name, parameters) }
}

const fn undo(name: &'static str, parameters: &'static [&'static str]) -> Def {
    Def { part: Part::Undo, ..job(name, parameters) }
}

const INPUT: &str = r#"{"order":"o-1"}"#;

/// reserve (undo release), charge (undo refund), ship (no undo).
fn order() -> Vec<Def> {
    vec![
        step("Order.reserve", 0, "release", &["order"]),
        step("Order.charge", 1, "refund", &["order", "reserve"]),
        step("Order.ship", 2, "", &["order", "charge"]),
        undo("Order.release", &["order", "reserve"]),
        undo("Order.refund", &["order", "charge"]),
    ]
}

fn app(jobs: Vec<Def>, lease: i64) -> (TempDir, App) {
    let data = TempDir::new().expect("temp");
    let app = open(data.path(), Options { jobs, lease, workers: 8 });
    (data, app)
}

#[test]
fn the_answers_reach_the_later_steps() {
    let (_data, app) = app(order(), 60);
    app.start("Order.reserve", INPUT).expect("starts");
    let reserve = app.run_of("Order.reserve");
    assert_eq!(reserve.input["order"], "o-1");
    reserve.answer(200, r#""r-1""#);
    let charge = app.run_of("Order.charge");
    assert_eq!((&charge.input["order"], &charge.input["reserve"]), (&"o-1".into(), &"r-1".into()));
    charge.answer(200, r#""c-1""#);
    let ship = app.run_of("Order.ship");
    assert_eq!(ship.input["charge"], "c-1");
    ship.ok();
    app.sagas_show("no sagas run or wait");
}

#[test]
fn a_dead_step_runs_the_undos_in_reverse_order() {
    let (_data, app) = app(order(), 60);
    app.start("Order.reserve", INPUT).expect("starts");
    app.run_of("Order.reserve").answer(200, r#""r-1""#);
    app.run_of("Order.charge").answer(200, r#""c-1""#);
    app.run_of("Order.ship").fail();
    let refund = app.run_of("Order.refund");
    assert_eq!(refund.input["charge"], "c-1");
    refund.ok();
    let release = app.run_of("Order.release");
    assert_eq!(release.input["reserve"], "r-1");
    release.ok();
    app.sagas_show("no sagas run or wait");
}

#[test]
fn a_dead_undo_stops_the_saga_and_retry_goes_on_with_the_same_job() {
    let (_data, app) = app(order(), 60);
    let id = app.start("Order.reserve", INPUT).expect("starts");
    app.run_of("Order.reserve").ok();
    app.run_of("Order.charge").ok();
    app.run_of("Order.ship").fail();
    let refund = app.run_of("Order.refund");
    let job = refund.id.clone();
    refund.fail();
    app.sagas_show("stopped");
    // Nothing is passed over: the earlier undo does not run.
    app.quiet(Duration::from_secs(2));
    assert_eq!(app.command(&format!("sagas retry {id}")).0, 0);
    let again = app.run_of("Order.refund");
    assert_eq!(again.id, job);
    again.ok();
    app.run_of("Order.release").ok();
    app.sagas_show("no sagas run or wait");
}

#[test]
fn a_changed_class_makes_the_job_wait_and_uses_no_try() {
    let data = TempDir::new().expect("temp");
    let mut jobs = order();
    jobs[0].retries = 3;
    // The first app stores the saga and runs nothing.
    let first = open(data.path(), Options { jobs: jobs.clone(), lease: 60, workers: 0 });
    first.start("Order.reserve", INPUT).expect("starts");
    drop(first);
    jobs[2].name = "Order.deliver";
    let second = open(data.path(), Options { jobs, lease: 60, workers: 8 });
    second.quiet(Duration::from_secs(3));
    let (_, shown) = second.command("list");
    assert!(shown.contains("Order.reserve  waiting  tries 0 left 4"), "{shown}");
    assert!(shown.contains("SagaChanged"), "{shown}");
}

#[test]
fn an_answer_over_64_kib_is_undone_with_its_own_answer() {
    let (_data, app) = app(order(), 60);
    app.start("Order.reserve", INPUT).expect("starts");
    app.run_of("Order.reserve").answer(200, r#""r-1""#);
    let large = "x".repeat(70_000);
    app.run_of("Order.charge").answer(200, &format!("\"{large}\""));
    let refund = app.run_of("Order.refund");
    assert_eq!(refund.input["charge"], large.as_str());
    refund.ok();
    app.run_of("Order.release").ok();
    app.sagas_show("no sagas run or wait");
}

#[test]
fn a_start_on_a_later_step_is_refused() {
    let (_data, app) = app(order(), 60);
    assert_eq!(app.start("Order.charge", INPUT), Err("E_VALIDATION".to_owned()));
    app.quiet(Duration::from_secs(1));
}

/// A dead step is run by hand after its saga went on. Its job ends a second
/// time, and the saga stays where it is: no step runs and no undo runs twice.
#[test]
fn a_second_end_of_the_same_job_moves_nothing() {
    let (_data, app) = app(order(), 60);
    app.start("Order.reserve", INPUT).expect("starts");
    app.run_of("Order.reserve").ok();
    app.run_of("Order.charge").ok();
    let ship = app.run_of("Order.ship");
    let dead = ship.id.clone();
    ship.fail();
    let refund = app.run_of("Order.refund");
    assert_eq!(app.command(&format!("retry {dead}")).0, 0);
    let until = Instant::now() + Duration::from_secs(20);
    while !app.command("dead").1.contains("SagaMoved") {
        assert!(Instant::now() < until, "the second end does not come");
        std::thread::sleep(Duration::from_millis(50));
    }
    app.quiet(Duration::from_secs(1));
    refund.ok();
    app.run_of("Order.release").ok();
    app.quiet(Duration::from_secs(1));
    app.sagas_show("no sagas run or wait");
}

/// A worker stops, its lease ends and the job runs again. The answer of the
/// first run is ignored: the next step runs once, with the second answer.
#[test]
fn the_answer_of_a_lost_run_is_ignored() {
    let mut jobs = order();
    jobs[0].retries = 1;
    let (_data, app) = app(jobs, 2);
    app.stall("Order.reserve", Duration::from_secs(4));
    app.start("Order.reserve", INPUT).expect("starts");
    let first = app.run_of("Order.reserve");
    let second = app.run_of("Order.reserve");
    assert_eq!(second.id, first.id);
    second.answer(200, r#""r-2""#);
    let charge = app.run_of("Order.charge");
    first.answer(200, r#""r-1""#);
    app.quiet(Duration::from_millis(1500));
    assert_eq!(charge.input["reserve"], "r-2");
    charge.ok();
    app.run_of("Order.ship").ok();
    app.sagas_show("no sagas run or wait");
}
