//! Approvals: one yes, for one call, for a short time, from the right person.

use super::*;
use crate::memo::{Run, State};

const CANCEL: (&str, &str) = ("Orders__cancel", r#"{"id":"7"}"#);

async fn waiting(world: &World) -> Run {
    let run = world.run().start(&ann(), &agent(), "cancel order 7", "t1").await.expect("run");
    assert_eq!(run.state, State::Waiting);
    assert!(world.fake.ran.borrow().is_empty(), "nothing runs before the yes");
    run
}

#[test]
fn a_yes_counts_once_and_only_for_these_arguments() {
    block_on(async {
        let world = World::new([calls(&[CANCEL]), answer("done")]);
        let run = waiting(&world).await;
        let other = "0".repeat(64);
        assert!(world.run().decide(&ann(), &run.id, &other, true).await.is_err(), "other arguments");
        assert!(world.run().decide(&ann(), &run.id, "", true).await.is_err());
        let approved = world.run().decide(&ann(), &run.id, &run.digest, true).await.expect("yes");
        let first = approved.clone();
        let done = world.run().resume(&ann(), &agent(), approved, "t2").await.expect("goes on");
        assert_eq!(done.state, State::Done);
        assert_eq!(world.fake.ran.borrow().len(), 1);
        assert!(world.run().decide(&ann(), &run.id, &run.digest, true).await.is_err(), "used");
        world.run().resume(&ann(), &agent(), first, "t3").await.expect("an old copy");
        assert_eq!(world.fake.ran.borrow().len(), 1, "a yes never runs twice");
    });
}

#[test]
fn an_old_yes_is_worthless_and_is_asked_again() {
    block_on(async {
        let world = World::new([calls(&[CANCEL])]);
        let run = waiting(&world).await;
        let approved = world.run().decide(&ann(), &run.id, &run.digest, true).await.expect("yes");
        world.book.pass(11 * 60);
        let again = world.run().resume(&ann(), &agent(), approved, "t2").await.expect("asked");
        assert_eq!(again.state, State::Waiting);
        assert!(world.fake.ran.borrow().is_empty());
    });
}

#[test]
fn a_no_is_told_to_the_model_and_nothing_runs() {
    block_on(async {
        let world = World::new([calls(&[CANCEL]), answer("kept")]);
        let run = waiting(&world).await;
        let declined = world.run().decide(&ann(), &run.id, &run.digest, false).await.expect("no");
        let done = world.run().resume(&ann(), &agent(), declined, "t2").await.expect("goes on");
        assert_eq!((done.state, done.body.steps[0].status.as_str()), (State::Done, "declined"));
        assert!(world.fake.ran.borrow().is_empty());
    });
}

#[test]
fn only_the_right_person_may_say_yes() {
    block_on(async {
        let mut world = World::new([calls(&[CANCEL])]);
        let run = waiting(&world).await;
        let key = Who { limited: true, ..ann() };
        assert!(world.run().decide(&key, &run.id, &run.digest, true).await.is_err());
        let bob = who("acme", "bob", &["agents.approve"]);
        assert!(world.run().decide(&bob, &run.id, &run.digest, true).await.is_err(), "no approve setting");
        let other = who("other", "ann", &["agents.approve"]);
        assert!(world.run().seen(&other, &run.id).await.is_err(), "another tenant");
        assert!(world.run().decide(&other, &run.id, &run.digest, true).await.is_err());
        assert!(!world.run().stop(&other, &run.id).await.expect("stop"));
        assert!(world.run().waiting(&other).await.expect("list").is_empty());
        {
            let _tool = world.busy.enter(&ann());
            assert!(world.run().decide(&ann(), &run.id, &run.digest, true).await.is_err(), "from a tool");
        }
        world.settings.approve = "agents.approve".to_owned();
        let approved = world.run().decide(&bob, &run.id, &run.digest, true).await.expect("bob may");
        assert!(world.run().resume(&bob, &agent(), approved, "t2").await.is_err(), "not with bob's rights");
        assert!(world.fake.ran.borrow().is_empty());
    });
}

#[test]
fn a_yes_is_worthless_when_the_arguments_changed() {
    block_on(async {
        let world = World::new([calls(&[CANCEL])]);
        let run = waiting(&world).await;
        let mut approved = world.run().decide(&ann(), &run.id, &run.digest, true).await.expect("yes");
        r#"{"id":"8"}"#.clone_into(&mut approved.body.turns[0].calls[0].arguments);
        let again = world.run().resume(&ann(), &agent(), approved, "t2").await.expect("asked");
        assert_eq!(again.state, State::Waiting);
        assert_ne!(again.digest, run.digest);
        assert!(world.fake.ran.borrow().is_empty());
    });
}
