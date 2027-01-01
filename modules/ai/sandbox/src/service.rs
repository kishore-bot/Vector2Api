//! `sandbox.run/1` and `sandbox.permission/1`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::outcome::{Limits, MOST_CODE, Outcome};
use crate::places::Places;
use crate::settings::SandboxSettings;

pub struct State {
    settings: SandboxSettings,
    places: Places,
}

impl State {
    pub(crate) fn new(settings: SandboxSettings) -> Self {
        Self { settings, places: Places::default() }
    }
}

/// One of the `runs` places, given back when the process is gone.
struct Place(Arc<State>, String);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.places.give_back(&self.1);
    }
}

/// Sets the flag when the caller stops waiting, so the process is killed.
struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
fn isolated(settings: &SandboxSettings, code: &str, limits: &Limits, cancel: &AtomicBool) -> Result<Outcome, Error> {
    crate::linux::run(settings.python.as_deref(), &settings.folder, code, limits, cancel)
}

#[cfg(not(target_os = "linux"))]
fn isolated(_: &SandboxSettings, _: &str, _: &Limits, _: &AtomicBool) -> Result<Outcome, Error> {
    Err(Error::refused(
        "E_UNAVAILABLE",
        "the sandbox needs the isolation of Linux, so on this system no code is run. Run the app on Linux (or WSL)",
    ))
}

/// The text, and a shorter time than `[sandbox] seconds` if the caller asks.
fn asked(args: &Args<'_>, limits: &Limits) -> Result<(String, Limits), Error> {
    let invalid = |message| Error::refused("E_INVALID", message);
    // Two: a caller from before the sandbox knew tenants.
    if !(2..=3).contains(&args.len()) {
        return Err(invalid("the call takes the code, the seconds and the caller"));
    }
    let code = args.text(0)?;
    if code.len() > MOST_CODE || code.contains('\0') {
        return Err(invalid("give Python code of at most 64 KiB without NUL characters"));
    }
    let mut limits = limits.clone();
    if !args.is_null(1) {
        let seconds = u64::try_from(args.int(1)?).unwrap_or(0);
        if seconds == 0 || seconds > limits.seconds {
            return Err(invalid("seconds must be from 1 to [sandbox] seconds"));
        }
        limits.seconds = seconds;
    }
    Ok((code.to_owned(), limits))
}

/// The tenant of the caller cell `[handle, tenant, user, permissions]`; "" for
/// a job or an app without tenants.
fn tenant(args: &Args<'_>) -> Result<String, Error> {
    if args.len() < 3 || args.is_null(2) {
        return Ok(String::new());
    }
    Ok(args.list(2)?.text(1)?.to_owned())
}

/// `[code, stdout, stderr, timed out, truncated]`.
fn cell(done: Outcome) -> Val {
    Val::list([
        Val::Int(done.code),
        Val::from(done.stdout),
        Val::from(done.stderr),
        Val::Bool(done.timed_out),
        Val::Bool(done.truncated),
    ])
}

/// `[code, seconds or NULL, caller or NULL]` -> the outcome.
pub(crate) fn run(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(|args| asked(&args, &state.settings.limits));
    let tenant = call.args().and_then(|args| tenant(&args));
    Box::pin(async move {
        let ((code, limits), tenant) = (asked?, tenant?);
        if !state.places.take(&tenant, state.settings.runs, Instant::now()) {
            return Err(Error::refused("E_BUSY", "too many sandbox runs at once ([sandbox] runs). Try again"));
        }
        let place = Place(state, tenant);
        let cancel = Cancel(Arc::new(AtomicBool::new(false)));
        let flag = cancel.0.clone();
        let (tell, told) = tokio::sync::oneshot::channel();
        // The thread lives as long as the process: the process dies with its parent thread.
        std::thread::Builder::new()
            .name("v2-sandbox".to_owned())
            .spawn(move || {
                let done = isolated(&place.0.settings, &code, &limits, &flag);
                drop(place);
                let _ = tell.send(done);
            })
            .map_err(|error| Error::failed("sandbox", format!("no thread for the run: {error}")))?;
        let done = told.await.map_err(|_| Error::failed("sandbox", "the run ended without an answer"))??;
        drop(cancel);
        Ok(Reply::Value(cell(done)))
    })
}

/// The permission of `[sandbox] permission`, or NULL.
pub(crate) fn permission(state: &Arc<State>, _: Args<'_>) -> Result<Reply, Error> {
    let permission = state.settings.permission.clone();
    Ok(Reply::Value(permission.map_or(Val::Null, Val::from)))
}
