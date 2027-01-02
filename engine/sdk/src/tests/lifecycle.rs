//! The life of a sync module with a fake engine: check, open, a sync call, a
//! failed call, close and free. The open answer comes on its own thread, so the
//! test waits for it.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use v2_abi::{self as abi, Answer, Cell, Done, Head, NOT_FOUND, NOW, OK, REFUSED, Text, Value, shape};

use crate::args::Args;
use crate::arena::Arena;
use crate::error::Error;
use crate::host::Host;
use crate::module::{Module, NoSettings, Service};
use crate::reply::Reply;
use crate::table::table;
use crate::value::Val;

struct Demo;

impl Module for Demo {
    type Settings = NoSettings;
    type Instance = ();
    const NAME: &'static str = "demo";
    const RELEASE: &'static str = "0.0.0";
    const SERVICES: &'static [Service<()>] = &[Service::now("demo.echo/1", echo), Service::now("demo.fail/1", fail)];

    fn open(_settings: NoSettings, _host: &Host) -> Result<(), Error> {
        Ok(())
    }
}

fn echo(_state: &(), args: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(args.to_val()))
}

fn fail(_state: &(), _args: Args<'_>) -> Result<Reply, Error> {
    Err(Error::refused("nope", "must be something else"))
}

/// Answers the engine has received, as (ticket, status).
static RECEIVED: Mutex<Vec<(u64, u32)>> = Mutex::new(Vec::new());

unsafe extern "C" fn fake_find(_this: *mut c_void, _service: Text, _entry: Text) -> u32 {
    NOT_FOUND
}

unsafe extern "C" fn fake_log(_this: *mut c_void, _level: u32, _message: Text) {}

unsafe extern "C" fn fake_start(
    _this: *mut c_void,
    _service: u32,
    _args: *const Cell<'_>,
    _ticket: u64,
    _out: *mut Answer,
) -> u32 {
    abi::LATER
}

unsafe extern "C" fn fake_cancel(_this: *mut c_void, _ticket: u64) {}

unsafe extern "C" fn fake_done(_to: *mut c_void, items: *mut Done, len: usize) {
    for index in 0..len {
        // SAFETY: the SDK hands over `len` items and does not read them again.
        let done = unsafe { ptr::read(items.add(index)) };
        RECEIVED.lock().unwrap().push((done.ticket, done.answer.status));
    }
}

fn fake_host() -> abi::Host {
    abi::Host {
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
    }
}

fn wait_for(ticket: u64) -> Option<u32> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let found = RECEIVED.lock().unwrap().iter().find(|(seen, _)| *seen == ticket).map(|(_, status)| *status);
        if found.is_some() {
            return found;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

fn args_of(value: &Val) -> Arena {
    Arena::new(value).unwrap()
}

#[test]
fn check_open_call_close_free() {
    let module = table::<Demo>();
    let host = fake_host();
    let empty = args_of(&Val::List(Vec::new()));

    let mut checked = MaybeUninit::<Answer>::uninit();
    // SAFETY: the table is the one of this module; the arguments and `checked` are live.
    unsafe { (module.check)(empty.root(), checked.as_mut_ptr()) };
    // SAFETY: `check` wrote the answer.
    assert_eq!(unsafe { checked.assume_init() }.status, OK);

    let mut opened = MaybeUninit::<Answer>::uninit();
    // SAFETY: the host and the settings live for the call; `opened` has room for an answer.
    let instance = unsafe { (module.open)(&host, empty.root(), 7, opened.as_mut_ptr()) };
    assert!(!instance.is_null());
    assert_eq!(wait_for(7), Some(OK));

    let input = args_of(&Val::List(vec![Val::Int(1), Val::Text("x".to_owned())]));
    let mut answer = MaybeUninit::<Answer>::uninit();
    // SAFETY: the instance came from `open`; the arguments and `answer` are live.
    let status = unsafe { (module.start)(instance, 0, input.root(), 8, answer.as_mut_ptr()) };
    assert_eq!(status, NOW);
    // SAFETY: a `NOW` answer means the engine wrote `answer`.
    let answer = unsafe { answer.assume_init() };
    assert_eq!(answer.shape(), shape::CELL);
    assert!(matches!(answer.cell(), Value::List(items) if items.len() == 2));

    let mut failed = MaybeUninit::<Answer>::uninit();
    // SAFETY: as above.
    let status = unsafe { (module.start)(instance, 1, input.root(), 9, failed.as_mut_ptr()) };
    assert_eq!(status, NOW);
    // SAFETY: as above.
    assert_eq!(unsafe { failed.assume_init() }.status, REFUSED);

    // SAFETY: the instance is open and no call is running.
    unsafe { (module.close)(instance, 10) };
    assert_eq!(wait_for(10), Some(OK));
    // SAFETY: `close` was answered, so the instance is freed once.
    unsafe { (module.free)(instance) };
}
