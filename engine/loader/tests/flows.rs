//! Flows through the loader, with the fixtures `flow` and `relay`: the reader of
//! the engine, the flows between two modules, and `uses`. Not run yet: run after
//! all coding.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use v2_abi::{Answer, Cell, Value};
use v2_loader::{CallError, FlowReader, Kind, LoadError, Loaded, Section, Set, holds_flow, load};

mod common;
use common::{block_on, install, manifest};

const RELAY_USES: &str = "uses = [\"flow.count/1\", \"flow.fail/1\", \"flow.forever/1\", \"flow.slow/1\", \
                          \"flow.dropped/1\", \"nobody.gives/1?\"]\n";

struct App {
    _root: TempDir,
    set: Arc<Set>,
}

/// Opens `flow`, and `relay` which uses it.
fn app() -> App {
    let root = TempDir::new().expect("temp");
    install(root.path(), "flow", &manifest("flow"));
    install(root.path(), "relay", &format!("{}{RELAY_USES}", manifest("relay")));
    // `relay` is named first: `uses` puts `flow` before it.
    let loaded: Vec<Loaded> = ["relay", "flow"].map(|name| load(root.path(), name).expect("loads")).into();
    let set = Arc::new(Set::open(&loaded, &[], Vec::new(), 64).expect("opens"));
    App { _root: root, set }
}

impl App {
    fn target(&self, service: &str) -> u32 {
        self.set.target(service, "").expect("given")
    }

    fn open(&self, service: &str, args: &[Cell<'_>]) -> FlowReader {
        let args = Cell::list(args).expect("short");
        self.set.open_flow(self.target(service), &args, Some("acme")).expect("opens")
    }

    fn call(&self, service: &str, args: &[Cell<'_>]) -> Result<Answer, CallError> {
        let args = Cell::list(args).expect("short");
        block_on(self.set.call(self.target(service), &args))
    }

    /// Waits until the number that `service` gives is `count`.
    fn until(&self, service: &str, count: i64, or: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.call(service, &[]).expect("counts").cell() {
                Value::Int(now) if now >= count => return,
                Value::Int(_) => {}
                other => panic!("{other:?}"),
            }
            assert!(Instant::now() < deadline, "{or}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// The close of a flow reaches the module's thread a moment later.
    fn until_dropped(&self, count: i64) {
        self.until("flow.dropped/1", count, "the work was not stopped");
    }
}

/// Reads to the end: the items as numbers, and the error if the flow failed.
fn drain(reader: &mut FlowReader) -> (Vec<i64>, Option<CallError>) {
    let mut items = Vec::new();
    loop {
        match block_on(reader.next_block(64)) {
            Ok(Some(block)) => items.extend(block.items().iter().map(|item| match item.get() {
                Value::Int(number) => number,
                other => panic!("{other:?}"),
            })),
            Ok(None) => return (items, None),
            Err(error) => return (items, Some(error)),
        }
    }
}

fn poll_once(reader: &mut FlowReader) -> bool {
    let mut context = Context::from_waker(Waker::noop());
    matches!(pin!(reader.next_block(1)).poll(&mut context), Poll::Pending)
}

#[test]
fn the_engine_reads_every_item_then_the_end() {
    let app = app();
    let mut reader = app.open("flow.count/1", &[Cell::int(100)]);
    assert_eq!(reader.tenant(), Some("acme"));
    let (items, error) = drain(&mut reader);
    assert_eq!(items, (0..100).collect::<Vec<_>>());
    assert!(error.is_none());
    assert!(block_on(reader.next_block(1)).expect("still the end").is_none());
}

#[test]
fn a_failure_comes_after_the_items_and_stays_a_failure() {
    let app = app();
    let mut reader = app.open("flow.fail/1", &[Cell::int(5)]);
    let (items, error) = drain(&mut reader);
    assert_eq!(items, [0, 1, 2, 3, 4]);
    let error = error.expect("failed");
    assert_eq!((error.kind, error.code.as_str()), (Kind::Refused, "E_CONFLICT"));
    assert!(block_on(reader.next_block(1)).is_err(), "never a normal end");
}

#[test]
fn a_panic_ends_the_flow_with_an_error() {
    let app = app();
    let (items, error) = drain(&mut app.open("flow.panic/1", &[]));
    assert_eq!(items, [1]);
    assert_eq!(error.expect("failed").kind, Kind::Panicked);
}

#[test]
fn a_reader_that_leaves_stops_the_work() {
    let app = app();
    let mut reader = app.open("flow.forever/1", &[]);
    let first = block_on(reader.next_block(3)).expect("reads").expect("items");
    assert!(!first.items().is_empty() && !first.ended());
    drop(reader);
    app.until_dropped(1);
    // Also while an ask waits.
    let mut quiet = app.open("flow.quiet/1", &[]);
    assert!(poll_once(&mut quiet));
    // The work of a flow that is closed before it starts is never made, so there
    // would be nothing to stop.
    app.until("flow.quiets/1", 1, "the work did not start");
    drop(quiet);
    app.until_dropped(2);
}

#[test]
fn a_cancelled_read_keeps_its_block_for_the_next_one() {
    let app = app();
    let mut reader = app.open("flow.slow/1", &[Cell::int(100)]);
    assert!(poll_once(&mut reader));
    assert!(poll_once(&mut reader), "the same ask goes on");
    thread::sleep(Duration::from_millis(200));
    let (items, error) = drain(&mut reader);
    assert_eq!((items, error), (vec![1], None));
}

#[test]
fn large_items_go_one_at_a_time_and_a_too_large_one_fails() {
    let app = app();
    let mut reader = app.open("flow.large/1", &[Cell::int(3), Cell::int(2 << 20)]);
    let mut seen = 0;
    while let Some(block) = block_on(reader.next_block(64)).expect("reads") {
        assert_eq!(block.items().len(), 1);
        assert!(matches!(block.items()[0].get(), Value::Bytes(bytes) if bytes.len() == 2 << 20));
        seen += 1;
    }
    assert_eq!(seen, 3);
    let mut reader = app.open("flow.large/1", &[Cell::int(1), Cell::int(17 << 20)]);
    assert!(block_on(reader.next_block(1)).is_err());
}

#[test]
fn a_call_hands_a_flow_to_the_engine_inside_its_answer() {
    let app = app();
    let answer = app.call("flow.web/1", &[Cell::int(10)]).expect("answers");
    assert!(holds_flow(&answer));
    let mut reader = app.set.flow_in(app.target("flow.web/1"), answer, None).expect("adopts");
    let head = reader.answer().expect("kept").cell();
    assert!(matches!(head, Value::List(items) if matches!(items[0].get(), Value::Int(200))));
    assert_eq!(drain(&mut reader).0, (0..10).collect::<Vec<_>>());
    // An answer that nobody adopts closes its flow when it is dropped.
    drop(app.call("flow.web/1", &[Cell::int(1_000)]).expect("answers"));
    app.until_dropped(2);
}

#[test]
fn a_flow_service_is_not_a_call_and_a_call_gives_no_flow() {
    let app = app();
    assert!(app.call("flow.count/1", &[Cell::int(1)]).is_err());
    let args = Cell::list(&[]).expect("empty");
    assert!(app.set.open_flow(app.target("flow.dropped/1"), &args, None).is_err());
}

#[test]
fn a_service_that_gives_no_flow_does_not_run_when_opened_as_one() {
    let app = app();
    let values = [Cell::int(3)];
    let args = Cell::list(&values).expect("short");
    let Err(refused) = app.set.open_flow(app.target("relay.sum/1"), &args, Some("acme")) else {
        panic!("opened")
    };
    assert!(refused.message.contains("is not a flow"), "{}", refused.message);
}

#[test]
fn modules_read_flows_of_modules() {
    let app = app();
    let answer = app.call("relay.sum/1", &[Cell::int(1_000)]).expect("sums");
    let Value::List(items) = answer.cell() else { panic!("{:?}", answer.cell()) };
    assert!(matches!(items[0].get(), Value::Int(499_500)));
    let answer = app.call("relay.fail/1", &[Cell::int(3)]).expect("reports");
    let Value::List(items) = answer.cell() else { panic!("{:?}", answer.cell()) };
    assert!(matches!(items[0].get(), Value::Int(3)));
    assert!(matches!(items[1].get(), Value::Text("E_CONFLICT")));
    assert!(matches!(items[2].get(), Value::Bool(true)));
    let answer = app.call("relay.cancel/1", &[]).expect("cancels");
    let Value::List(items) = answer.cell() else { panic!("{:?}", answer.cell()) };
    assert!(matches!((items[0].get(), items[1].get()), (Value::Int(3), Value::Int(1))));
}

#[test]
fn the_operators_work_and_take_closes_the_flow() {
    let app = app();
    let answer = app.call("relay.shape/1", &[]).expect("shapes");
    let Value::List(parts) = answer.cell() else { panic!("{:?}", answer.cell()) };
    let Value::List(items) = parts[0].get() else { panic!("items") };
    let items: Vec<_> = items.iter().map(|item| format!("{:?}", item.get())).collect();
    assert_eq!(items, ["Int(0)", "Int(20)", "Int(40)", "Int(60)", "Int(80)"]);
    assert!(matches!(parts[1].get(), Value::Int(1)), "the work was stopped");
    assert!(matches!(parts[2].get(), Value::Bool(true)), "the optional use is missing");
}

#[test]
fn a_kept_flow_lives_on_and_a_given_one_changes_its_owner() {
    let app = app();
    drop(app.call("relay.keep/1", &[Cell::int(10)]).expect("keeps"));
    assert!(matches!(app.call("relay.read/1", &[]).expect("reads").cell(), Value::Int(45)));
    let answer = app.call("relay.give/1", &[Cell::int(10)]).expect("gives");
    assert!(holds_flow(&answer));
    let mut reader = app.set.flow_in(app.target("relay.give/1"), answer, Some("acme")).expect("adopts");
    assert_eq!(drain(&mut reader).0, (0..10).collect::<Vec<_>>());
}

#[test]
fn a_flow_service_is_read_through_uses_and_not_found_by_name() {
    let app = app();
    assert!(matches!(app.call("relay.find/1", &[]).expect("answers").cell(), Value::Bool(false)));
}

#[test]
fn a_module_has_a_limit_of_flows_and_reads_only_its_own() {
    let app = app();
    let answer = app.call("relay.limit/1", &[Cell::int(300)]).expect("opens");
    let Value::List(items) = answer.cell() else { panic!("{:?}", answer.cell()) };
    assert!(matches!(items[0].get(), Value::Int(256)));
    assert!(matches!(items[1].get(), Value::Text("E_UNAVAILABLE")));
    // The flows went with the call, so there is room again.
    let mine = app.open("flow.quiet/1", &[]);
    // The first numbers of a set are the small ones; none is the relay's.
    for number in 0..4 {
        let error = app.call("relay.other/1", &[Cell::int(number)]).expect_err("not its own");
        assert_eq!(error.code, "E_NOT_FOUND");
    }
    drop(mine);
}

#[test]
fn the_close_of_the_modules_ends_the_flows_with_an_error() {
    let app = app();
    let mut reader = app.open("flow.quiet/1", &[]);
    assert!(poll_once(&mut reader));
    let App { _root, set } = app;
    drop(set);
    assert!(block_on(reader.next_block(1)).is_err());
}

#[test]
fn a_missing_use_and_a_circle_stop_the_start() {
    let root = TempDir::new().expect("temp");
    install(root.path(), "relay", &format!("{}{RELAY_USES}", manifest("relay")));
    let loaded = vec![load(root.path(), "relay").expect("loads")];
    let error = Set::open(&loaded, &[], Vec::new(), 64).err().expect("nothing gives the flows");
    assert!(matches!(error, LoadError::Uses { .. }), "{error}");
    assert!(error.to_string().contains("vector2 install flow"), "{error}");

    install(root.path(), "flow", &format!("{}uses = [\"relay.sum/1\"]\n", manifest("flow")));
    let loaded: Vec<Loaded> = ["flow", "relay"].map(|name| load(root.path(), name).expect("loads")).into();
    let error = Set::open(&loaded, &[("flow".into(), Section::empty())], Vec::new(), 64).err().expect("a circle");
    assert!(matches!(error, LoadError::Cycle { .. }), "{error}");
}
