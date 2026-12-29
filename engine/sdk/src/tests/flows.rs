//! The flows a module gives, with a fake engine: blocks, the error after the
//! items, one ask at a time, cancel, close in the middle, panic and close of the
//! module.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use v2_abi::{self as abi, Answer, CANCELLED, Cell, Done, FAILED, Head, LATER, NOT_FOUND, NOW, OK, PANICKED, REFUSED, Text, Value};

use crate::arena::Arena;
use crate::call::{Call, Work};
use crate::error::Error;
use crate::flow::Out;
use crate::host::Host;
use crate::module::{Module, NoSettings, Service};
use crate::reply::Reply;
use crate::table::table;
use crate::value::Val;

struct Numbers;

impl Module for Numbers {
    type Settings = NoSettings;
    type Instance = ();
    const NAME: &'static str = "numbers";
    const RELEASE: &'static str = "0.0.0";
    const SERVICES: &'static [Service<()>] = &[
        Service::flow("numbers.count/1", count).buffer(2),
        Service::flow("numbers.never/1", never),
        Service::flow("numbers.boom/1", boom),
    ];

    fn open(_settings: NoSettings, _host: &Host) -> Result<(), Error> {
        Ok(())
    }
}

/// `[count, fail]`: the numbers below `count`, then an error when `fail`.
fn count(call: Call<()>, mut out: Out) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let (count, fail) = (args.int(0)?, args.bool(1)?);
        for number in 0..count {
            out.send(number).await?;
        }
        if fail {
            return Err(Error::failed("broke", "the source broke"));
        }
        Ok(Reply::Nothing)
    })
}

fn never(_call: Call<()>, _out: Out) -> Work {
    Box::pin(std::future::pending())
}

fn boom(_call: Call<()>, mut out: Out) -> Work {
    Box::pin(async move {
        out.send(1i64).await?;
        panic!("boom");
    })
}

/// Answers the engine has received, by ticket. Each test uses tickets of its own.
static RECEIVED: Mutex<Vec<Done>> = Mutex::new(Vec::new());

unsafe extern "C" fn fake_find(_: *mut c_void, _: Text, _: Text) -> u32 {
    NOT_FOUND
}

unsafe extern "C" fn fake_log(_: *mut c_void, _: u32, _: Text) {}

unsafe extern "C" fn fake_start(_: *mut c_void, _: u32, _: *const Cell<'_>, _: u64, _: *mut Answer) -> u32 {
    abi::LATER
}

unsafe extern "C" fn fake_cancel(_: *mut c_void, _: u64) {}

unsafe extern "C" fn fake_done(_: *mut c_void, items: *mut Done, len: usize) {
    for index in 0..len {
        // SAFETY: the SDK hands over `len` items and does not read them again.
        RECEIVED.lock().unwrap().push(unsafe { ptr::read(items.add(index)) });
    }
}

fn wait_for(ticket: u64) -> Answer {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        {
            let mut received = RECEIVED.lock().unwrap();
            if let Some(at) = received.iter().position(|done| done.ticket == ticket) {
                return received.swap_remove(at).answer;
            }
        }
        assert!(Instant::now() < deadline, "no answer for ticket {ticket}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// An open instance of the module, as the engine holds it.
struct Engine {
    module: abi::Module,
    instance: *mut c_void,
    _host: Box<abi::Host>,
    base: u64,
}

impl Engine {
    fn open(base: u64) -> Self {
        let module = table::<Numbers>();
        let host = Box::new(abi::Host {
            head: Head::of::<abi::Host>(),
            this: ptr::null_mut(),
            done: fake_done,
            log: fake_log,
            find: fake_find,
            start: fake_start,
            cancel: fake_cancel,
            uses: ptr::null(),
            uses_len: 0,
            test: ptr::null(),
        });
        let empty = Arena::new(&Val::List(Vec::new())).unwrap();
        let mut out = MaybeUninit::<Answer>::uninit();
        // SAFETY: the host lives as long as `Engine`; `out` has room for an answer.
        let instance = unsafe { (module.open)(&*host, empty.root(), base, out.as_mut_ptr()) };
        assert_eq!(wait_for(base).status, OK);
        Self { module, instance, _host: host, base }
    }

    fn call(&self, service: u32, args: Vec<Val>, ticket: u64) -> Option<Answer> {
        let args = Arena::new(&Val::List(args)).unwrap();
        let mut out = MaybeUninit::<Answer>::uninit();
        let ticket = self.base + ticket;
        // SAFETY: the instance is open; the arguments and `out` are live.
        let status = unsafe { (self.module.start)(self.instance, service, args.root(), ticket, out.as_mut_ptr()) };
        match status {
            // SAFETY: a `NOW` answer means the module wrote `out`.
            NOW => Some(unsafe { out.assume_init() }),
            LATER => None,
            other => panic!("status {other}"),
        }
    }

    fn start(&self, service: u32, args: Vec<Val>) -> i64 {
        let answer = self.call(service, args, 1).expect("a flow opens at once");
        match answer.cell() {
            Value::List([tag, number]) => match (tag.get(), number.get()) {
                (Value::Text(abi::FLOW_TAG), Value::Int(number)) => number,
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    fn next(&self, flow: i64, ticket: u64) -> Option<Answer> {
        self.call(abi::FLOW_NEXT, vec![Val::Int(flow), Val::Int(64)], ticket)
    }

    fn next_answer(&self, flow: i64, ticket: u64) -> Answer {
        self.next(flow, ticket).unwrap_or_else(|| wait_for(self.base + ticket))
    }

    fn close_flow(&self, flow: i64) {
        let answer = self.call(abi::FLOW_CLOSE, vec![Val::Int(flow)], 2).expect("at once");
        assert_eq!(answer.status, OK);
    }

    fn close(self) {
        // SAFETY: the instance is open.
        unsafe { (self.module.close)(self.instance, self.base + 99) };
        assert_eq!(wait_for(self.base + 99).status, OK);
        // SAFETY: `close` was answered, so the instance is freed once.
        unsafe { (self.module.free)(self.instance) };
    }
}

fn block(answer: &Answer) -> (Vec<i64>, bool) {
    assert_eq!(answer.status, OK, "{:?}", answer.cell());
    let Value::List([items, ended]) = answer.cell() else { panic!("no block") };
    let (Value::List(items), Value::Bool(ended)) = (items.get(), ended.get()) else { panic!("no block") };
    let numbers = items.iter().map(|item| match item.get() {
        Value::Int(number) => number,
        other => panic!("{other:?}"),
    });
    (numbers.collect(), ended)
}

/// Reads to the end. Gives the items and the status of what ended the flow.
fn drain(engine: &Engine, flow: i64) -> (Vec<i64>, u32) {
    let mut all = Vec::new();
    for ticket in 10..1000 {
        let answer = engine.next_answer(flow, ticket);
        if answer.status != OK {
            return (all, answer.status);
        }
        let (items, ended) = block(&answer);
        all.extend(items);
        if ended {
            return (all, OK);
        }
    }
    panic!("the flow does not end");
}

#[test]
fn a_flow_gives_every_item_then_ends_and_is_gone() {
    let engine = Engine::open(1000);
    let flow = engine.start(0, vec![Val::Int(20), Val::Bool(false)]);
    assert_eq!(drain(&engine, flow), ((0..20).collect(), OK));
    assert_eq!(engine.next_answer(flow, 500).status, REFUSED, "a flow that ended is gone");
    engine.close();
}

#[test]
fn an_error_comes_after_the_items_and_is_never_an_end() {
    let engine = Engine::open(2000);
    let flow = engine.start(0, vec![Val::Int(5), Val::Bool(true)]);
    assert_eq!(drain(&engine, flow), ((0..5).collect(), FAILED));
    assert_eq!(engine.next_answer(flow, 500).status, REFUSED);
    engine.close();
}

#[test]
fn wrong_arguments_come_out_at_the_first_ask() {
    let engine = Engine::open(3000);
    let flow = engine.start(0, vec![Val::from("no number")]);
    assert_eq!(engine.next_answer(flow, 10).status, REFUSED);
    engine.close();
}

#[test]
fn one_ask_at_a_time_and_close_answers_the_waiting_one() {
    let engine = Engine::open(4000);
    let flow = engine.start(1, Vec::new());
    assert!(engine.next(flow, 10).is_none(), "nothing is ready");
    let second = engine.next(flow, 11).expect("refused at once");
    assert_eq!(second.status, REFUSED);
    engine.close_flow(flow);
    assert_eq!(wait_for(4010).status, CANCELLED);
    engine.close_flow(flow);
    assert_eq!(engine.next_answer(flow, 12).status, REFUSED);
    engine.close();
}

#[test]
fn a_cancelled_ask_keeps_the_flow() {
    let engine = Engine::open(5000);
    let flow = engine.start(1, Vec::new());
    assert!(engine.next(flow, 10).is_none());
    // SAFETY: the instance is open.
    unsafe { (engine.module.cancel)(engine.instance, 5010) };
    assert_eq!(wait_for(5010).status, CANCELLED);
    assert!(engine.next(flow, 11).is_none(), "the flow still waits");
    engine.close();
    assert_eq!(wait_for(5011).status, CANCELLED, "the module ends its flows when it closes");
}

#[test]
fn a_panic_ends_the_flow_with_an_error_after_its_items() {
    let engine = Engine::open(6000);
    let flow = engine.start(2, Vec::new());
    assert_eq!(drain(&engine, flow), (vec![1], PANICKED));
    engine.close();
}

#[test]
fn a_flow_closed_in_the_middle_takes_no_more_asks() {
    let engine = Engine::open(7000);
    let flow = engine.start(0, vec![Val::Int(1_000_000), Val::Bool(false)]);
    let first = engine.next_answer(flow, 10);
    assert!(!block(&first).0.is_empty());
    engine.close_flow(flow);
    assert_eq!(engine.next_answer(flow, 11).status, REFUSED);
    engine.close();
}
