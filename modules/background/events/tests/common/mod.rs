//! An app with the modules `events` and `sqlite` on a database file. A broker of
//! `[events] forward` takes and finishes, so a test decides every end itself.

#![allow(dead_code)] // each test file uses a part

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use v2_abi::{Answer, Cell, OK, Value};
use v2_loader::{
    CallError, Completer, Doors, KindEntry, Loaded, Owned, Section, Set, Switch, Value as Setting, cell_answer, load,
};

const BROKER: &str = "kafka/out";

/// An app with no listener.
struct FakeEngine;

impl Doors for FakeEngine {
    fn start(&self, _asker: &str, service: &'static str, _args: &Cell<'_>, _switch: &Arc<Switch>, done: Completer) {
        assert_eq!(service, "engine.works/1");
        done.answer(cell_answer(OK, Owned::List(Vec::new())));
    }
}

/// One delivery that was taken. `number` is the data of its event.
#[derive(Clone, Debug)]
pub struct Taken {
    pub id: String,
    pub token: String,
    pub key: String,
    pub number: i64,
}

pub struct App {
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

/// Runs SQL from another process, as an operator would. A second copy of SQLite
/// in this process would break the file locks of the module. With `hold`, the
/// script stays open that long after it said "ready".
const OUTSIDE: &str = "import sqlite3, sys, time
db = sqlite3.connect(sys.argv[1], timeout=10, isolation_level=None)
for one in sys.argv[3].split('|'):
    for row in db.execute(one):
        print(row[0], flush=True)
print('ready', flush=True)
time.sleep(float(sys.argv[2]))
if db.in_transaction:
    db.execute('COMMIT')
";

fn outside(data: &Path, hold: f64, script: &str) -> Child {
    let mut command = Command::new("python3");
    command.args(["-I", "-c", OUTSIDE]).arg(data.join("events.db")).args([&hold.to_string(), script]);
    command.stdout(Stdio::piped()).spawn().expect("python3 runs")
}

/// The first line of the script, and the script runs to its end.
pub fn sql(data: &Path, script: &str) -> String {
    let done = outside(data, 0.0, script).wait_with_output().expect("ran");
    assert!(done.status.success(), "{script}");
    String::from_utf8(done.stdout).expect("text").lines().next().expect("a line").to_owned()
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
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

fn text(value: &str) -> Cell<'_> {
    Cell::text(value).expect("short")
}

/// Opens the app; its database is `events.db` in `data`.
pub fn open(data: &Path) -> App {
    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("events.db".into()));
    open_on(data, "sqlite", entry, data.join("events.db").exists())
}

/// Opens the app on the database of `entry`, served by the module `kind`. `made`:
/// its tables are there already.
pub fn open_on(data: &Path, kind: &str, entry: Section, made: bool) -> App {
    let app = unmade(data, kind, entry);
    // Once: two processes must not make the same tables at one time.
    // PostgreSQL makes tables without a migration only in a database of its own.
    let word = if kind == "sqlite" { "create" } else { "migrate" };
    ready(data, &app, if made { "" } else { word });
    app
}

/// The app before its tables are made and before `ready`.
pub fn unmade(data: &Path, kind: &str, entry: Section) -> App {
    let mut events = Section::empty();
    events.set("poll", Setting::Text("50ms".into()));
    events.set("forward", Setting::List(vec![Setting::Text(BROKER.into())]));
    unmade_with(data, kind, entry, events)
}

/// The app on its SQLite file as it is, with these lines of `[events]`.
pub fn reopen(data: &Path, events: Section) -> App {
    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("events.db".into()));
    let app = unmade_with(data, "sqlite", entry, events);
    app.call("events.ready/1", &[]).expect("ready");
    app
}

/// The app of one service of a split app, on the SQLite file that they share.
pub fn service(data: &Path, name: &str) -> App {
    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("events.db".into()));
    let mut events = Section::empty();
    events.set("poll", Setting::Text("50ms".into()));
    events.set("forward", Setting::List(vec![Setting::Text(BROKER.into())]));
    events.set("service", Setting::Text(name.into()));
    let made = data.join("events.db").exists();
    let app = unmade_with(data, "sqlite", entry, events);
    ready(data, &app, if made { "" } else { "create" });
    app
}

/// Makes the tables with this word of `vector2 db`, if there is one, and starts.
fn ready(data: &Path, app: &App, word: &str) {
    if !word.is_empty() {
        let (folder, words) = (data.display().to_string(), [text(word)]);
        let args = [text(""), text(&folder), Cell::list(&words).expect("short"), text("dev")];
        app.call("db.command/1", &args).expect("makes the tables");
    }
    app.call("events.ready/1", &[]).expect("ready");
}

fn unmade_with(data: &Path, kind: &str, entry: Section, events: Section) -> App {
    let root = TempDir::new().expect("temp");
    let db = "[module]\nname = \"db\"\nabout = \"x\"\nstate = \"trial\"\nlibrary = false\n";
    install(root.path(), "db", db, false);
    let driver = format!(
        "[module]\nname = \"{kind}\"\nabout = \"x\"\nstate = \"trial\"\nneeds = [\"db\"]\n\
         gives = [\"db.load/1\", \"db.run/1\", \"db.begin/1\", \"db.end/1\", \"db.command/1\"]\n"
    );
    install(root.path(), kind, &driver, true);
    install(root.path(), "events", include_str!("../../module.toml"), true);
    let loaded: Vec<Loaded> = ["db", kind, "events"].map(|name| load(root.path(), name).expect("loads")).into();

    let mut database = Section::empty();
    database.set("folder", Setting::Text(data.display().to_string()));
    database.add_entry("", entry);
    let kinds = vec![KindEntry { entry: String::new(), module: kind.into(), section: "db".into() }];
    let sections = [(kind.into(), database), ("events".into(), events)];
    let set = Arc::new(Set::open(&loaded, &sections, kinds, 64).expect("opens"));
    set.bind_doors(Arc::new(FakeEngine));
    let app = App { set, _root: root };
    app.call("events.load/1", &[]).expect("loads the tables");
    app
}

impl App {
    pub fn call(&self, service: &str, args: &[Cell<'_>]) -> Result<Answer, CallError> {
        let args = Cell::list(args).expect("short");
        let target = self.set.target(service, "").expect("given");
        block_on(self.set.call(target, &args))
    }

    /// Stores an event of the tenant "acme" with `number` as its data.
    pub fn publish(&self, key: &str, number: i64) {
        self.publish_as("acme", key, number);
    }

    pub fn publish_as(&self, tenant: &str, key: &str, number: i64) {
        self.try_publish(tenant, key, number).expect("stored");
    }

    /// The code of the refusal, when the event was not stored.
    pub fn try_publish(&self, tenant: &str, key: &str, number: i64) -> Result<(), String> {
        let data = number.to_string();
        let data = Cell::bytes(data.as_bytes()).expect("short");
        let args = [text("Paid"), data, text(key), text(tenant), Cell::NULL];
        self.call("events.publish/1", &args).map(drop).map_err(|error| error.code.to_string())
    }

    pub fn take(&self) -> Vec<Taken> {
        let names = [text(BROKER)];
        let args = [Cell::list(&names).expect("short"), Cell::int(100)];
        let answer = self.call("events.take/1", &args).expect("taken");
        let Value::List(items) = answer.cell() else { panic!("no list") };
        let taken = |item: &Cell<'_>| {
            let Value::List(cells) = item.get() else { panic!("no list") };
            let (Value::Text(id), Value::Text(token), Value::Bytes(data)) =
                (cells[0].get(), cells[1].get(), cells[6].get())
            else {
                panic!("another form of take");
            };
            let key = match cells[5].get() {
                Value::Text(key) => key.to_owned(),
                _ => String::new(),
            };
            let number = std::str::from_utf8(data).expect("text").parse().expect("a number");
            Taken { id: id.to_owned(), token: token.to_owned(), key, number }
        };
        items.iter().map(taken).collect()
    }

    /// Takes until `many` came.
    pub fn take_all(&self, many: usize) -> Vec<Taken> {
        let until = Instant::now() + Duration::from_secs(20);
        let mut all = Vec::new();
        while all.len() < many {
            all.extend(self.take());
            assert!(Instant::now() < until, "only {all:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        all
    }

    /// `events.finish/1` with "done": false when the lease is lost.
    pub fn done(&self, one: &Taken) -> Result<bool, String> {
        let args = [text(&one.id), text(&one.token), text("done"), text(""), text("")];
        match self.call("events.finish/1", &args) {
            Ok(answer) => match answer.cell() {
                Value::Bool(ended) => Ok(ended),
                other => panic!("{other:?}"),
            },
            Err(error) => Err(error.code.to_string()),
        }
    }

    /// `events.finish/1` with "dead".
    pub fn die(&self, one: &Taken) {
        let args = [text(&one.id), text(&one.token), text("dead"), text("broken"), text("no")];
        self.call("events.finish/1", &args).expect("ended");
    }

    /// All ends at one time: the database is held until every one of them waits.
    pub fn done_together(&self, data: &Path, all: &[Taken]) -> Vec<Result<bool, String>> {
        let mut holder = outside(data, 0.7, "BEGIN IMMEDIATE");
        let mut said = String::new();
        BufReader::new(holder.stdout.take().expect("piped")).read_line(&mut said).expect("held");
        let ends = std::thread::scope(|scope| {
            let ends: Vec<_> = all.iter().map(|one| scope.spawn(move || self.done(one))).collect();
            ends.into_iter().map(|end| end.join().expect("ran")).collect()
        });
        assert!(holder.wait().expect("ran").success());
        ends
    }
}
