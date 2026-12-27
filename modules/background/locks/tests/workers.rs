//! Exercises two independent lock module workers against one SQLite database.
//! Build v2-locks and v2-sqlite before running this test.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use tempfile::TempDir;
use v2_abi::{Answer, Cell, Value};
use v2_loader::{CallError, KindEntry, Section, Set, Value as Setting, load};

fn install(root: &Path, name: &str, manifest: &str, library: bool) {
    let folder = root.join(name);
    fs::create_dir(&folder).expect("module directory");
    fs::write(folder.join("module.toml"), manifest).expect("manifest");
    if library {
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target"), PathBuf::from);
        let file = format!("{}v2_{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
        fs::copy(target.join("debug").join(file), folder.join(v2_loader::LIBRARY)).expect("build module");
    }
}

fn worker(root: &Path, global: bool) -> Arc<Set> {
    let loaded = ["db", "sqlite", "locks"].map(|name| load(root, name).expect("module loads"));
    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("locks.db".into()));
    let mut database = Section::empty();
    database.set("folder", Setting::Text(root.display().to_string()));
    database.add_entry("", entry);
    let kinds = vec![KindEntry { entry: String::new(), module: "sqlite".into(), section: "db".into() }];
    let mut locks = Section::empty();
    locks.set("global", Setting::Bool(global));
    let sections = [("sqlite".into(), database), ("locks".into(), locks)];
    Arc::new(Set::open(&loaded, &sections, kinds, 64).expect("worker opens"))
}

struct Wake(Sender<()>);

impl std::task::Wake for Wake {
    fn wake(self: Arc<Self>) {
        let _ = self.0.send(());
    }
}

fn call(set: &Arc<Set>, service: &str, args: &[Cell<'_>]) -> Result<Answer, CallError> {
    let (send, receive) = channel();
    let waker = std::task::Waker::from(Arc::new(Wake(send)));
    let mut context = std::task::Context::from_waker(&waker);
    let target = set.target(service, "").expect("service exists");
    let args = Cell::list(args).expect("argument list");
    let mut future = std::pin::pin!(set.call(target, &args));
    loop {
        if let std::task::Poll::Ready(answer) = future.as_mut().poll(&mut context) {
            return answer;
        }
        receive.recv_timeout(Duration::from_secs(20)).expect("worker answers");
    }
}

fn text(value: &str) -> Cell<'_> {
    Cell::text(value).expect("text")
}

fn acquire(set: &Arc<Set>, tenant: &str, name: &str) -> Result<(String, i64), CallError> {
    take(set, tenant, name, 2, 0)
}

fn take(set: &Arc<Set>, tenant: &str, name: &str, seconds: i64, wait_ms: i64) -> Result<(String, i64), CallError> {
    let caller = [Cell::int(1), text(tenant), text("member")];
    let caller = Cell::list(&caller).expect("caller");
    let answer = call(set, "locks.acquire/1", &[caller, text(name), Cell::int(seconds), Cell::int(wait_ms)])?;
    let Value::List([token, fence, _]) = answer.cell() else { panic!("lease pair") };
    let (Value::Text(token), Value::Int(fence)) = (token.get(), fence.get()) else { panic!("lease fields") };
    Ok((token.to_owned(), fence))
}

fn owns(set: &Arc<Set>, service: &str, tenant: &str, name: &str, lease: &(String, i64)) -> bool {
    let caller = [Cell::int(1), text(tenant), text("member")];
    let caller = Cell::list(&caller).expect("caller");
    let values = [caller, text(name), text(&lease.0), Cell::int(lease.1), Cell::int(2)];
    let count = if service == "locks.renew/1" { 5 } else { 4 };
    let answer = call(set, service, &values[..count]).expect("owned call answers");
    matches!(answer.cell(), Value::Bool(true))
}

#[test]
fn workers_exclude_each_other_and_fences_survive_release_and_expiry() {
    let root = TempDir::new().expect("app");
    install(root.path(), "db", "[module]\nname = \"db\"\nabout = \"db\"\nstate = \"trial\"\nlibrary = false\n", false);
    install(root.path(), "sqlite", include_str!("../../../db/sql/sqlite/module.toml"), true);
    install(root.path(), "locks", include_str!("../module.toml"), true);

    let a = worker(root.path(), false);
    call(&a, "locks.load/1", &[]).expect("plans loaded");
    let folder = root.path().display().to_string();
    let words = [text("create")];
    let words = Cell::list(&words).expect("command");
    call(&a, "db.command/1", &[text(""), text(&folder), words, text("dev")]).expect("create");
    call(&a, "locks.ready/1", &[]).expect("ready");

    let b = worker(root.path(), false);
    call(&b, "locks.ready/1", &[]).expect("other worker ready");
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| acquire(&a, "a", "report"));
        let second = scope.spawn(|| acquire(&b, "a", "report"));
        (first.join().expect("worker a"), second.join().expect("worker b"))
    });
    let lease = match (first, second) {
        (Ok(lease), Err(held)) | (Err(held), Ok(lease)) => {
            assert_eq!(held.code.as_str(), "E_CONFLICT");
            lease
        }
        _ => panic!("exactly one worker must acquire the lease"),
    };
    let independent = acquire(&b, "b", "report").expect("other tenant");
    assert_eq!(independent.1, 1);
    assert!(!owns(&b, "locks.renew/1", "b", "report", &lease));
    assert!(owns(&a, "locks.release/1", "a", "report", &lease));

    let abandoned = acquire(&b, "a", "report").expect("lease released");
    assert!(abandoned.1 > lease.1);
    assert!(!owns(&a, "locks.renew/1", "a", "report", &lease));
    drop(b);
    std::thread::sleep(Duration::from_millis(2300));
    let next = acquire(&a, "a", "report").expect("abandoned lease expired");
    assert!(next.1 > abandoned.1);
    assert!(!owns(&a, "locks.release/1", "a", "report", &abandoned));
    assert!(owns(&a, "locks.renew/1", "a", "report", &next));

    let Err(error) = call(&a, "locks.acquire/1", &[Cell::NULL, text("report"), Cell::int(2), Cell::int(0)]) else {
        panic!("anonymous request accepted");
    };
    assert_eq!(error.code.as_str(), "E_UNAUTHORIZED");
    let error = acquire(&a, "a", &"x".repeat(257)).expect_err("oversized name refused");
    assert_eq!(error.code.as_str(), "E_VALIDATION");

    for seconds in [0, 3601] {
        let error = take(&a, "a", "duration", seconds, 0).expect_err("invalid duration");
        assert_eq!(error.code, "E_VALIDATION");
    }
    for wait in [-1, 60_001] {
        let error = take(&a, "a", "wait", 2, wait).expect_err("invalid wait");
        assert_eq!(error.code, "E_VALIDATION");
    }

    let global = worker(root.path(), true);
    let lease = acquire(&global, "a", "shared").expect("global lease");
    let started = std::time::Instant::now();
    let error = take(&global, "b", "shared", 2, 350).expect_err("the second tenant sees the global lease");
    assert_eq!(error.code, "E_CONFLICT");
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(owns(&global, "locks.release/1", "a", "shared", &lease));
    let next = acquire(&global, "b", "shared").expect("the second tenant takes the shared lease");
    assert!(next.1 > lease.1);
}
