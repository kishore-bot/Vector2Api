use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{align_of, offset_of, size_of};
use std::ptr;
use std::slice;

use v2_abi::{Answer, Cell, Done, Head, Host, Module, Service, Test, Text, Use, Value};

unsafe extern "C" {
    fn fixture_layout(len: *mut usize) -> *const usize;
    fn fixture_constants(len: *mut usize) -> *const u32;
    fn fixture_owned_answer(released: *mut c_int) -> Answer;
    fn fixture_c_entry() -> *const Module;
    fn fixture_cpp_entry() -> *const Module;
    fn fixture_cpp_throw_start(out: *mut Answer) -> u32;
    fn fixture_cpp_throw_check(out: *mut Answer);
    fn fixture_cpp_throw_open(out: *mut Answer) -> *mut c_void;
    fn fixture_cpp_throw_close(reached: *mut c_int);
    fn fixture_name(at: usize) -> *const c_char;
    fn fixture_call_host(host: *const Host);
}

// The private Cell and Answer fields also cross the boundary. The checks below
// exercise the Rust accessors and Drop with cells and an answer written by C.
#[repr(C)]
struct CellFields {
    kind: u32,
    len: u32,
    word: i64,
}

#[repr(C)]
struct AnswerFields {
    status: u32,
    shape: u32,
    ptr: *const c_void,
    len: usize,
    owner: *mut c_void,
    free: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[test]
fn c_layout_and_numbers_match_rust() {
    let layout = [
        size_of::<Head>(), align_of::<Head>(), offset_of!(Head, version), offset_of!(Head, size),
        size_of::<Text>(), align_of::<Text>(), offset_of!(Text, ptr), offset_of!(Text, len),
        size_of::<Cell>(), align_of::<Cell>(), offset_of!(CellFields, kind), offset_of!(CellFields, len), offset_of!(CellFields, word),
        size_of::<Answer>(), align_of::<Answer>(), offset_of!(Answer, status), offset_of!(Answer, shape),
        offset_of!(AnswerFields, ptr), offset_of!(AnswerFields, len), offset_of!(AnswerFields, owner), offset_of!(AnswerFields, free),
        size_of::<Done>(), align_of::<Done>(), offset_of!(Done, ticket), offset_of!(Done, answer),
        size_of::<Service>(), align_of::<Service>(), offset_of!(Service, name), offset_of!(Service, kind),
        size_of::<Use>(), align_of::<Use>(), offset_of!(Use, target), offset_of!(Use, kind),
        size_of::<Module>(), align_of::<Module>(), offset_of!(Module, head), offset_of!(Module, name),
        offset_of!(Module, release), offset_of!(Module, services), offset_of!(Module, services_len),
        offset_of!(Module, check), offset_of!(Module, open), offset_of!(Module, start), offset_of!(Module, cancel),
        offset_of!(Module, done), offset_of!(Module, stopping), offset_of!(Module, stopped),
        offset_of!(Module, close), offset_of!(Module, free),
        size_of::<Host>(), align_of::<Host>(), offset_of!(Host, head), offset_of!(Host, this), offset_of!(Host, done),
        offset_of!(Host, log), offset_of!(Host, find), offset_of!(Host, start), offset_of!(Host, cancel),
        offset_of!(Host, uses), offset_of!(Host, uses_len), offset_of!(Host, test),
        size_of::<Test>(), align_of::<Test>(), offset_of!(Test, on), offset_of!(Test, offset),
    ];
    let constants = [
        v2_abi::VERSION, v2_abi::kind::NULL, v2_abi::kind::BOOL, v2_abi::kind::INT,
        v2_abi::kind::FLOAT, v2_abi::kind::TEXT, v2_abi::kind::BYTES, v2_abi::kind::LIST,
        v2_abi::OK, v2_abi::FAILED, v2_abi::REFUSED, v2_abi::PANICKED, v2_abi::CANCELLED,
        v2_abi::shape::NOTHING, v2_abi::shape::BYTES, v2_abi::shape::CELL, v2_abi::NOW, v2_abi::LATER,
        v2_abi::service_kind::CALL, v2_abi::service_kind::FLOW,
        v2_abi::level::ERROR, v2_abi::level::WARN, v2_abi::level::INFO,
        v2_abi::FLOW_NEXT, v2_abi::FLOW_CLOSE, v2_abi::NOT_FOUND,
    ];
    let mut len = 0;
    // SAFETY: both functions return static arrays and write their lengths.
    unsafe {
        let from_c = fixture_layout(&mut len);
        assert_eq!(slice::from_raw_parts(from_c, len), layout);
        let from_c = fixture_constants(&mut len);
        assert_eq!(slice::from_raw_parts(from_c, len), constants);
    }
}

#[test]
fn rust_reads_and_frees_a_c_answer() {
    let mut released = 0;
    // SAFETY: released stays live until the answer is dropped below.
    let answer = unsafe { fixture_owned_answer(&mut released) };
    let Value::List(items) = answer.cell() else { panic!("C gave no list") };
    assert_eq!(answer.status, v2_abi::OK);
    assert!(matches!(items[0].get(), Value::Int(-123456789012345)));
    assert!(matches!(items[1].get(), Value::Bool(true)));
    assert!(matches!(items[2].get(), Value::Float(12.5)));
    assert!(matches!(items[3].get(), Value::Text("ABI")));
    assert!(matches!(items[4].get(), Value::Bytes([0, 1, 255])));
    assert!(matches!(items[5].get(), Value::Null));
    assert_eq!(released, 0);
    drop(answer);
    assert_eq!(released, 1);
}

unsafe extern "C" fn done(host: *mut c_void, items: *mut Done, len: usize) {
    // SAFETY: the fixture passes live arrays and callbacks run synchronously.
    let answers = unsafe { &mut *host.cast::<Vec<Done>>() };
    for at in 0..len {
        // SAFETY: done transfers each answer to the receiver.
        answers.push(unsafe { ptr::read(items.add(at)) });
    }
}

unsafe extern "C" fn log(_: *mut c_void, _: u32, _: Text) {}
unsafe extern "C" fn find(_: *mut c_void, _: Text, _: Text) -> u32 { v2_abi::NOT_FOUND }
unsafe extern "C" fn start(_: *mut c_void, _: u32, _: *const Cell<'_>, _: u64, out: *mut Answer) -> u32 {
    // SAFETY: the caller supplies an output slot.
    unsafe { out.write(Answer::EMPTY) };
    v2_abi::NOW
}
unsafe extern "C" fn cancel(_: *mut c_void, _: u64) {}

#[test]
fn the_c_and_cpp_examples_answer_open_a_call_and_shutdown() {
    for (entry, name, expected) in [
        (fixture_c_entry as v2_abi::Entry, "hello_c", br#""Hello from C""#.as_slice()),
        (fixture_cpp_entry as v2_abi::Entry, "hello_cpp", br#""Hello from C++""#.as_slice()),
    ] {
        let mut seen = Vec::<Done>::new();
        let host = Host {
            head: Head::of::<Host>(), this: (&raw mut seen).cast(), done, log, find,
            start, cancel, uses: ptr::null(), uses_len: 0, test: ptr::null(),
        };
        let mut answer = Answer::EMPTY;
        let args = Cell::list(&[]).expect("empty list");
        // SAFETY: the entry gives a static table, all callbacks use the live host
        // and borrowed argument list, and the instance is released after close.
        unsafe {
            let module = &*entry();
            assert!(module.head.fits::<Module>());
            assert_eq!(module.name.get(), Some(name));
            (module.check)(&args, &mut answer);
            assert_eq!(answer.status, v2_abi::OK);
            let instance = (module.open)(&host, &args, 1, &mut answer);
            assert!(!instance.is_null());
            assert_eq!((module.start)(instance, 0, &args, 2, &mut answer), v2_abi::NOW);
            assert_eq!(answer.bytes(), expected);
            (module.cancel)(instance, 2);
            let mut released = 0;
            let mut given = [Done { ticket: 9, answer: fixture_owned_answer(&mut released) }];
            (module.done)(instance, given.as_mut_ptr(), 1);
            // `done` takes the answers over: they are not dropped here.
            std::mem::forget(given);
            assert_eq!(released, 1);
            (module.stopping)(instance);
            (module.stopped)(instance, 3);
            (module.close)(instance, 4);
            (module.free)(instance);
        }
        let tickets: Vec<_> = seen.iter().map(|item| (item.ticket, item.answer.status)).collect();
        assert_eq!(tickets, [(1, v2_abi::OK), (3, v2_abi::OK), (4, v2_abi::OK)]);
    }
}

#[test]
fn cpp_exception_becomes_a_panic_answer() {
    let verify = |answer: Answer| {
        assert_eq!(answer.status, v2_abi::PANICKED);
        let Value::List(fields) = answer.cell() else { panic!("C++ gave no error") };
        assert!(matches!(fields[0].get(), Value::Text("panic")));
    };
    let mut checked = Answer::EMPTY;
    let mut opened = Answer::EMPTY;
    let mut started = Answer::EMPTY;
    // SAFETY: the fixture functions fill the live slots with static data.
    unsafe {
        let mut reached = 0;
        fixture_cpp_throw_close(&mut reached);
        assert_eq!(reached, 1);
        fixture_cpp_throw_check(&mut checked);
        assert!(fixture_cpp_throw_open(&mut opened).is_null());
        assert_eq!(fixture_cpp_throw_start(&mut started), v2_abi::NOW);
    }
    verify(checked);
    verify(opened);
    verify(started);
}

#[test]
fn c_names_match_rust() {
    for (at, name) in [v2_abi::ENTRY, v2_abi::FLOW_TAG, v2_abi::GIVEN_TAG].into_iter().enumerate() {
        // SAFETY: the fixture returns its three static C strings.
        let from_c = unsafe { CStr::from_ptr(fixture_name(at)) };
        assert_eq!(from_c.to_str(), Ok(name));
    }
}

unsafe extern "C" fn seen_log(this: *mut c_void, level: u32, message: Text) {
    // SAFETY: `this` is the list of the test, and the text is static.
    unsafe { (*this.cast::<Vec<String>>()).push(format!("log {level} {}", message.get().unwrap_or(""))) };
}

unsafe extern "C" fn seen_find(this: *mut c_void, service: Text, entry: Text) -> u32 {
    // SAFETY: as above.
    unsafe {
        let line = format!("find {} {}", service.get().unwrap_or(""), entry.get().unwrap_or(""));
        (*this.cast::<Vec<String>>()).push(line);
    }
    5
}

unsafe extern "C" fn seen_start(this: *mut c_void, target: u32, args: *const Cell<'_>, ticket: u64, out: *mut Answer) -> u32 {
    // SAFETY: as above; `args` is borrowed for this call and `out` is a slot.
    unsafe {
        let Value::List(items) = (*args).get() else { return v2_abi::LATER };
        (*this.cast::<Vec<String>>()).push(format!("start {target} {} {ticket}", items.len()));
        out.write(Answer::EMPTY);
    }
    v2_abi::NOW
}

unsafe extern "C" fn seen_cancel(this: *mut c_void, ticket: u64) {
    // SAFETY: as above.
    unsafe { (*this.cast::<Vec<String>>()).push(format!("cancel {ticket}")) };
}

#[test]
fn c_calls_the_functions_of_the_host_as_rust_declares_them() {
    let mut seen = Vec::<String>::new();
    let host = Host {
        head: Head::of::<Host>(), this: (&raw mut seen).cast(), done, log: seen_log, find: seen_find,
        start: seen_start, cancel: seen_cancel, uses: ptr::null(), uses_len: 0, test: ptr::null(),
    };
    // SAFETY: the host and its list live for the call.
    unsafe { fixture_call_host(&host) };
    assert_eq!(seen, ["log 2 db.run/1", "find db.run/1 logs", "start 5 6 7", "cancel 8"]);
}

#[test]
fn the_manifests_of_the_examples_are_read_by_the_loader() {
    for (folder, name) in [("hello_c", "hello_c"), ("hello_cpp", "hello_cpp")] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples").join(folder);
        let manifest = v2_loader::read_manifest(&path).expect("a manifest that the loader takes");
        assert_eq!((manifest.name.as_str(), manifest.gives.len()), (name, 1));
    }
}
