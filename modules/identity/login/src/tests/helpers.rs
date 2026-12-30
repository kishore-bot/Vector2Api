//! A state on the memory store, with its own clock and a box that keeps the mails.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use v2_sdk::{Error, Val};

use super::memory::Memory;
use crate::flows::session::Tokens;
use crate::flows::{Caller, admin};
use crate::mail::{Letter, Outbox};
use crate::members::{Forgetting, Memberships};
use crate::secret::Secret;
use crate::state::State;
use crate::store::Account;

pub(super) const PASSWORD: &str = "correct horse battery";
pub(super) const ORIGIN: &str = "https://example.org";
pub(super) const START: i64 = 1_800_000_000;

#[derive(Default, Clone)]
pub(super) struct Mails(Arc<Mutex<Vec<(String, String)>>>);

impl Mails {
    pub(super) fn all(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The code after `#token=` of the last mail with a link.
    pub(super) fn code(&self) -> String {
        let (_, text) = self.all().into_iter().rfind(|(_, text)| text.contains("#token=")).expect("a mail");
        let after = text.split("#token=").nth(1).expect("a link");
        after.split_whitespace().next().expect("a code").to_owned()
    }
}

impl Outbox for Mails {
    fn send(&self, letter: Letter) -> Pin<Box<dyn Future<Output = Result<(), Error>> + '_>> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.push((letter.to, letter.text.expose().to_owned()));
        Box::pin(async { Ok(()) })
    }
}

/// Stands for the module `roles`: keeps whose roles it was asked to remove.
#[derive(Default, Clone)]
pub(super) struct Forgotten(Arc<Mutex<Vec<(String, String)>>>);

impl Forgotten {
    pub(super) fn all(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Memberships for Forgotten {
    fn forget<'a>(&'a self, tenant: &'a str, user: &'a str, _transaction: Option<i64>) -> Forgetting<'a> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push((tenant.to_owned(), user.to_owned()));
        Box::pin(async { Ok(()) })
    }
}

pub(super) struct Rig {
    pub(super) state: Arc<State>,
    pub(super) store: Arc<Memory>,
    pub(super) mails: Mails,
    pub(super) forgotten: Forgotten,
    /// What was written to the log of the app.
    pub(super) lines: Arc<Mutex<Vec<String>>>,
    clock: Arc<AtomicI64>,
}

impl Rig {
    pub(super) fn pass(&self, seconds: i64) {
        self.clock.fetch_add(seconds, Ordering::Relaxed);
    }

    /// An account of the tenant `acme`.
    pub(super) async fn account(&self, name: &str, permissions: &[&str]) -> Account {
        let permissions: Vec<String> = permissions.iter().map(|p| (*p).to_owned()).collect();
        let password = Secret::new(PASSWORD.into());
        admin::create(&self.state, "acme", name, &password, &permissions).await.expect("made")
    }

    pub(super) async fn log_in(&self, name: &str) -> Tokens {
        let password = Secret::new(PASSWORD.into());
        crate::flows::sign_in::log_in(&self.state, name, &password, "", None, None).await.expect("in")
    }
}

pub(super) fn caller(account: &Account) -> Caller {
    Caller { tenant: account.tenant.clone(), user: account.id.clone(), limited: false, permissions: Vec::new() }
}

pub(super) fn list(items: &[&str]) -> Val {
    Val::list(items.iter().map(|item| Val::from(*item)))
}

/// Everything switched on; `change` adds or replaces settings.
pub(super) fn rig(change: &[(&str, Val)]) -> Rig {
    worker(change, Arc::default(), Arc::new(AtomicI64::new(START)), true)
}

/// An app without the module `mail`.
pub(super) fn rig_without_mail() -> Rig {
    worker(&[("reset_url", Val::Null)], Arc::default(), Arc::new(AtomicI64::new(START)), false)
}

/// Another worker of the same app: the same database and the same clock.
pub(super) fn second(first: &Rig, change: &[(&str, Val)]) -> Rig {
    worker(change, first.store.clone(), first.clock.clone(), true)
}

fn worker(change: &[(&str, Val)], store: Arc<Memory>, clock: Arc<AtomicI64>, mail: bool) -> Rig {
    let mut pairs: Vec<(String, Val)> = [
        ("flavor", Val::from("dev")),
        ("sign_up", Val::Bool(true)),
        ("tenant", Val::from("acme")),
        ("api_keys", Val::Bool(true)),
        ("totp", Val::Bool(true)),
        ("data", Val::from("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=")),
        ("origins", list(&[ORIGIN])),
        ("passkeys", Val::from("example.org")),
        ("reset_url", Val::from("https://example.org/reset")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for (key, value) in change {
        pairs.retain(|(k, _)| k != key);
        pairs.push(((*key).to_owned(), value.clone()));
    }
    let config = crate::settings::Config::from_pairs(pairs).expect("settings");
    let mails = Mails::default();
    let forgotten = Forgotten::default();
    let read = Arc::clone(&clock);
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let written = Arc::clone(&lines);
    let outbox = mail.then(|| Box::new(mails.clone()) as Box<dyn Outbox>);
    let (state, _) = State::new(
        config,
        store.clone(),
        outbox,
        Some(Box::new(forgotten.clone())),
        Arc::new(move || read.load(Ordering::Relaxed)),
        Arc::new(move |_, line: &str| written.lock().unwrap_or_else(PoisonError::into_inner).push(line.to_owned())),
    )
    .expect("state");
    Rig { state: Arc::new(state), store, mails, forgotten, lines, clock }
}

/// Runs a test where `spawn_local` works, and lets the spawned work end.
pub(super) fn run<F: Future>(work: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    tokio::task::LocalSet::new().block_on(&runtime, work)
}

/// Lets the work behind an answer run.
pub(super) async fn settle() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
}
