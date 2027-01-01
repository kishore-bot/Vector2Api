//! Finds code that holds up the asyncio loop, and says where it is.
//!
//! A thread asks the loop for an answer every `EVERY`. When none comes within
//! `slow_step`, it reads the innermost line of application code on the loop's
//! thread and logs it. The thread waits without the GIL. It takes the GIL only
//! for the asks and for a report, so an idle app costs a few wake-ups a second.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pyo3::prelude::*;

/// How often the loop is asked.
const EVERY: Duration = Duration::from_millis(250);
/// After this long a call is written down although it has not ended.
const STUCK: Duration = Duration::from_secs(5);
/// The same place is reported at most this often.
const REPORT_EVERY: Duration = Duration::from_secs(60);
/// Bounds the memory of the reports. Reached only by a program with many places.
const MAX_PLACES: usize = 1000;

#[derive(Default)]
struct Mark {
    /// The last ask that the loop answered.
    answered: u64,
    stopped: bool,
}

/// What the thread and its owner share.
#[derive(Default)]
struct Flag {
    mark: Mutex<Mark>,
    moved: Condvar,
}

#[derive(Debug, PartialEq, Eq)]
enum Wait {
    Answered,
    Late,
    Stopped,
}

impl Flag {
    fn lock(&self) -> MutexGuard<'_, Mark> {
        self.mark.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn answer(&self, ask: u64) {
        let mut mark = self.lock();
        mark.answered = mark.answered.max(ask);
        self.moved.notify_all();
    }

    fn stop(&self) {
        self.lock().stopped = true;
        self.moved.notify_all();
    }

    /// Waits for the answer to `ask`, for `limit` at most when there is one.
    fn wait_for(&self, ask: u64, limit: Option<Duration>) -> Wait {
        let open = |mark: &mut Mark| mark.answered < ask && !mark.stopped;
        let guard = self.lock();
        let guard = match limit {
            Some(limit) => {
                self.moved
                    .wait_timeout_while(guard, limit, open)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => self
                .moved
                .wait_while(guard, open)
                .unwrap_or_else(PoisonError::into_inner),
        };
        match (guard.stopped, guard.answered >= ask) {
            (true, _) => Wait::Stopped,
            (false, true) => Wait::Answered,
            (false, false) => Wait::Late,
        }
    }

    /// Sleeps for `span` unless stopped. True when stopped.
    fn pause(&self, span: Duration) -> bool {
        let guard = self.lock();
        let (guard, _) = self
            .moved
            .wait_timeout_while(guard, span, |mark| !mark.stopped)
            .unwrap_or_else(PoisonError::into_inner);
        guard.stopped
    }
}

/// The loop calls this with each ask. It runs on the asyncio thread.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Beat {
    flag: Arc<Flag>,
}

#[pymethods]
impl Beat {
    fn __call__(&self, ask: u64) {
        self.flag.answer(ask);
    }
}

/// The watchdog of one server. Ends with `end`, or without waiting on drop.
pub(crate) struct Watchdog {
    flag: Arc<Flag>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    /// Starts the thread for a loop that runs on the calling thread. None when
    /// `limit` is zero.
    pub fn start(
        py: Python<'_>,
        event_loop: &Py<PyAny>,
        limit: Duration,
    ) -> PyResult<Option<Self>> {
        if limit.is_zero() {
            return Ok(None);
        }
        let flag = Arc::new(Flag::default());
        let watch = Watch::new(py, event_loop, limit, flag.clone())?;
        let thread = thread::Builder::new()
            .name("vector2-watchdog".into())
            .spawn(move || watch.run())?;
        Ok(Some(Self {
            flag,
            thread: Some(thread),
        }))
    }

    /// Ends the thread and waits for it. Call without the GIL held, because
    /// the thread may be waiting for it.
    pub fn end(mut self) {
        self.flag.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        // Does not wait: the thread ends at its next check, and it holds only
        // what it needs to finish.
        self.flag.stop();
    }
}

/// What the thread needs. It reads these, and keeps the reports.
struct Watch {
    flag: Arc<Flag>,
    event_loop: Py<PyAny>,
    beat: Py<Beat>,
    /// Identity of the asyncio thread, as `sys._current_frames` keys it.
    thread: u64,
    limit: Duration,
    /// Frames there are skipped.
    libraries: Libraries,
    reports: Reports,
}

impl Watch {
    fn new(
        py: Python<'_>,
        event_loop: &Py<PyAny>,
        limit: Duration,
        flag: Arc<Flag>,
    ) -> PyResult<Self> {
        let thread: u64 = py
            .import("threading")?
            .call_method0("get_ident")?
            .extract()?;
        let libraries = Libraries::of(py)?;
        let beat = Py::new(py, Beat { flag: flag.clone() })?;
        Ok(Self {
            flag,
            event_loop: event_loop.clone_ref(py),
            beat,
            thread,
            limit,
            libraries,
            reports: Reports::default(),
        })
    }

    fn run(mut self) {
        let mut ask = 0;
        loop {
            ask += 1;
            let began = Instant::now();
            if Python::attach(|py| self.ask(py, ask)).is_err() {
                return; // the loop is closed
            }
            match self.flag.wait_for(ask, Some(self.limit)) {
                Wait::Answered => {
                    if self.flag.pause(EVERY) {
                        return;
                    }
                }
                Wait::Stopped => return,
                Wait::Late => {
                    let place = Python::attach(|py| self.place(py));
                    let mut heard = self.flag.wait_for(ask, Some(STUCK));
                    if heard == Wait::Late {
                        // It may never end, and then no later line would say where it is.
                        self.report(place.as_deref(), began.elapsed(), "has held up all requests for");
                        heard = self.flag.wait_for(ask, None);
                    }
                    if heard == Wait::Stopped {
                        return;
                    }
                    self.report(place.as_deref(), began.elapsed(), "held up all requests for at least");
                }
            }
        }
    }

    fn ask(&self, py: Python<'_>, ask: u64) -> PyResult<()> {
        let beat = self.beat.bind(py);
        self.event_loop
            .bind(py)
            .call_method1("call_soon_threadsafe", (beat, ask))
            .map(drop)
    }

    /// The innermost line of application code on the loop's thread.
    fn place(&self, py: Python<'_>) -> Option<String> {
        let frames = py
            .import("sys")
            .ok()?
            .call_method0("_current_frames")
            .ok()?;
        let mut frame = Some(frames.get_item(self.thread).ok()?);
        while let Some(current) = frame {
            let code = current.getattr("f_code").ok()?;
            let file: String = code.getattr("co_filename").ok()?.extract().ok()?;
            if !self.libraries.has(&file) {
                let name: String = code.getattr("co_qualname").ok()?.extract().ok()?;
                let line: Option<u32> = current.getattr("f_lineno").ok()?.extract().ok()?;
                return Some(format!("{name} ({file}:{})", line.unwrap_or(0)));
            }
            let back = current.getattr("f_back").ok()?;
            frame = (!back.is_none()).then_some(back);
        }
        None
    }

    fn report(&mut self, place: Option<&str>, held: Duration, what: &str) {
        let Some(place) = place else { return };
        if !self.reports.allow(place, Instant::now()) {
            return;
        }
        let message = format!(
            "{place} {what} {} ms. Put the slow call into a method \
             with @on(blocking), or @on(cpu) for a calculation, and await it.",
            held.as_millis()
        );
        Python::attach(|py| {
            // A failing logger must not end the watchdog.
            let _ = py
                .import("logging")
                .and_then(|logging| logging.call_method1("getLogger", ("vector2",)))
                .and_then(|log| log.call_method1("warning", (message,)));
        });
    }
}

/// Which files are no code of the app.
pub(crate) struct Libraries {
    /// The folder of `vector2`.
    ours: String,
    stdlib: String,
}

impl Libraries {
    pub(crate) fn of(py: Python<'_>) -> PyResult<Self> {
        let file: String = py.import("vector2")?.getattr("__file__")?.extract()?;
        let ours = Path::new(&file)
            .parent()
            .map(|folder| folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stdlib = py.import("sysconfig")?.call_method1("get_path", ("stdlib",))?.extract()?;
        Ok(Self { ours, stdlib })
    }

    pub(crate) fn has(&self, file: &str) -> bool {
        is_library(file, &self.ours, &self.stdlib)
    }
}

/// True for frames that are not application code: our own package, the
/// standard library, generated code and installed packages.
pub(crate) fn is_library(file: &str, ours: &str, stdlib: &str) -> bool {
    (!ours.is_empty() && file.starts_with(ours))
        || (!stdlib.is_empty() && file.starts_with(stdlib))
        || file.starts_with('<')
        || file.contains("site-packages")
}

/// Remembers when each place was last reported.
#[derive(Default)]
struct Reports {
    last: HashMap<String, Instant>,
}

impl Reports {
    fn allow(&mut self, place: &str, now: Instant) -> bool {
        if let Some(&at) = self.last.get(place)
            && now.duration_since(at) < REPORT_EVERY
        {
            return false;
        }
        if self.last.len() >= MAX_PLACES {
            self.last.clear();
        }
        self.last.insert(place.to_owned(), now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_application_frames_are_reported() {
        let (ours, stdlib) = ("/pkg/vector2", "/usr/lib/python3.15");
        assert!(is_library("/pkg/vector2/_loop.py", ours, stdlib));
        assert!(is_library(
            "/usr/lib/python3.15/json/__init__.py",
            ours,
            stdlib
        ));
        assert!(is_library("/venv/site-packages/x.py", ours, stdlib));
        assert!(is_library("<frozen importlib>", ours, stdlib));
        assert!(!is_library("/app/main.py", ours, stdlib));
    }

    #[test]
    fn a_place_is_reported_once_a_minute() {
        let mut reports = Reports::default();
        let start = Instant::now();
        assert!(reports.allow("a", start));
        assert!(!reports.allow("a", start + Duration::from_secs(59)));
        assert!(reports.allow("a", start + Duration::from_secs(60)));
        assert!(reports.allow("b", start));
    }

    #[test]
    fn the_report_memory_is_bounded() {
        let mut reports = Reports::default();
        let now = Instant::now();
        for number in 0..=MAX_PLACES {
            reports.allow(&number.to_string(), now);
        }
        assert!(reports.last.len() <= MAX_PLACES);
    }

    #[test]
    fn an_answer_ends_a_wait_and_a_stop_ends_all() {
        let flag = Flag::default();
        assert_eq!(flag.wait_for(1, Some(Duration::from_millis(1))), Wait::Late);
        flag.answer(1);
        assert_eq!(
            flag.wait_for(1, Some(Duration::from_millis(1))),
            Wait::Answered
        );
        flag.stop();
        assert_eq!(flag.wait_for(2, None), Wait::Stopped);
        assert!(flag.pause(Duration::from_secs(60)));
    }
}
