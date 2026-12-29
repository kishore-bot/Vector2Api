//! The notes of agents on SQLite, through the services of the module: who sees
//! them, the limits, the age, export and erase.
//! Build the libraries first (`cargo build -p v2-agents -p v2-ai -p v2-sqlite`).

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use rusqlite::Connection;
use v2_abi::{Answer, Cell, Value};
use v2_loader::{CallError, KindEntry, Loaded, Section, Set, Value as Setting, load};

struct Wake(Sender<()>);

impl std::task::Wake for Wake {
    fn wake(self: Arc<Self>) {
        let _ = self.0.send(());
    }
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

fn install(root: &Path, name: &str, manifest: &str, library: Option<&str>) {
    let folder = root.join(name);
    fs::create_dir_all(&folder).expect("folder");
    fs::write(folder.join("module.toml"), manifest).expect("manifest");
    if let Some(library) = library {
        let built = std::env::var_os("CARGO_TARGET_DIR")
            .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target"), PathBuf::from)
            .join("debug");
        let file = format!("{}{library}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
        fs::copy(built.join(file), folder.join(v2_loader::LIBRARY)).expect("the module is built");
    }
}

fn text(value: &str) -> Cell<'_> {
    Cell::text(value).expect("short")
}

fn call(set: &Arc<Set>, service: &str, args: &[Cell<'_>]) -> Result<Answer, CallError> {
    let args = Cell::list(args).expect("short");
    let target = set.target(service, "").expect("given");
    block_on(set.call(target, &args))
}

/// The app with at most three notes a user, its database in `data`, tables made.
fn open(data: &Path, root: &Path) -> Arc<Set> {
    let db = "[module]\nname = \"db\"\nabout = \"x\"\nstate = \"trial\"\nlibrary = false\n";
    install(root, "db", db, None);
    let sqlite = "[module]\nname = \"sqlite\"\nabout = \"x\"\nstate = \"trial\"\nneeds = [\"db\"]\n\
        gives = [\"db.load/1\", \"db.run/1\", \"db.begin/1\", \"db.end/1\", \"db.command/1\"]\n";
    install(root, "sqlite", sqlite, Some("v2_sqlite"));
    install(root, "ai", include_str!("../../gateway/module.toml"), Some("v2_ai"));
    install(root, "agents", include_str!("../module.toml"), Some("v2_agents"));
    let loaded: Vec<Loaded> = ["db", "sqlite", "ai", "agents"].map(|name| load(root, name).expect("loads")).into();

    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("notes.db".into()));
    let mut database = Section::empty();
    database.set("folder", Setting::Text(data.display().to_string()));
    database.add_entry("", entry);
    let mut agents = Section::empty();
    agents.set("memory_notes", Setting::Int(3));
    // The gateway only has to open; no model is asked here.
    let mut profile = Section::empty();
    profile.set("provider", Setting::Text("openai".into()));
    profile.set("model", Setting::Text("none".into()));
    profile.set("api_key", Setting::Text("test-only".into()));
    let mut ai = Section::empty();
    ai.add_entry("", profile);
    let kinds = vec![KindEntry { entry: String::new(), module: "sqlite".into(), section: "db".into() }];
    let sections = [("sqlite".into(), database), ("ai".into(), ai), ("agents".into(), agents)];
    let set = Arc::new(Set::open(&loaded, &sections, kinds, 64).expect("opens"));
    call(&set, "agents.load/1", &[]).expect("loads the tables");
    let words = [text("create")];
    let folder = data.display().to_string();
    let args = [text(""), text(&folder), Cell::list(&words).expect("short"), text("dev")];
    call(&set, "db.command/1", &args).expect("makes the tables");
    set
}

/// Calls a service as a signed-in user: the engine puts the caller first, as
/// `[handle, tenant, user, permissions, limited]`.
fn as_user(set: &Arc<Set>, service: &str, tenant: &str, user: &str, rest: &[Cell<'_>]) -> Result<Answer, CallError> {
    let none = Cell::list(&[]).expect("short");
    let caller = [Cell::int(1), text(tenant), text(user), none, Cell::bool(false)];
    let mut args = vec![Cell::list(&caller).expect("short")];
    args.extend_from_slice(rest);
    call(set, service, &args)
}

fn remember(set: &Arc<Set>, tenant: &str, user: &str, note: &str) -> Result<String, CallError> {
    let answer = as_user(set, "agents.remember/1", tenant, user, &[text(note), Cell::NULL])?;
    let Value::List(cells) = answer.cell() else { panic!("no note") };
    let Value::Text(id) = cells[0].get() else { panic!("no id") };
    Ok(id.to_owned())
}

/// The texts that this user is shown.
fn notes(set: &Arc<Set>, tenant: &str, user: &str) -> Vec<String> {
    let answer = as_user(set, "agents.notes/1", tenant, user, &[]).expect("notes");
    let Value::List(rows) = answer.cell() else { panic!("no list") };
    let one = |row: &Cell<'_>| {
        let Value::List(fields) = row.get() else { panic!("no row") };
        let Value::Text(text) = fields[1].get() else { panic!("no text") };
        text.to_owned()
    };
    rows.iter().map(one).collect()
}

fn gone(set: &Arc<Set>, tenant: &str, user: &str, id: &str) -> bool {
    let answer = as_user(set, "agents.forget_note/1", tenant, user, &[text(id)]).expect("answers");
    matches!(answer.cell(), Value::Bool(true))
}

/// Calls a service of `userdata` block after block, and gives every text of the answers.
fn person(set: &Arc<Set>, service: &str, tenant: &str, user: &str) -> String {
    let (mut out, mut cursor) = (String::new(), None::<String>);
    loop {
        let from = cursor.as_deref().map_or(Cell::NULL, text);
        let answer = call(set, service, &[text(tenant), text(user), from]).expect("a block");
        let Value::List(reply) = answer.cell() else { panic!("no reply") };
        texts(reply[0].get(), &mut out);
        let Value::Text(next) = reply[1].get() else { return out };
        cursor = Some(next.to_owned());
    }
}

/// Every text of an answer, one a line.
fn texts(value: Value<'_>, out: &mut String) {
    match value {
        Value::Text(text) => {
            out.push_str(text);
            out.push('\n');
        }
        Value::List(items) => items.iter().for_each(|one| texts(one.get(), out)),
        _ => {}
    }
}

/// Names the file for `ages_a_note`.
const AGED: &str = "V2_TEST_AGED_NOTES";

/// Not a test of its own: the test below runs it in ANOTHER process. The module may
/// still be closing the file, and two copies of SQLite in one process lose the locks
/// of each other, so the change was sometimes gone.
#[test]
fn ages_a_note() {
    let Some(file) = std::env::var_os(AGED) else { return };
    let file = Connection::open(file).expect("the file");
    file.busy_timeout(Duration::from_secs(10)).expect("waits");
    let sql = "UPDATE v2_agent_notes SET expires = '2000-01-01T00:00:00.000000Z' WHERE text = 'ann two'";
    assert_eq!(file.execute(sql, []).expect("aged"), 1);
}

#[test]
fn notes_stay_with_their_user_and_tenant_and_end() {
    let folder = tempfile::TempDir::new().expect("temp");
    let data = folder.path();
    let root = tempfile::TempDir::new().expect("temp");
    let set = open(data, root.path());

    let first = remember(&set, "acme", "ann", "ann one").expect("kept");
    remember(&set, "acme", "ann", "ann two").expect("kept");
    remember(&set, "acme", "ann", "ann three").expect("kept");
    let full = remember(&set, "acme", "ann", "too many").expect_err("full");
    assert!(format!("{full:?}").contains("is full"), "{full:?}");
    remember(&set, "acme", "bob", "bob one").expect("its own room");
    remember(&set, "globex", "ann", "globex one").expect("its own room");

    assert_eq!(notes(&set, "acme", "ann"), ["ann three", "ann two", "ann one"]);
    assert_eq!(notes(&set, "acme", "bob"), ["bob one"]);
    assert_eq!(notes(&set, "globex", "ann"), ["globex one"]);
    assert!(notes(&set, "globex", "bob").is_empty());
    assert!(call(&set, "agents.notes/1", &[Cell::NULL]).is_err(), "nobody is signed in");

    // Another user or tenant cannot forget it, with the very id.
    assert!(!gone(&set, "acme", "bob", &first) && !gone(&set, "globex", "ann", &first));
    assert!(!gone(&set, "acme", "ann", "no such id"));
    assert!(gone(&set, "acme", "ann", &first));

    // Age: a note that expired is not shown, does not count, and goes.
    drop(set);
    let made = std::process::Command::new(std::env::current_exe().expect("this program"))
        .args(["--exact", "ages_a_note"])
        .env(AGED, data.join("notes.db"))
        .status()
        .expect("runs");
    assert!(made.success());
    let root = tempfile::TempDir::new().expect("temp");
    let set = open(data, root.path());
    assert_eq!(notes(&set, "acme", "ann"), ["ann three"]);
    remember(&set, "acme", "ann", "ann four").expect("there is room");
    assert!(!person(&set, "agents.person_export/1", "acme", "ann").contains("ann two"));

    // Export and erase of one person.
    let rows = person(&set, "agents.person_export/1", "acme", "ann");
    assert!(rows.contains("agent notes") && rows.contains("ann four"), "{rows}");
    assert!(!rows.contains("bob one") && !rows.contains("globex one"), "{rows}");
    person(&set, "agents.person_erase/1", "acme", "ann");
    assert!(notes(&set, "acme", "ann").is_empty());
    assert_eq!(notes(&set, "acme", "bob"), ["bob one"]);
    assert_eq!(notes(&set, "globex", "ann"), ["globex one"]);

    let answer = as_user(&set, "agents.forget_notes/1", "acme", "bob", &[]).expect("forgets");
    assert!(matches!(answer.cell(), Value::Int(1)));
    assert_eq!(notes(&set, "globex", "ann"), ["globex one"]);
}
