//! The rules of the runner, with a queue and an engine that are fakes. Time is
//! the paused time of tokio.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use tokio::task::{JoinSet, LocalSet};
use tokio::time::sleep;
use v2_sdk::Error;

use super::Runner;
use crate::registry::{Job, Registry};
use crate::run::judge::Rules;
use crate::run::port::{Claim, Claimed, End, Port, WorkCall};

#[derive(Default)]
struct State {
    ready: VecDeque<(String, String)>,
    full: Vec<String>,
    /// How long a work takes.
    work: Duration,
    renews: bool,
    started: Vec<String>,
    finished: Vec<String>,
    ends: Vec<(String, End)>,
}

#[derive(Clone)]
struct Fake(Rc<RefCell<State>>);

fn claimed(id: &str, name: &str) -> Claimed {
    Claimed {
        id: id.into(),
        name: name.into(),
        tenant: "acme".into(),
        user: String::new(),
        permissions: Vec::new(),
        limited: false,
        input: b"{}".to_vec(),
        attempt: 1,
        tries: 3,
        left: 2,
    }
}

impl Port for Fake {
    async fn look(&self, names: Vec<String>, many: i64) -> Result<Vec<(String, String)>, Error> {
        let state = self.0.borrow();
        let found = state.ready.iter().filter(|(_, name)| names.contains(name));
        Ok(found.take(many as usize).cloned().collect())
    }

    async fn claim(&self, id: &str, slot: &str, _: i64, _: &str, _: i64) -> Result<Claim, Error> {
        let mut state = self.0.borrow_mut();
        if state.full.iter().any(|name| name == slot) {
            return Ok(Claim::Full);
        }
        let Some(at) = state.ready.iter().position(|(one, _)| one == id) else {
            return Ok(Claim::Gone);
        };
        state.ready.remove(at);
        Ok(Claim::Job(Box::new(claimed(id, slot))))
    }

    async fn renew(&self, _: &str, _: &str, _: i64) -> Result<bool, Error> {
        Ok(self.0.borrow().renews)
    }

    async fn end(&self, id: &str, _: &str, end: &End, _: Option<&[u8]>) -> Result<bool, Error> {
        self.0.borrow_mut().ends.push((id.into(), end.clone()));
        Ok(true)
    }

    async fn work(&self, call: WorkCall) -> Result<(i64, Vec<u8>), Error> {
        let time = {
            let mut state = self.0.borrow_mut();
            state.started.push(call.id.clone());
            state.work
        };
        sleep(time).await;
        self.0.borrow_mut().finished.push(call.id);
        Ok((200, Vec::new()))
    }

    fn warn(&self, _: &str) {}

    fn warn_rarely(&self, _: &'static str, _: &str) {}
}

fn job(name: &str, deadline: i64) -> Job {
    Job {
        number: 0,
        name: name.into(),
        retries: 2,
        deadline,
        concurrency: 4,
        priority: 0,
        allow: None,
        aliases: Vec::new(),
        schedule: None,
        required: Vec::new(),
        parameters: Vec::new(),
        part: crate::saga::Part::Job,
    }
}

fn runner(fake: &Fake, places: usize, deadline: i64) -> Runner<Fake> {
    let jobs = Registry::of(vec![job("A.a", deadline), job("B.b", deadline)]).expect("good");
    let rules = Rules { lease: 3, retry_base: 1, retry_max: 60 };
    Runner { port: fake.clone(), jobs: Arc::new(jobs), rules, places: Arc::new(AtomicUsize::new(places)) }
}

fn fake(ready: &[(&str, &str)], work: u64) -> Fake {
    let state = State {
        ready: ready.iter().map(|(id, name)| ((*id).into(), (*name).into())).collect(),
        work: Duration::from_secs(work),
        renews: true,
        ..State::default()
    };
    Fake(Rc::new(RefCell::new(state)))
}

fn run(test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build();
    LocalSet::new().block_on(&runtime.expect("a runtime"), test);
}

#[test]
fn only_the_free_places_are_filled_and_a_full_name_does_not_hide_others() {
    run(async {
        let fake = fake(&[("1", "A.a"), ("2", "A.a"), ("3", "B.b"), ("4", "B.b"), ("5", "B.b")], 1);
        fake.0.borrow_mut().full.push("A.a".into());
        let mut running = JoinSet::new();
        assert_eq!(runner(&fake, 1, 30).fill(&mut running).await, 1);
        while running.join_next().await.is_some() {}
        assert_eq!(fake.0.borrow().started, ["3"]);
        assert_eq!(fake.0.borrow().ends, [("3".into(), End::Done)]);
    });
}

#[test]
fn a_lost_lease_stops_the_work_and_stores_nothing() {
    run(async {
        let fake = fake(&[("1", "A.a")], 60);
        fake.0.borrow_mut().renews = false;
        let mut running = JoinSet::new();
        runner(&fake, 2, 120).fill(&mut running).await;
        while running.join_next().await.is_some() {}
        assert!(fake.0.borrow().finished.is_empty());
        assert!(fake.0.borrow().ends.is_empty());
    });
}

#[test]
fn stopping_drops_the_running_work() {
    run(async {
        let fake = fake(&[("1", "A.a")], 60);
        let mut running = JoinSet::new();
        runner(&fake, 2, 120).fill(&mut running).await;
        sleep(Duration::from_secs(1)).await;
        drop(running);
        sleep(Duration::from_secs(120)).await;
        assert_eq!(fake.0.borrow().started, ["1"]);
        assert!(fake.0.borrow().finished.is_empty());
    });
}

#[test]
fn a_try_after_its_deadline_is_tried_again() {
    run(async {
        let fake = fake(&[("1", "A.a")], 60);
        let mut running = JoinSet::new();
        runner(&fake, 2, 1).fill(&mut running).await;
        while running.join_next().await.is_some() {}
        let ends = fake.0.borrow().ends.clone();
        assert!(matches!(&ends[0].1, End::Again { back: false, error: Some((class, _)), .. }
            if class == "DeadlineExceeded"));
    });
}

#[test]
fn many_full_names_do_not_hide_the_one_behind_them() {
    run(async {
        let ready: Vec<(String, String)> = ["A.a", "B.b", "C.c", "D.d", "E.e"]
            .iter()
            .flat_map(|name| (0..4).map(move |at| (format!("{name}{at}"), (*name).to_owned())))
            .collect();
        let fake = fake(&[], 1);
        fake.0.borrow_mut().ready = ready.into();
        fake.0.borrow_mut().full = ["A.a", "B.b", "C.c", "D.d"].map(str::to_owned).to_vec();
        let names = ["A.a", "B.b", "C.c", "D.d", "E.e"].map(|name| job(name, 30));
        let jobs = Registry::of(names.to_vec()).expect("good");
        let mut one_place = runner(&fake, 1, 30);
        one_place.jobs = Arc::new(jobs);
        let mut running = JoinSet::new();
        assert_eq!(one_place.fill(&mut running).await, 1);
        while running.join_next().await.is_some() {}
        assert_eq!(fake.0.borrow().started, ["E.e0"]);
    });
}

#[test]
fn a_stop_takes_nothing_new_and_waits_for_the_running_try() {
    run(async {
        let fake = fake(&[("1", "A.a"), ("2", "A.a")], 5);
        let wake = tokio::sync::Notify::new();
        let stop = sleep(Duration::from_secs(1));
        runner(&fake, 1, 30).run(&wake, Duration::from_secs(1), stop).await;
        assert_eq!(fake.0.borrow().started, ["1"]);
        assert_eq!(fake.0.borrow().ends, [("1".into(), End::Done)]);
    });
}
