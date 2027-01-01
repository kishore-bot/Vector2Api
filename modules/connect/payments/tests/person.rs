//! Payments of a person on SQLite, before and after `keep_days`: an erase notes
//! only the rows of this tenant and user, and only old noted rows lose their
//! names; the amounts and the transaction stay.
//! Build the libraries first (`cargo build -p v2-payments -p v2-sqlite`).

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

fn install(root: &Path, name: &str, manifest: &str, library: bool) {
    let folder = root.join(name);
    fs::create_dir_all(&folder).expect("folder");
    fs::write(folder.join("module.toml"), manifest).expect("manifest");
    if library {
        let built = std::env::var_os("CARGO_TARGET_DIR")
            .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target"), PathBuf::from)
            .join("debug");
        let file = format!("{}v2_{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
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

/// The app with `keep_days = 30` and its database in `data`, tables made.
fn open(data: &Path, root: &Path) -> Arc<Set> {
    let db = "[module]\nname = \"db\"\nabout = \"x\"\nstate = \"trial\"\nlibrary = false\n";
    install(root, "db", db, false);
    let sqlite = "[module]\nname = \"sqlite\"\nabout = \"x\"\nstate = \"trial\"\nneeds = [\"db\"]\n\
        gives = [\"db.load/1\", \"db.run/1\", \"db.begin/1\", \"db.end/1\", \"db.command/1\"]\n";
    install(root, "sqlite", sqlite, true);
    install(root, "payments", include_str!("../module.toml"), true);
    let loaded: Vec<Loaded> = ["db", "sqlite", "payments"].map(|name| load(root, name).expect("loads")).into();

    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("pay.db".into()));
    let mut database = Section::empty();
    database.set("folder", Setting::Text(data.display().to_string()));
    database.add_entry("", entry);
    let mut pay = Section::empty();
    for (key, value) in [
        ("flavor", "dev"),
        ("network", "eip155:84532"),
        ("asset", "0x1111111111111111111111111111111111111111"),
        ("pay_to", "0x2222222222222222222222222222222222222222"),
        ("token_name", "Test"),
        ("token_version", "1"),
        ("facilitator", "http://127.0.0.1:9"),
    ] {
        pay.set(key, Setting::Text(value.into()));
    }
    pay.set("keep_days", Setting::Int(30));
    let kinds = vec![KindEntry { entry: String::new(), module: "sqlite".into(), section: "db".into() }];
    let sections = [("sqlite".into(), database), ("payments".into(), pay)];
    let set = Arc::new(Set::open(&loaded, &sections, kinds, 64).expect("opens"));
    call(&set, "payments.load/1", &[]).expect("loads the table");
    let words = [text("create")];
    let folder = data.display().to_string();
    let args = [text(""), text(&folder), Cell::list(&words).expect("short"), text("dev")];
    call(&set, "db.command/1", &args).expect("makes the table");
    set
}

/// A settled payment that was made `days` ago.
fn insert(file: &Connection, id: &str, tenant: &str, user: &str, days: i64) {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).expect("now").as_secs();
    let made = i64::try_from(seconds).expect("small") - days * 86_400;
    let receipt = "eyJwYXllciI6IjB4MzMiLCJ0cmFuc2FjdGlvbiI6IjB4MSJ9";
    file.execute(
        "INSERT INTO v2_payments (id, tenant, person, binding, operation, payer, amount, network, asset, \
         mandate, state, status, answer, receipt, made) VALUES (?1, ?2, ?3, 'b', 'A.make', '0x33', '10', \
         'n', 'a', ?1, 'settled', 200, 'answer-of-' || ?1, ?4, strftime('%Y-%m-%dT%H:%M:%S.000000Z', ?5, 'unixepoch'))",
        rusqlite::params![id, tenant, user, receipt, made],
    )
    .expect("a row");
}

/// `(person, payer, amount, noted)` of one row.
fn row(file: &Connection, id: &str) -> (String, String, String, bool) {
    let sql = "SELECT person, payer, amount, forget IS NOT NULL FROM v2_payments WHERE id = ?1";
    file.query_row(sql, [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).expect("there")
}

/// Runs `work` with the file open here. The module must be closed meanwhile: it
/// has an SQLite of its own, and two of them in one process break each other's
/// locks on the same file.
fn with_file<T>(data: &Path, work: impl FnOnce(&Connection) -> T) -> T {
    work(&Connection::open(data.join("pay.db")).expect("the file"))
}

/// Runs `work` with the module open on the file.
fn with_module<T>(data: &Path, work: impl FnOnce(&Arc<Set>) -> T) -> T {
    // A new folder each time: a library that was loaded is never written over.
    let root = tempfile::TempDir::new().expect("temp");
    work(&open(data, root.path()))
}

#[test]
fn only_old_noted_rows_forget_who_paid() {
    let folder = tempfile::TempDir::new().expect("temp");
    let data = folder.path();
    with_module(data, |_| {});
    with_file(data, |file| {
        insert(file, "old", "acme", "ann", 31);
        insert(file, "new", "acme", "ann", 29);
        insert(file, "other", "other", "ann", 31);
        insert(file, "case", "acme", "ANN", 31);
        insert(file, "bob", "acme", "bob", 31);
        // Answers that were never sent: the money did not surely move.
        for state in ["claimed", "ran", "settling", "unknown", "refused", "failed"] {
            insert(file, state, "acme", "ann", 1);
            file.execute("UPDATE v2_payments SET state = ?1 WHERE id = ?1", [state]).expect("a state");
        }
        // Before the erase nothing is noted.
        assert!(!row(file, "old").3);
    });
    // The erase notes, and removes nothing.
    with_module(data, |set| {
        for _ in 0..2 {
            call(set, "payments.person_erase/1", &[text("acme"), text("ann"), Cell::NULL]).expect("a block");
        }
    });
    with_file(data, |file| {
        assert_eq!((row(file, "old").3, row(file, "new").3), (true, true));
        assert_eq!(row(file, "old").0, "ann");
        for id in ["other", "case", "bob"] {
            assert!(!row(file, id).3, "{id}");
        }
    });

    // The clean-up runs at once when the app is ready. `ready` also asks the
    // engine for the paid routes, which is not there: only the clean-up counts.
    let began = Instant::now();
    while !with_file(data, |file| row(file, "old").0).is_empty() {
        assert!(began.elapsed() < Duration::from_secs(20), "the clean-up does not run");
        with_module(data, |set| {
            let _ = call(set, "payments.ready/1", &[]);
            std::thread::sleep(Duration::from_millis(300));
        });
    }
    with_file(data, |file| {
        let empty = String::new();
        assert_eq!(row(file, "old"), (empty.clone(), empty, "10".into(), true));
        assert_eq!(row(file, "new"), ("ann".into(), "0x33".into(), "10".into(), true));
        assert_eq!(row(file, "other"), ("ann".into(), "0x33".into(), "10".into(), false));
    });
    with_module(data, |set| {
        let answer = call(set, "payments.person_export/1", &[text("acme"), text("ann"), Cell::NULL]).expect("rows");
        let Value::List(cells) = answer.cell() else { panic!("no list") };
        let Value::List(tables) = cells[0].get() else { panic!("no tables") };
        let Value::List(parts) = tables[0].get() else { panic!("no table") };
        let Value::Text(kept) = parts[1].get() else { panic!("no reason") };
        assert!(kept.contains("kept until "), "{kept}");
        let Value::List(rows) = parts[2].get() else { panic!("no rows") };
        let text: String = rows.iter().map(|row| match row.get() {
            Value::Text(row) => row.to_owned(),
            _ => panic!("no row"),
        }).collect();
        // The answer that was sent to this person, and nobody else's.
        assert!(text.contains(r#""answer":"answer-of-new""#), "{text}");
        assert!(!["of-other", "of-case", "of-bob", "of-old", "of-claimed", "of-ran", "of-settling", "of-unknown",
            "of-refused", "of-failed"].iter().any(|one| text.contains(one)), "{text}");
    });
}
