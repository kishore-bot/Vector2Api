//! The rules that must hold, with places in memory instead of a database.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use v2_sdk::{Error, Val};
use v2_userdata_contract::{Ask, Part, Removed};

use crate::access::Caller;
use crate::holders::{marked, unsearched};
use crate::people::People;
use crate::report::{Report, Table};
use crate::service::{hash, planned, same_export};
use crate::walk::{Book, Count, Progress, Ran, count, plan_digest, run};

/// Rows of `(tenant, user)` in named tables; a table with a reason keeps them.
#[derive(Default)]
struct Memory {
    tables: Vec<(&'static str, &'static str)>,
    /// A place whose rows cannot go now.
    busy: Cell<Option<usize>>,
    rows: RefCell<BTreeMap<(usize, String, String), i64>>,
}

impl Memory {
    fn with(rows: &[(usize, &str, &str, i64)]) -> Self {
        let rows = rows.iter().map(|(at, t, u, n)| ((*at, (*t).to_owned(), (*u).to_owned()), *n));
        Self {
            tables: vec![("notes", ""), ("charges", "a record of charges")],
            rows: RefCell::new(rows.collect()),
            busy: Cell::new(None),
        }
    }

    fn left(&self, at: usize, tenant: &str, user: &str) -> i64 {
        self.rows.borrow().get(&(at, tenant.into(), user.into())).copied().unwrap_or(0)
    }
}

impl People for Memory {
    fn names(&self) -> Vec<String> {
        self.tables.iter().map(|(name, _)| (*name).to_owned()).collect()
    }

    async fn export(&self, at: usize, ask: &Ask) -> Result<(Vec<Part>, Option<String>), Error> {
        let rows = vec!["{}".to_owned(); self.left(at, &ask.tenant, &ask.user) as usize];
        let (table, kept) = self.tables[at];
        Ok((vec![Part { table: table.into(), kept: kept.into(), rows }], None))
    }

    /// Two rows a block, like the first rows of a real table.
    async fn erase(&self, at: usize, ask: &Ask) -> Result<(Vec<Removed>, Option<String>), Error> {
        let (table, kept) = self.tables[at];
        if self.busy.get() == Some(at) {
            return Ok((vec![Removed { table: table.into(), count: 0 }], Some("busy".into())));
        }
        let take = if kept.is_empty() { self.left(at, &ask.tenant, &ask.user).min(2) } else { 0 };
        if take > 0 {
            *self.rows.borrow_mut().entry((at, ask.tenant.clone(), ask.user.clone())).or_default() -= take;
        }
        let next = (take > 0).then(|| "more".to_owned());
        Ok((vec![Removed { table: table.into(), count: take }], next))
    }
}

/// Fails after `good` saves, like a worker that dies.
struct Dies {
    good: Cell<i32>,
}

impl Book for Dies {
    async fn save(&self, _: &Progress) -> Result<(), Error> {
        self.good.set(self.good.get() - 1);
        if self.good.get() < 0 { Err(Error::failed("gone", "died")) } else { Ok(()) }
    }
}

fn block_on<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().build().expect("a runtime").block_on(work)
}

fn people() -> Memory {
    Memory::with(&[(0, "acme", "ann", 5), (1, "acme", "ann", 1), (0, "other", "ann", 3), (0, "acme", "bob", 2)])
}

#[test]
fn another_tenant_and_another_user_are_never_touched() {
    let people = people();
    let book = Dies { good: Cell::new(99) };
    let mut progress = Progress::default();
    let ran = block_on(run(&people, &book, "acme", "ann", &mut progress, 100)).unwrap();
    assert_eq!(ran, Ran::Done);
    assert_eq!(people.left(0, "acme", "ann"), 0);
    assert_eq!(people.left(0, "other", "ann"), 3);
    assert_eq!(people.left(0, "acme", "bob"), 2);
    // What must stay is still there and named with its reason.
    assert_eq!(people.left(1, "acme", "ann"), 1);
    let counts = block_on(count(&people, "acme", "ann")).unwrap();
    assert!(counts.iter().any(|one| one.table == "charges" && one.kept == "a record of charges"));
}

#[test]
fn a_crash_goes_on_and_nothing_is_counted_twice_or_left_out() {
    let people = people();
    let mut progress = Progress::default();
    let dying = Dies { good: Cell::new(1) };
    assert!(block_on(run(&people, &dying, "acme", "ann", &mut progress, 100)).is_err());
    let book = Dies { good: Cell::new(99) };
    let ran = block_on(run(&people, &book, "acme", "ann", &mut progress, 100)).unwrap();
    assert_eq!(ran, Ran::Done);
    assert_eq!(people.left(0, "acme", "ann"), 0);
    assert!(progress.report.tables["notes"].removed <= 5);
}

#[test]
fn a_long_erase_gives_way_and_goes_on() {
    let people = people();
    let book = Dies { good: Cell::new(99) };
    let mut progress = Progress::default();
    assert_eq!(block_on(run(&people, &book, "acme", "ann", &mut progress, 1)).unwrap(), Ran::More);
    assert_eq!(block_on(run(&people, &book, "acme", "ann", &mut progress, 100)).unwrap(), Ran::Done);
    assert_eq!(progress.report.tables["notes"].removed, 5);
}

#[test]
fn a_place_that_must_wait_does_not_hold_back_the_others() {
    let mut people = Memory::with(&[(0, "acme", "ann", 1), (2, "acme", "ann", 4)]);
    people.tables.push(("letters", ""));
    people.busy.set(Some(0));
    let book = Dies { good: Cell::new(99) };
    let mut progress = Progress::default();
    assert_eq!(block_on(run(&people, &book, "acme", "ann", &mut progress, 100)).unwrap(), Ran::Later);
    assert_eq!((people.left(0, "acme", "ann"), people.left(2, "acme", "ann")), (1, 0));
    people.busy.set(None);
    assert_eq!(block_on(run(&people, &book, "acme", "ann", &mut progress, 100)).unwrap(), Ran::Done);
    assert_eq!(people.left(0, "acme", "ann"), 0);
}

#[test]
fn rows_of_the_app_under_the_name_of_a_table_that_keeps_its_rows_are_not_skipped() {
    // The table of a module, which keeps its rows, and an export of the app of the same name.
    let mut people = Memory::with(&[(0, "acme", "ann", 1), (1, "acme", "ann", 3)]);
    people.tables = vec![("payments", "a record of charges"), ("payments", "")];
    people.busy.set(Some(1));
    let counts = block_on(count(&people, "acme", "ann")).unwrap();
    assert!(counts.iter().any(|one| one.kept.is_empty() && one.rows == 3), "{counts:?}");
    let book = Dies { good: Cell::new(99) };
    let mut progress = Progress::default();
    assert_eq!(block_on(run(&people, &book, "acme", "ann", &mut progress, 100)).unwrap(), Ran::Later);
}

#[test]
fn a_report_adds_up_two_kinds_of_rows_under_one_name() {
    let count = |rows, kept: &str| Count { table: "payments".into(), rows, kept: kept.into() };
    let report = planned(&[count(3, ""), count(1, "a record of charges")], Vec::new());
    let table = &report.tables["payments"];
    assert_eq!((table.planned, table.kept.as_str()), (4, ""));
}

#[test]
fn a_changed_plan_has_another_digest() {
    let count = |rows| vec![Count { table: "notes".into(), rows, kept: String::new() }];
    let first = plan_digest("acme", "ann", &count(2));
    assert_eq!(first, plan_digest("acme", "ann", &count(2)));
    for other in [
        plan_digest("acme", "ann", &count(3)),
        plan_digest("other", "ann", &count(2)),
        plan_digest("acme", "bob", &count(2)),
        plan_digest("acm", "eann", &count(2)),
    ] {
        assert_ne!(first, other);
    }
    assert_ne!(hash("acm", "eann"), hash("acme", "ann"));
}

#[test]
fn only_the_user_or_the_permission_may_ask() {
    let mut caller = Caller { tenant: "acme".into(), user: "ann".into(), permissions: Vec::new(), limited: false };
    assert!(caller.may("ann", "userdata:others").is_ok());
    assert!(caller.may("bob", "userdata:others").is_err());
    caller.permissions.push("userdata:others".into());
    assert!(caller.may("bob", "userdata:others").is_ok());
    assert!(caller.may("", "userdata:others").is_err());
}

fn work(number: i64, kind: &str, keep: &str, properties: &str) -> Val {
    let option = |key: &str, value: &str| Val::list([Val::from(key), Val::from(value)]);
    Val::list([
        Val::Int(number),
        Val::from("Orders.method"),
        Val::list([option("kind", kind), option("name", "orders"), option("keep", keep)]),
        Val::from(format!(r#"{{"properties":{{{properties}}}}}"#)),
    ])
}

#[test]
fn an_export_needs_its_erase_or_a_reason_to_keep() {
    let both = r#""user":{},"after":{}"#;
    let export = |keep| work(0, "export", keep, both);
    let erase = work(1, "erase", "", both);
    assert!(marked(&Val::list([export(""), erase.clone()])).is_ok());
    assert!(marked(&Val::list([export("tax law")])).is_ok());
    assert!(marked(&Val::list([export("")])).is_err());
    assert!(marked(&Val::list([erase.clone()])).is_err());
    assert!(marked(&Val::list([export("tax law"), erase])).is_err());
    assert!(marked(&Val::list([work(0, "export", "why", r#""user":{}"#)])).is_err());
}

#[test]
fn a_later_block_is_only_for_the_export_that_was_recorded() {
    let caller = Caller { tenant: "acme".into(), user: "ann".into(), ..Caller::default() };
    let mine = hash("acme", "ann");
    assert!(same_export(("export", "acme", "self", &mine), &caller, "ann"));
    for row in [
        ("erase", "acme", "self", mine.as_str()),
        ("export", "other", "self", &mine),
        ("export", "acme", "bob", &mine),
        ("export", "acme", "self", "#0"),
    ] {
        assert!(!same_export(row, &caller, "ann"));
    }
}

#[test]
fn an_api_key_cannot_erase() {
    let key = Caller { tenant: "acme".into(), user: "ann".into(), limited: true, ..Caller::default() };
    assert!(key.full().is_err());
    assert!(Caller::default().full().is_ok());
}

#[test]
fn an_export_leaves_the_counts_of_all_its_blocks() {
    let part = |rows: usize| Part { table: "notes".into(), kept: String::new(), rows: vec!["{}".into(); rows] };
    let mut report = Report::default();
    report.give(&[part(2)]);
    // The next block reads what the one before has stored.
    let mut report = Report::read(&report.text());
    report.give(&[part(3)]);
    assert_eq!(report.tables["notes"].given, 5);
    // An erase does not speak of it.
    assert!(!Report { tables: [("notes".to_owned(), Table::default())].into(), notes: Vec::new() }.text().contains("given"));
}

#[test]
fn a_report_says_which_events_of_notices_stay() {
    let both = unsearched(true, false, true).join(" ");
    assert!(both.contains("events of notices are erased") && both.contains("[webhooks] keep_days (30 by default)"), "{both}");
    let hooks = unsearched(false, false, true).join(" ");
    assert!(hooks.contains("the app sends itself name no user") && !hooks.contains("notices"), "{hooks}");
    assert!(unsearched(false, false, false).is_empty());
}

#[test]
fn a_name_with_a_part_that_can_go_is_not_shown_as_kept() {
    let part = |kept: &str| Part { table: "payments".into(), kept: kept.into(), rows: vec!["{}".into()] };
    for order in [[part(""), part("a record of charges")], [part("a record of charges"), part("")]] {
        let mut report = Report::default();
        report.give(&order);
        let table = &report.tables["payments"];
        assert_eq!((table.given, table.kept.as_str()), (2, ""));
    }
    let mut report = Report::default();
    report.give(&[part("a record of charges")]);
    assert_eq!(report.tables["payments"].kept, "a record of charges");
}
