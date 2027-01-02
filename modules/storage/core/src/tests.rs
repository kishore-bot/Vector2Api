//! The rules of an upload's end, with a provider that only writes down what it was
//! asked to do.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::Notify;
use v2_sdk::Error;

use crate::asker::Asker;
use crate::backend::{Backend, Fut, Reader, Upload};
use crate::buffer::Budget;
use crate::error::{no_file, uncertain};
use crate::io::Jobs;
use crate::path::Key;
use crate::range::Range;
use crate::settings::{Entries, Kind, Settings};
use crate::storage::Storage;

/// What the fake provider was asked, and how its commit behaves.
#[derive(Default)]
struct Script {
    log: Mutex<Vec<&'static str>>,
    fail_commit: Mutex<bool>,
    /// A commit waits for this when `hold` is set.
    go_on: Notify,
    hold: Mutex<bool>,
    /// How many of the next aborts fail.
    fail_aborts: Mutex<u32>,
}

fn get<T: Copy>(value: &Mutex<T>) -> T {
    *value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Script {
    fn note(&self, what: &'static str) {
        self.log.lock().unwrap_or_else(PoisonError::into_inner).push(what);
    }

    fn log(&self) -> Vec<&'static str> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

thread_local! {
    /// The script of the test on this thread: `Backend::open` takes no argument for it.
    static SCRIPT: std::cell::RefCell<Arc<Script>> = std::cell::RefCell::default();
}

struct Fake(Arc<Script>);
struct FakeUpload(Arc<Script>);
struct Empty;

impl Reader for Empty {
    fn size(&self) -> u64 {
        0
    }

    fn next(&mut self) -> Fut<'_, Option<Bytes>> {
        Box::pin(async { Ok(None) })
    }
}

impl Upload for FakeUpload {
    fn write(&mut self, _data: Bytes) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn commit(&mut self) -> Fut<'_, ()> {
        let script = Arc::clone(&self.0);
        Box::pin(async move {
            script.note("commit");
            if get(&script.hold) {
                script.go_on.notified().await;
            }
            if get(&script.fail_commit) {
                return Err(uncertain());
            }
            script.note("committed");
            Ok(())
        })
    }

    fn abort(&mut self) -> Fut<'_, ()> {
        self.0.note("abort");
        let mut left = self.0.fail_aborts.lock().unwrap_or_else(PoisonError::into_inner);
        let fails = *left > 0;
        *left = left.saturating_sub(1);
        Box::pin(async move {
            match fails {
                true => Err(uncertain()),
                false => Ok(()),
            }
        })
    }

    fn discard(&mut self) {}
}

impl Backend for Fake {
    const NAME: &'static str = "fake";
    const KIND: Kind = Kind::Local;
    const RELEASE: &'static str = "0";

    fn open(_settings: &Settings, _jobs: Jobs, _budget: Budget) -> Result<Self, Error> {
        Ok(Self(SCRIPT.with(|script| Arc::clone(&script.borrow()))))
    }

    fn begin(&self, _key: Key) -> Fut<'_, Box<dyn Upload>> {
        let upload = FakeUpload(Arc::clone(&self.0));
        Box::pin(async move { Ok(Box::new(upload) as Box<dyn Upload>) })
    }

    fn read(&self, _key: Key, _range: Range) -> Fut<'_, Box<dyn Reader>> {
        Box::pin(async { Ok(Box::new(Empty) as Box<dyn Reader>) })
    }

    fn size(&self, _key: Key) -> Fut<'_, Option<u64>> {
        Box::pin(async { Ok(None) })
    }

    fn delete(&self, _key: Key) -> Fut<'_, ()> {
        Box::pin(async { Err(no_file()) })
    }

    fn list(&self, _folder: Key, _limit: usize) -> Fut<'_, Vec<(Key, u64)>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn storage() -> (Storage<Fake>, Arc<Script>) {
    let script = SCRIPT.with(|script| Arc::clone(&script.borrow()));
    let storage = Storage::<Fake>::new(Entries::one_for_tests()).expect("storage");
    (storage, script)
}

fn caller() -> Option<Asker> {
    Some(Asker { handle: 1, tenant: "t".to_owned(), user: "u".to_owned(), permissions: Vec::new() })
}

#[tokio::test]
async fn a_failed_commit_is_cancelled_and_keeps_its_error() {
    let (storage, script) = storage();
    *script.fail_commit.lock().unwrap() = true;
    let id = storage.begin(&caller(), "", "a.txt").await.unwrap();
    let error = storage.end(&caller(), "", id, true).await.unwrap_err();
    assert_eq!(error.code(), "E_UNCERTAIN");
    // Refused, so the client sees the code and its 502; the upload is still undone.
    assert_eq!(error.status(), Error::refused("E_UNCERTAIN", "").status());
    assert_eq!(script.log(), ["commit", "abort"]);
}

#[tokio::test]
async fn a_caller_who_leaves_does_not_stop_the_commit() {
    let (storage, script) = storage();
    *script.hold.lock().unwrap() = true;
    let id = storage.begin(&caller(), "", "a.txt").await.unwrap();
    let end = {
        let storage = storage.clone();
        tokio::spawn(async move { storage.end(&caller(), "", id, true).await })
    };
    while script.log().is_empty() {
        tokio::task::yield_now().await;
    }
    end.abort();
    assert!(end.await.is_err());
    script.go_on.notify_one();
    while script.log().len() < 2 {
        tokio::task::yield_now().await;
    }
    assert_eq!(script.log(), ["commit", "committed"]);
}

#[tokio::test(start_paused = true)]
async fn an_idle_upload_is_aborted_without_another_call() {
    let (storage, script) = storage();
    let _id = storage.begin(&caller(), "", "a.txt").await.unwrap();
    tokio::time::sleep(Duration::from_secs(121)).await;
    assert_eq!(script.log(), ["abort"]);
}

#[tokio::test(start_paused = true)]
async fn an_abort_that_failed_is_tried_again_and_only_so_often() {
    for (fails, aborts) in [(2, 3), (100, 5)] {
        let (storage, script) = storage();
        *script.fail_aborts.lock().unwrap() = fails;
        let said = Arc::new(Mutex::new(Vec::new()));
        let heard = said.clone();
        storage.warn_with(move |line| heard.lock().unwrap().push(line.to_owned()));
        let before = script.log().len();
        let id = storage.begin(&caller(), "", "a.txt").await.unwrap();
        storage.end(&caller(), "", id, false).await.unwrap_err();
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert_eq!(script.log().len() - before, aborts, "{fails} failures");
        let said = said.lock().unwrap();
        assert_eq!(said.len(), aborts.min(fails as usize), "{said:?}");
        assert_eq!(said.iter().any(|line| line.contains("given up")), fails as usize > aborts);
    }
}

#[tokio::test]
async fn stopping_the_module_cancels_what_is_open() {
    let (storage, script) = storage();
    let _id = storage.begin(&caller(), "", "a.txt").await.unwrap();
    drop(storage);
    assert_eq!(script.log(), ["abort"]);
}

/// A link needs no login, so whoever holds one of a tenant must not be able to
/// take the seats of everybody else.
#[tokio::test]
async fn links_of_one_tenant_do_not_take_every_seat() {
    let (storage, _) = storage();
    let link = |tenant: &str| {
        let who = Some(Asker { tenant: tenant.to_owned(), ..caller().expect("one") });
        let storage = &storage;
        async move { storage.link(&who, "", "a.txt", 60, false).await.expect("a link") }
    };
    let (ours, theirs) = (link("t").await, link("other").await);
    let mut held = Vec::new();
    while held.len() <= crate::limits::MAX_STREAMS {
        let Ok(open) = storage.read_link("", &ours, None).await else { break };
        held.push(open);
    }
    assert_eq!(held.len(), 128);
    // The signed-in reads of the tenant have seats of their own.
    storage.open(&caller(), "", "a.txt", None).await.map(drop).expect("open");
    storage.read_link("", &theirs, None).await.map(drop).expect("another tenant");
    held.pop();
    storage.read_link("", &ours, None).await.map(drop).expect("the seat came back");
}
