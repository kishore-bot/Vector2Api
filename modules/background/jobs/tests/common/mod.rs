//! The queue on SQLite, with the fake engine of `engine.rs`.
//! Build the libraries first (`cargo build -p v2-jobs -p v2-sqlite`).

// Each test file is its own program and uses a part of this.
#![allow(dead_code, unused_imports)]

mod engine;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use v2_abi::{Answer, Cell, Value};
use v2_loader::{CallError, KindEntry, Loaded, Section, Set, Value as Setting, load};

use engine::FakeEngine;
pub use engine::{Def, Part, Run, job};

/// How an app of a test is opened.
pub struct Options {
    pub jobs: Vec<Def>,
    pub lease: i64,
    pub workers: i64,
}

pub struct App {
    // Dropped first: a run that nobody answered ends before the set closes.
    runs: Receiver<Run>,
    stall: Arc<Mutex<Option<(&'static str, Duration)>>>,
    set: Arc<Set>,
    _root: TempDir,
}

fn built() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target"), PathBuf::from)
        .join("debug")
}

fn install(root: &Path, name: &str, manifest: &str, library: bool) {
    let folder = root.join(name);
    fs::create_dir_all(&folder).expect("folder");
    fs::write(folder.join("module.toml"), manifest).expect("manifest");
    if library {
        let file = format!("{}v2_{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
        fs::copy(built().join(file), folder.join(v2_loader::LIBRARY)).expect("the module is built");
    }
}

/// An app whose database is `jobs.db` in `data`, so it can be opened again.
pub fn open(data: &Path, options: Options) -> App {
    let app = unmade(data, options);
    // A database in a file has no tables yet: they are made as `vector2 db create` does.
    let words = [text("create")];
    let folder = data.display().to_string();
    let args = [text(""), text(&folder), Cell::list(&words).expect("short"), text("dev")];
    app.call("db.command/1", &args).expect("makes the tables");
    app.call("jobs.ready/1", &[]).expect("ready");
    app
}

/// The app before its tables are made and before `ready`, as a command finds it
/// that runs before `vector2 migrate`.
pub fn unmade(data: &Path, options: Options) -> App {
    let root = TempDir::new().expect("temp");
    let db = "[module]\nname = \"db\"\nabout = \"x\"\nstate = \"trial\"\nlibrary = false\n";
    install(root.path(), "db", db, false);
    let sqlite = "[module]\nname = \"sqlite\"\nabout = \"x\"\nstate = \"trial\"\nneeds = [\"db\"]\n\
        gives = [\"db.load/1\", \"db.run/1\", \"db.begin/1\", \"db.end/1\", \"db.command/1\"]\n";
    install(root.path(), "sqlite", sqlite, true);
    install(root.path(), "jobs", include_str!("../../module.toml"), true);
    let loaded: Vec<Loaded> = ["db", "sqlite", "jobs"].map(|name| load(root.path(), name).expect("loads")).into();

    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("jobs.db".into()));
    let mut database = Section::empty();
    database.set("folder", Setting::Text(data.display().to_string()));
    database.add_entry("", entry);
    let mut jobs = Section::empty();
    jobs.set("poll", Setting::Text("50ms".into()));
    jobs.set("lease", Setting::Int(options.lease));
    jobs.set("workers", Setting::Int(options.workers));
    let kinds = vec![KindEntry { entry: String::new(), module: "sqlite".into(), section: "db".into() }];
    let sections = [("sqlite".into(), database), ("jobs".into(), jobs)];
    let set = Arc::new(Set::open(&loaded, &sections, kinds, 64).expect("opens"));

    let (send, runs) = channel();
    let stall = Arc::new(Mutex::new(None));
    set.bind_doors(Arc::new(FakeEngine { jobs: options.jobs, runs: send, stall: Arc::clone(&stall) }));
    let app = App { runs, stall, set, _root: root };
    app.call("jobs.load/1", &[]).expect("loads the tables");
    app
}

fn block_on<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> T {
    let (send, receive) = channel();
    let waker = std::task::Waker::from(Arc::new(Wake(send)));
    let mut context = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        receive.recv_timeout(Duration::from_secs(20)).expect("an answer comes");
    }
}

struct Wake(Sender<()>);

impl std::task::Wake for Wake {
    fn wake(self: Arc<Self>) {
        // The test may have ended.
        let _ = self.0.send(());
    }
}

pub fn text(value: &str) -> Cell<'_> {
    Cell::text(value).expect("short")
}

fn id_of(answer: Result<Answer, CallError>) -> Result<String, String> {
    match answer {
        Ok(answer) => match answer.cell() {
            Value::Text(id) => Ok(id.to_owned()),
            other => panic!("{other:?}"),
        },
        Err(error) => Err(error.code.to_string()),
    }
}

impl App {
    pub fn call(&self, service: &str, args: &[Cell<'_>]) -> Result<Answer, CallError> {
        let args = Cell::list(args).expect("short");
        let target = self.set.target(service, "").expect("given");
        block_on(self.set.call(target, &args))
    }

    pub fn stall(&self, name: &'static str, pause: Duration) {
        *self.stall.lock().expect("lock") = Some((name, pause));
    }

    /// The next run that the module asks for.
    pub fn run(&self) -> Run {
        self.runs.recv_timeout(Duration::from_secs(20)).expect("a run comes")
    }

    /// The next run, which must be of this job.
    pub fn run_of(&self, name: &str) -> Run {
        let run = self.run();
        assert_eq!(run.name, name);
        run
    }

    /// No run is asked for in this time.
    pub fn quiet(&self, time: Duration) {
        if let Ok(run) = self.runs.recv_timeout(time) {
            panic!("{} ran", run.name);
        }
    }

    /// `jobs.batch/1` with `items` inputs `{}`, for `tenant` and `user`.
    pub fn batch(&self, name: &str, items: usize, key: Option<&str>, then: Option<&str>) -> String {
        let inputs: Vec<Cell<'_>> = (0..items).map(|_| Cell::bytes(b"{}").expect("short")).collect();
        let none = Cell::list(&[]).expect("short");
        let asker = [Cell::int(0), text("acme"), text("ann"), none, Cell::bool(false)];
        let args = [
            text(name),
            Cell::list(&inputs).expect("short"),
            Cell::NULL,
            key.map_or(Cell::NULL, text),
            then.map_or(Cell::NULL, text),
            Cell::list(&asker).expect("short"),
            Cell::NULL,
        ];
        id_of(self.call("jobs.batch/1", &args)).expect("a batch")
    }

    fn about(&self, service: &str, id: &str, tenant: &str, user: &str, more: &[Cell<'_>]) -> Result<Answer, String> {
        let none = Cell::list(&[]).expect("short");
        let asker = [Cell::int(0), text(tenant), text(user), none, Cell::bool(false)];
        let mut args = vec![text(id), Cell::list(&asker).expect("short")];
        args.extend_from_slice(more);
        self.call(service, &args).map_err(|error| error.code.to_string())
    }

    /// `(total, done, dead, dropped, state, cancelled)`, or the code of the error.
    pub fn progress(&self, id: &str, tenant: &str, user: &str) -> Result<(i64, i64, i64, i64, String, bool), String> {
        let answer = self.about("jobs.batch_progress/1", id, tenant, user, &[])?;
        let Value::List(cells) = answer.cell() else { panic!("no list") };
        let int = |at: usize| match cells[at].get() {
            Value::Int(value) => value,
            other => panic!("{other:?}"),
        };
        let (Value::Text(state), Value::Bool(cancelled)) = (cells[4].get(), cells[5].get()) else {
            panic!("another form of progress");
        };
        Ok((int(0), int(1), int(2), int(3), state.to_owned(), cancelled))
    }

    pub fn cancel(&self, id: &str, tenant: &str, user: &str) -> Result<(), String> {
        self.about("jobs.batch_cancel/1", id, tenant, user, &[Cell::NULL]).map(drop)
    }

    /// Waits until the batch is over.
    pub fn ended(&self, id: &str) -> (i64, i64, i64, i64, String, bool) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let found = self.progress(id, "acme", "ann").expect("mine");
            if found.4 == "ended" {
                return found;
            }
            assert!(Instant::now() < until, "the batch stays {found:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// `jobs.saga_start/1` at this method.
    pub fn start(&self, method: &str, input: &str) -> Result<String, String> {
        let none = Cell::list(&[]).expect("short");
        let asker = [Cell::int(0), text("acme"), text("ann"), none, Cell::bool(false)];
        let args = [
            text(method),
            Cell::bytes(input.as_bytes()).expect("short"),
            Cell::NULL,
            Cell::list(&asker).expect("short"),
            Cell::NULL,
        ];
        id_of(self.call("jobs.saga_start/1", &args))
    }

    pub fn command(&self, words: &str) -> (i64, String) {
        let words: Vec<Cell<'_>> = words.split_whitespace().map(text).collect();
        let args = [text(""), text("."), Cell::list(&words).expect("short"), text("dev")];
        let answer = self.call("jobs.command/1", &args).expect("answers");
        let Value::List(cells) = answer.cell() else { panic!("no list") };
        match (cells[0].get(), cells[1].get()) {
            (Value::Int(exit), Value::Text(shown)) => (exit, shown.to_owned()),
            other => panic!("{other:?}"),
        }
    }

    /// Waits until `vector2 jobs sagas` shows this text.
    pub fn sagas_show(&self, part: &str) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let (_, shown) = self.command("sagas");
            if shown.contains(part) {
                return;
            }
            assert!(Instant::now() < until, "{shown}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
