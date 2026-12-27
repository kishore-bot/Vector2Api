//! What is removed, and by whom.

use v2_sdk::Val;

use super::*;
use crate::memory::tables::{DROP_OLD_NOTES, OLD_NOTES};
use crate::book::{Book, tables};
use crate::memo::State;
use crate::start::unknown_source;

#[test]
fn only_an_own_run_that_ended_is_forgotten() {
    block_on(async {
        let world = World::new([answer("done"), calls(&[("Orders__cancel", "{}")])]);
        let done = world.run().start(&ann(), &agent(), "hello", "t").await.expect("run");
        for other in [who("acme", "bob", &[]), who("other", "ann", &[])] {
            let why = world.run().forget(&other, &done.id).await.expect_err("foreign");
            assert_eq!(why.code(), "E_NOT_FOUND");
        }
        {
            let _tool = world.busy.enter(&ann());
            assert!(world.run().forget(&ann(), &done.id).await.is_err(), "from a tool");
        }
        world.run().forget(&ann(), &done.id).await.expect("own and ended");
        assert!(world.run().seen(&ann(), &done.id).await.is_err());
        let waiting = world.run().start(&ann(), &agent(), "cancel", "t2").await.expect("run");
        assert_eq!(waiting.state, State::Waiting);
        let why = world.run().forget(&ann(), &waiting.id).await.expect_err("not ended");
        assert_eq!(why.code(), "E_CONFLICT");
    });
}

#[test]
fn old_runs_go_and_a_living_lease_keeps_one() {
    block_on(async {
        let mut world = World::new([answer("done"), calls(&[("Orders__cancel", "{}")])]);
        // The question stays open for a day, longer than the runs are kept.
        world.settings.approval_minutes = 24 * 60;
        let done = world.run().start(&ann(), &agent(), "hello", "t").await.expect("run");
        let waiting = world.run().start(&ann(), &agent(), "cancel", "t2").await.expect("run");
        crate::clean::once(&world.book, 3600).await.expect("clean");
        assert!(world.run().seen(&ann(), &done.id).await.is_ok(), "not old yet");
        world.book.pass(3601);
        crate::clean::once(&world.book, 3600).await.expect("clean");
        assert!(world.run().seen(&ann(), &done.id).await.is_err());
        assert!(world.book.get("acme", &waiting.id).await.expect("book").is_some(), "its lease lives");
        world.book.pass(24 * 3600);
        crate::clean::once(&world.book, 3600).await.expect("clean");
        assert!(world.book.get("acme", &waiting.id).await.expect("book").is_none());
    });
}

#[test]
fn every_function_but_the_clean_up_names_the_tenant() {
    let clean = [tables::OLD_RUNS, tables::DROP_OLD_RUNS, tables::OLD_SPEND, tables::DROP_OLD_SPEND];
    let clean = clean.into_iter().chain([OLD_NOTES, DROP_OLD_NOTES]);
    let names: Vec<String> = clean.map(|fun| format!("{:?}", fun.0)).collect();
    for function in tables::functions() {
        let text = format!("{function:?}");
        // The ids of these two come from a page that names the tenant and the user.
        let cleans = names.iter().any(|name| text.contains(&format!("Fun({name})"))) || text.contains("Fun(\"drop_");
        assert!(cleans != text.contains("tenant"), "{text}");
    }
}

#[test]
fn a_source_that_rag_does_not_have_is_found() {
    let known = Val::list([Val::from("manuals")]);
    assert_eq!(unknown_source(&known, ["manuals"]).expect("list"), None);
    assert_eq!(unknown_source(&known, ["manuals", "faq"]).expect("list"), Some("faq"));
    assert!(unknown_source(&Val::Null, ["faq"]).is_err());
}

#[test]
fn keep_is_a_time_from_an_hour_to_ten_years() {
    let read = |value: Val| AgentsSettings::from_pairs(vec![("keep".to_owned(), value)]);
    assert_eq!(read(Val::from("2d")).expect("good").keep, 172_800);
    assert_eq!(AgentsSettings::default().keep, 30 * 86_400);
    for wrong in [Val::Int(60), Val::from("4000d"), Val::from("soon"), Val::Bool(true)] {
        assert!(read(wrong).is_err());
    }
}
