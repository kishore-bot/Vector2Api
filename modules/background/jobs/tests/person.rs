//! `jobs.person_export/1` and `jobs.person_erase/1` on SQLite: two tenants that have
//! a user with the same id never meet. This also covers the walk that all modules
//! share (`v2-userdata-contract`).
//! Build the libraries first (`cargo build -p v2-jobs -p v2-sqlite`). Not run yet:
//! tests run after all coding.

mod common;

use common::{App, Def, Options, Part, job, open, text};
use v2_abi::{Cell, Value};

/// A job of a module for an hour from now that names a user. The jobs of `notify`
/// name none: it keeps what names a person in its own tables.
fn put(app: &App, tenant: &str, user: &str) {
    let none = Cell::list(&[]).expect("short");
    let job = [
        text("reports/send"),
        Cell::bytes(b"{}").expect("short"),
        Cell::int(3600),
        Cell::NULL,
        text(tenant),
        text(user),
        none,
        Cell::int(0),
        Cell::int(0),
        Cell::NULL,
    ];
    app.call("jobs.put/1", &job).expect("a job");
}

/// Walks one of the two services to its end. Gives the rows or counts of all blocks,
/// and how many blocks there were.
fn walk(app: &App, service: &str, tenant: &str, user: &str) -> (i64, usize) {
    let (mut after, mut found, mut blocks) = (None::<String>, 0, 0);
    loop {
        let cursor = after.as_deref().map_or(Cell::NULL, text);
        let answer = app.call(service, &[text(tenant), text(user), cursor]).expect("a block");
        let Value::List(cells) = answer.cell() else { panic!("no list") };
        let Value::List(tables) = cells[0].get() else { panic!("no tables") };
        for table in tables {
            let Value::List(parts) = table.get() else { panic!("no table") };
            found += match parts.last().expect("parts").get() {
                Value::Int(count) => count,
                Value::List(rows) => i64::try_from(rows.len()).expect("few"),
                other => panic!("{other:?}"),
            };
        }
        blocks += 1;
        assert!(blocks < 50, "the walk does not end");
        match cells[1].get() {
            Value::Text(next) => after = Some(next.to_owned()),
            _ => return (found, blocks),
        }
    }
}

#[test]
fn the_same_user_id_in_another_tenant_is_never_shown_or_erased() {
    let folder = tempfile::TempDir::new().expect("temp");
    let app = open(folder.path(), Options { jobs: Vec::new(), lease: 60, workers: 1 });
    // More than one page of 200.
    for _ in 0..203 {
        put(&app, "acme", "ann");
    }
    put(&app, "other", "ann");
    put(&app, "acme", "bob");
    // Some databases compare without case.
    put(&app, "ACME", "ann");

    let export = |tenant, user| walk(&app, "jobs.person_export/1", tenant, user).0;
    assert_eq!(export("acme", "ann"), 203);
    assert_eq!(walk(&app, "jobs.person_erase/1", "acme", "ann").0, 203);
    assert_eq!(export("acme", "ann"), 0);
    // Again, as after a crash: nothing more goes.
    assert_eq!(walk(&app, "jobs.person_erase/1", "acme", "ann").0, 0);
    assert_eq!((export("other", "ann"), export("acme", "bob"), export("ACME", "ann")), (1, 1, 1));
}

/// The members of a batch that runs stay, or it would never end. What it does not
/// need goes at once.
#[test]
fn a_running_batch_keeps_its_jobs_and_holds_back_nothing_else() {
    let folder = tempfile::TempDir::new().expect("temp");
    let app = open(folder.path(), Options { jobs: vec![job("Mail.send", &[])], lease: 60, workers: 1 });
    // One runs and is never answered, the others wait.
    app.batch("Mail.send", 3, None, None);
    // More than one page, so the members may stand before and between them.
    for _ in 0..203 {
        put(&app, "acme", "ann");
    }
    assert_eq!(walk(&app, "jobs.person_erase/1", "acme", "ann").0, 203);
    // The batch and its three jobs.
    assert_eq!(walk(&app, "jobs.person_export/1", "acme", "ann").0, 4);
}

#[test]
fn a_call_without_a_tenant_or_a_user_is_refused() {
    let folder = tempfile::TempDir::new().expect("temp");
    let app = open(folder.path(), Options { jobs: Vec::new(), lease: 60, workers: 1 });
    for service in ["jobs.person_export/1", "jobs.person_erase/1"] {
        assert!(app.call(service, &[text(""), text("ann"), Cell::NULL]).is_err());
        assert!(app.call(service, &[text("acme"), text(""), Cell::NULL]).is_err());
        assert!(app.call(service, &[text("acme"), text("ann"), text("99:")]).is_err());
    }
}

/// An erase does not lose the undo steps of a stopped saga: they run first, and
/// while one cannot end the saga stays.
#[test]
fn an_erase_runs_the_stopped_undo_of_a_saga_before_it_removes_it() {
    let folder = tempfile::TempDir::new().expect("temp");
    let jobs = vec![
        Def { part: Part::Step(0, "release"), ..job("Order.reserve", &["order"]) },
        Def { part: Part::Step(1, ""), ..job("Order.charge", &["order"]) },
        Def { part: Part::Undo, ..job("Order.release", &["order"]) },
    ];
    let app = open(folder.path(), Options { jobs, lease: 60, workers: 8 });
    app.start("Order.reserve", r#"{"order":"o-1"}"#).expect("starts");
    app.run_of("Order.reserve").ok();
    app.run_of("Order.charge").fail();
    app.run_of("Order.release").fail();
    app.sagas_show("stopped");
    // The erase starts the undo again and keeps the saga while it has not ended.
    walk(&app, "jobs.person_erase/1", "acme", "ann");
    let again = app.run_of("Order.release");
    again.fail();
    app.sagas_show("stopped");
    walk(&app, "jobs.person_erase/1", "acme", "ann");
    app.run_of("Order.release").ok();
    app.sagas_show("no sagas run or wait");
    walk(&app, "jobs.person_erase/1", "acme", "ann");
    assert_eq!(walk(&app, "jobs.person_export/1", "acme", "ann").0, 0);
}
