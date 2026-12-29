//! The queue on SQLite in memory, through the services for other modules: two
//! takers, lost leases, crashes, retries, many jobs of one tenant and the commands.
//! Build the libraries first (`cargo build -p v2-jobs -p v2-sqlite`). Not run yet:
//! tests run after all coding.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use tempfile::TempDir;
use v2_abi::{Answer, Cell, Value};
use v2_loader::{CallError, KindEntry, Loaded, Section, Set, Value as Setting, load};

struct App {
    _root: TempDir,
    set: Arc<Set>,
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

fn app() -> App {
    let root = TempDir::new().expect("temp");
    let db = "[module]\nname = \"db\"\nabout = \"x\"\nstate = \"trial\"\nlibrary = false\n";
    install(root.path(), "db", db, false);
    let sqlite = "[module]\nname = \"sqlite\"\nabout = \"x\"\nstate = \"trial\"\nneeds = [\"db\"]\n\
        gives = [\"db.load/1\", \"db.run/1\", \"db.begin/1\", \"db.end/1\", \"db.command/1\"]\n";
    install(root.path(), "sqlite", sqlite, true);
    install(root.path(), "jobs", include_str!("../module.toml"), true);
    let loaded: Vec<Loaded> = ["db", "sqlite", "jobs"].map(|name| load(root.path(), name).expect("loads")).into();

    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text(":memory:".into()));
    let mut database = Section::empty();
    database.set("folder", Setting::Text(root.path().display().to_string()));
    database.add_entry("", entry);
    let mut jobs = Section::empty();
    jobs.set("max_waiting", Setting::Int(1000));
    let kinds = vec![KindEntry { entry: String::new(), module: "sqlite".into(), section: "db".into() }];
    let sections = [("sqlite".into(), database), ("jobs".into(), jobs)];
    let set = Set::open(&loaded, &sections, kinds, 64).expect("opens");
    App { _root: root, set: Arc::new(set) }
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

struct Job {
    id: String,
    token: String,
    tenant: String,
}

fn text(value: &str) -> Cell<'_> {
    Cell::text(value).expect("short")
}

impl App {
    fn call(&self, service: &str, args: &[Cell<'_>]) -> Result<Answer, CallError> {
        let args = Cell::list(args).expect("short");
        let target = self.set.target(service, "").expect("given");
        block_on(self.set.call(target, &args))
    }

    fn put(&self, name: &str, tenant: &str, key: Option<&str>, retries: i64) -> String {
        let permissions = Cell::list(&[]).expect("short");
        let args = [
            text(name),
            Cell::bytes(b"{}").expect("short"),
            Cell::NULL,
            key.map_or(Cell::NULL, text),
            text(tenant),
            Cell::NULL,
            permissions,
            Cell::int(retries),
            Cell::int(0),
            Cell::NULL,
        ];
        match self.call("jobs.put/1", &args).expect("stored").cell() {
            Value::Text(id) => id.to_owned(),
            other => panic!("{other:?}"),
        }
    }

    /// Delayed by one second.
    fn later(&self, tenant: &str) {
        let permissions = Cell::list(&[]).expect("short");
        let args = [
            text("mail/send"),
            Cell::bytes(b"{}").expect("short"),
            Cell::int(1),
            Cell::NULL,
            text(tenant),
            Cell::NULL,
            permissions,
            Cell::int(3),
            Cell::int(0),
            Cell::NULL,
        ];
        self.call("jobs.put/1", &args).expect("stored");
    }

    fn take(&self, many: i64, lease: i64) -> Vec<Job> {
        let names = [text("mail/send")];
        let args = [Cell::list(&names).expect("short"), Cell::int(many), Cell::int(lease)];
        let answer = self.call("jobs.take/1", &args).expect("takes");
        let Value::List(rows) = answer.cell() else { panic!("no list") };
        rows.iter()
            .map(|row| {
                let Value::List(cells) = row.get() else { panic!("no row") };
                let of = |at: usize| match cells[at].get() {
                    Value::Text(value) => value.to_owned(),
                    other => panic!("{other:?}"),
                };
                Job { id: of(0), token: of(1), tenant: of(3) }
            })
            .collect()
    }

    fn finish(&self, job: &Job, outcome: &str) -> bool {
        let args = [text(&job.id), text(&job.token), text(outcome), text("Broken"), text("it broke")];
        matches!(self.call("jobs.finish/1", &args).expect("answers").cell(), Value::Bool(true))
    }

    fn command(&self, words: &str) -> (i64, String) {
        let words: Vec<Cell<'_>> = words.split_whitespace().map(text).collect();
        let args = [text(""), text("."), Cell::list(&words).expect("short"), text("dev")];
        let answer = self.call("jobs.command/1", &args).expect("answers");
        let Value::List(cells) = answer.cell() else { panic!("no list") };
        match (cells[0].get(), cells[1].get()) {
            (Value::Int(exit), Value::Text(shown)) => (exit, shown.to_owned()),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn the_tables_and_functions_pass_the_startup_checks() {
    v2_jobs::schema().expect("good");
}

#[test]
fn two_takers_never_hold_one_job() {
    let app = app();
    app.put("mail/send", "acme", None, 3);
    assert_eq!(app.take(10, 60).len(), 1);
    assert!(app.take(10, 60).is_empty());
}

#[test]
fn a_crash_after_take_runs_the_job_again_and_the_old_token_is_useless() {
    let app = app();
    app.put("mail/send", "acme", None, 3);
    let first = app.take(1, 1);
    std::thread::sleep(Duration::from_millis(2200));
    // The first take after the lease ends moves the job back with a pause.
    app.take(1, 60);
    std::thread::sleep(Duration::from_millis(2200));
    let second = app.take(1, 60);
    assert_eq!(second.len(), 1);
    assert!(!app.finish(&first[0], "done"));
    assert!(app.finish(&second[0], "done"));
}

#[test]
fn a_lost_lease_cannot_be_renewed() {
    let app = app();
    app.put("mail/send", "acme", None, 3);
    let taken = app.take(1, 1);
    let renew = |seconds: i64| {
        let args = [text(&taken[0].id), text(&taken[0].token), Cell::int(seconds)];
        matches!(app.call("jobs.renew/1", &args).expect("answers").cell(), Value::Bool(true))
    };
    assert!(renew(1));
    std::thread::sleep(Duration::from_millis(2200));
    assert!(!renew(60));
}

#[test]
fn the_last_failed_try_makes_the_job_dead_and_retry_brings_it_back() {
    let app = app();
    let id = app.put("mail/send", "acme", None, 0);
    let taken = app.take(1, 60);
    assert!(app.finish(&taken[0], "retry"));
    let (_, shown) = app.command("dead");
    assert!(shown.contains(&id) && shown.contains("Broken"));
    let (_, json) = app.command("dead --json");
    assert!(json.contains(&id) && json.contains(r#""error":"Broken""#) && !json.contains("it broke"), "{json}");
    assert_eq!(app.command("list --json").1.trim(), r#"{"jobs":[]}"#);
    assert_eq!(app.command(&format!("retry {id}")).0, 0);
    assert_eq!(app.take(1, 60).len(), 1);
    assert_eq!(app.command(&format!("drop {id}")).0, 1, "a running job stays");
}

#[test]
fn a_key_gives_the_waiting_job_and_a_new_one_once_it_runs() {
    let app = app();
    let first = app.put("mail/send", "acme", Some("order-1"), 3);
    assert_eq!(app.put("mail/send", "acme", Some("order-1"), 3), first);
    assert_ne!(app.put("mail/send", "other", Some("order-1"), 3), first);
    app.take(10, 60);
    assert_ne!(app.put("mail/send", "acme", Some("order-1"), 3), first);
}

#[test]
fn one_tenant_with_many_jobs_does_not_stop_another() {
    let app = app();
    for _ in 0..200 {
        app.put("mail/send", "big", None, 3);
    }
    app.put("mail/send", "small", None, 3);
    let taken = app.take(2, 60);
    assert!(taken.iter().any(|job| job.tenant == "small"));
}

#[test]
fn a_delayed_bulk_of_one_tenant_does_not_all_come_first() {
    let app = app();
    for _ in 0..20 {
        app.later("big");
    }
    app.later("small");
    std::thread::sleep(Duration::from_millis(2200));
    let taken = app.take(2, 60);
    assert!(taken.iter().any(|job| job.tenant == "small"));
}
