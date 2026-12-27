//! The contract between the engine and a module. Only `#[repr(C)]` types, because
//! Rust has no fixed layout between two builds. No Rust, tokio or Python type
//! crosses it.
//!
//! The rules, for both sides:
//!
//! - **Version.** [`VERSION`] must be equal on both sides. Every table starts with
//!   a [`Head`], and a table that is too short is refused before use.
//! - **Threads.** Every function may be called from any thread, also by several at
//!   the same time. No function blocks, except [`Module::check`].
//! - **One answer.** Each `start` gives exactly one answer: at once, or later
//!   through one `done` with the same ticket. This also holds after `cancel`,
//!   after a panic and while closing. So nobody has to guess who frees what.
//! - **Arguments.** `args` and `settings` are always one `LIST` cell: the arguments
//!   in order, or one `[key, value]` list for each setting.
//! - **Memory.** What goes in (`*const Cell`, `Text`) is borrowed until the call
//!   returns. What comes out (`Answer`) is owned by who gets it, and is freed with
//!   its own `free`.
//! - **Panics** are caught on the side where they happen, and become an [`Answer`]
//!   with [`PANICKED`].
//! - **Life.** `check`, then `open`, calls, `close`, and `free` after `close` has
//!   been answered. After that answer the module does not call the host again.
//!   Answers to its own questions ([`Module::done`]) may still come until `free`.
//!   A library is never unloaded.
//!   One thing may still happen in `free`: closing a flow that the instance
//!   kept, through [`Host::start`].
//! - **The stop.** Before `close` the engine tells every module with `stopping`
//!   that the stop has begun: it takes no new work of its own. Calls still come
//!   and are answered. When the requests and the work of the app have ended or
//!   were cancelled, the engine asks `stopped`, and the module answers once the
//!   work it wants to end is done. The engine waits a limited time, then closes.
//!
//! **Flows** (streams). Items travel in blocks: one ask takes all that is ready.
//! They run over `start`, `cancel` and `done` like any call.
//!
//! - A service of kind [`service_kind::FLOW`] gives many items. Its `start`
//!   always returns [`NOW`], with the cell `[FLOW_TAG, number INT]`; a module
//!   that returns [`LATER`] is refused. So nothing can go wrong between the
//!   open and its answer. Wrong arguments come out at the first ask for items.
//!   The number is the module's own, and freeing this answer does not close it.
//! - [`FLOW_NEXT`] `[number INT, max INT]` answers the cell
//!   `[LIST of items, ended BOOL]`. It waits for one item and gives all that
//!   are ready, `max` at most. One ask at a time for each flow: a second one is
//!   refused. After `ended`, and after an error answer, the flow is gone. A
//!   flow that fails gives the items before the error first, and then the
//!   error: a failure never looks like a normal end. A cancelled ask keeps its
//!   flow, and no item is lost.
//! - [`FLOW_CLOSE`] `[number INT]` answers [`shape::NOTHING`] and ends the
//!   flow. An ask that waits still gets its one answer, [`CANCELLED`]. An
//!   unknown number does nothing.
//! - A call may give a flow inside its answer, where its caller expects one
//!   (the body of a web answer): the answer is a list, and its last item is
//!   `[FLOW_TAG, number INT]`. The answer owns that flow: `free` closes it, and
//!   so must not call the host. The reader keeps the answer as long as it reads.
//! - `[GIVEN_TAG, number INT]` in that place hands on a flow that this module
//!   itself reads. The number is the engine's, as the module got it.
//! - Every module ends its flows when it closes.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicI64, AtomicU32};

/// Raised by every change of a type here, until the first release. One change
/// does not raise it: a field added at the END of [`Host`]. An older module does
/// not read it, and a newer one looks at [`Head::size`] before it reads it.
pub const VERSION: u32 = 3;

/// A module exports one function with this name: [`Entry`].
pub const ENTRY: &str = "v2_module";

/// Returns the table of the module. It lives as long as the program.
pub type Entry = unsafe extern "C" fn() -> *const Module;

/// The first field of every table.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Head {
    pub version: u32,
    /// Bytes of the whole table.
    pub size: u32,
}

impl Head {
    #[must_use]
    pub const fn of<T>() -> Self {
        Self {
            version: VERSION,
            size: size_of::<T>() as u32,
        }
    }

    /// Whether the table has the version and at least the size of `T`.
    #[must_use]
    pub const fn fits<T>(&self) -> bool {
        self.version == VERSION && self.size as usize >= size_of::<T>()
    }
}

/// Borrowed UTF-8 text.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Text {
    pub ptr: *const u8,
    pub len: usize,
}

// Shared text in a static table. The pointer is only read.
unsafe impl Send for Text {}
unsafe impl Sync for Text {}

impl Text {
    #[must_use]
    pub const fn new(text: &str) -> Self {
        Self {
            ptr: text.as_ptr(),
            len: text.len(),
        }
    }

    /// Broken UTF-8 gives `None`.
    ///
    /// # Safety
    /// The pointer and the length are right, and the text lives for `'a`.
    #[must_use]
    pub unsafe fn get<'a>(self) -> Option<&'a str> {
        // SAFETY: promised by the caller.
        str::from_utf8(unsafe { bytes(self.ptr, self.len) }).ok()
    }
}

/// An empty slice may come with a null pointer.
///
/// # Safety
/// The pointer and the length are right, and the memory lives for `'a`.
unsafe fn bytes<'a, T>(ptr: *const T, len: usize) -> &'a [T] {
    if len == 0 {
        return &[];
    }
    // SAFETY: promised by the caller.
    unsafe { slice::from_raw_parts(ptr, len) }
}

/// The kinds of a [`Cell`].
pub mod kind {
    pub const NULL: u32 = 0;
    pub const BOOL: u32 = 1;
    pub const INT: u32 = 2;
    pub const FLOAT: u32 = 3;
    /// UTF-8. Also numbers that fit no other kind, times and UUIDs, as text.
    pub const TEXT: u32 = 4;
    pub const BYTES: u32 = 5;
    /// Cells in order. A typed value is the list of its fields in the order of
    /// its declaration, so no names travel.
    pub const LIST: u32 = 6;
}

#[repr(C)]
#[derive(Clone, Copy)]
union Word {
    int: i64,
    float: f64,
    ptr: *const c_void,
}

/// One value: 16 bytes, flat, borrowed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Cell<'a> {
    kind: u32,
    /// Bytes of a text or of bytes, cells of a list.
    len: u32,
    word: Word,
    life: PhantomData<&'a [u8]>,
}

// A cell is a value or a pointer to shared memory that is only read.
unsafe impl Send for Cell<'_> {}
unsafe impl Sync for Cell<'_> {}

/// What a [`Cell`] holds.
#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(&'a str),
    Bytes(&'a [u8]),
    List(&'a [Cell<'a>]),
}

impl std::fmt::Debug for Cell<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.get().fmt(f)
    }
}

/// A text, bytes or a list with more than `u32::MAX` items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

impl<'a> Cell<'a> {
    pub const NULL: Self = Self::word(kind::NULL, 0, Word { int: 0 });

    const fn word(kind: u32, len: u32, word: Word) -> Self {
        Self {
            kind,
            len,
            word,
            life: PhantomData,
        }
    }

    #[must_use]
    pub const fn bool(value: bool) -> Self {
        Self::word(kind::BOOL, 0, Word { int: value as i64 })
    }

    #[must_use]
    pub const fn int(value: i64) -> Self {
        Self::word(kind::INT, 0, Word { int: value })
    }

    #[must_use]
    pub const fn float(value: f64) -> Self {
        Self::word(kind::FLOAT, 0, Word { float: value })
    }

    fn many<T>(kind: u32, items: &'a [T]) -> Result<Self, TooLong> {
        let len = u32::try_from(items.len()).map_err(|_| TooLong)?;
        let ptr = items.as_ptr().cast();
        Ok(Self::word(kind, len, Word { ptr }))
    }

    /// # Errors
    /// The text is too long.
    pub fn text(value: &'a str) -> Result<Self, TooLong> {
        Self::many(kind::TEXT, value.as_bytes())
    }

    /// # Errors
    /// There are too many bytes.
    pub fn bytes(value: &'a [u8]) -> Result<Self, TooLong> {
        Self::many(kind::BYTES, value)
    }

    /// # Errors
    /// There are too many cells.
    pub fn list(value: &'a [Self]) -> Result<Self, TooLong> {
        Self::many(kind::LIST, value)
    }

    /// An unknown kind and broken UTF-8 read as [`Value::Null`], so a faulty
    /// module cannot give a wrong `&str`.
    #[must_use]
    #[inline]
    pub fn get(&self) -> Value<'a> {
        let len = self.len as usize;
        // SAFETY: only the constructors above set the kind, together with the
        // field that belongs to it and the lifetime of what it points to.
        unsafe {
            match self.kind {
                kind::BOOL => Value::Bool(self.word.int != 0),
                kind::INT => Value::Int(self.word.int),
                kind::FLOAT => Value::Float(self.word.float),
                kind::TEXT => {
                    str::from_utf8(bytes(self.word.ptr.cast(), len)).map_or(Value::Null, Value::Text)
                }
                kind::BYTES => Value::Bytes(bytes(self.word.ptr.cast(), len)),
                kind::LIST => Value::List(bytes(self.word.ptr.cast(), len)),
                _ => Value::Null,
            }
        }
    }
}

/// How a call ended. All but `OK` carry `[code, message]` as cells.
pub const OK: u32 = 0;
/// It failed, and the caller can do nothing about it.
pub const FAILED: u32 = 1;
/// What the caller sent is wrong. The message may be shown to the client.
pub const REFUSED: u32 = 2;
/// The module panicked. Its other calls go on.
pub const PANICKED: u32 = 3;
/// It ended early because of `cancel` or `close`.
pub const CANCELLED: u32 = 4;

/// The forms of an [`Answer`].
pub mod shape {
    /// `ptr` is null.
    pub const NOTHING: u32 = 0;
    /// `ptr` and `len` are bytes, for example finished JSON.
    pub const BYTES: u32 = 1;
    /// `ptr` is one [`Cell`](super::Cell); `len` is 1. What it points to belongs to the answer.
    pub const CELL: u32 = 2;
}

/// The first text of the cell that names a new flow of the module.
pub const FLOW_TAG: &str = "flow";
/// The first text of the cell that hands on a flow that the module reads.
pub const GIVEN_TAG: &str = "given";

/// The service number of [`Module::start`] that asks a flow for its next items.
/// Every module takes it; one without flows refuses it.
pub const FLOW_NEXT: u32 = u32::MAX - 1;
/// The service number of [`Module::start`] that closes a flow.
pub const FLOW_CLOSE: u32 = u32::MAX - 2;

/// The owned result of a call.
#[repr(C)]
#[derive(Debug)]
pub struct Answer {
    pub status: u32,
    pub shape: u32,
    ptr: *const c_void,
    len: usize,
    owner: *mut c_void,
    free: Option<unsafe extern "C" fn(*mut c_void)>,
}

// The owner is only touched by `free`, which any thread may call once.
unsafe impl Send for Answer {}
unsafe impl Sync for Answer {}

impl Answer {
    pub const EMPTY: Self = Self {
        status: OK,
        shape: shape::NOTHING,
        ptr: ptr::null(),
        len: 0,
        owner: ptr::null_mut(),
        free: None,
    };

    /// # Safety
    /// `ptr`, `len` and `shape` belong together and stay valid until
    /// `free(owner)`, which any thread may call.
    #[must_use]
    pub const unsafe fn from_parts(
        status: u32,
        shape: u32,
        ptr: *const c_void,
        len: usize,
        owner: *mut c_void,
        free: unsafe extern "C" fn(*mut c_void),
    ) -> Self {
        Self {
            status,
            shape,
            ptr,
            len,
            owner,
            free: Some(free),
        }
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        if self.shape != shape::BYTES || self.ptr.is_null() {
            return &[];
        }
        // SAFETY: `from_parts` promises it for this shape.
        unsafe { bytes(self.ptr.cast(), self.len) }
    }

    #[must_use]
    pub fn cell(&self) -> Value<'_> {
        if self.shape != shape::CELL || self.ptr.is_null() {
            return Value::Null;
        }
        // SAFETY: `from_parts` promises it for this shape.
        unsafe { &*self.ptr.cast::<Cell<'_>>() }.get()
    }
}

impl AsRef<[u8]> for Answer {
    fn as_ref(&self) -> &[u8] {
        self.bytes()
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(free) = self.free.take() {
            // SAFETY: taken, so it runs once, with the owner it came with.
            unsafe { free(self.owner) };
        }
    }
}

/// The answer to one ticket.
#[repr(C)]
#[derive(Debug)]
pub struct Done {
    pub ticket: u64,
    pub answer: Answer,
}

/// What `start` returns.
pub const NOW: u32 = 0;
/// `out` is untouched. A `done` with this ticket follows, or has already come.
pub const LATER: u32 = 1;

/// Takes over `len` answers: the receiver moves them out, and the sender does not
/// drop them. Many at once cost one wake-up.
pub type DoneFn = unsafe extern "C" fn(to: *mut c_void, items: *mut Done, len: usize);

/// The kinds of a [`Service`].
pub mod service_kind {
    /// One answer for each call.
    pub const CALL: u32 = 0;
    /// Many items: `start` opens a flow. See the rules at the top.
    pub const FLOW: u32 = 1;
}

/// One thing a module offers to the app, the engine and other modules.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Service {
    /// Name and version, for example `db.run/1`.
    pub name: Text,
    /// One of [`service_kind`].
    pub kind: u32,
}

/// One entry of `uses` in module.toml, as the engine found it at startup.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Use {
    /// The number for [`Host::start`], or [`NOT_FOUND`] when it may be missing.
    pub target: u32,
    /// One of [`service_kind`].
    pub kind: u32,
}

/// The table of a module.
#[repr(C)]
#[derive(Debug)]
pub struct Module {
    pub head: Head,
    /// The install name, for example `postgres`.
    pub name: Text,
    pub release: Text,
    pub services: *const Service,
    pub services_len: usize,

    /// Checks the settings and opens nothing. `vector2 check` calls only this.
    pub check: unsafe extern "C" fn(settings: *const Cell<'_>, out: *mut Answer),
    /// Makes an instance. It is ready when `ticket` is answered with `OK`; that
    /// answer may come from another thread before this function returns. After
    /// another answer only `free` may follow. Null when it panicked; then `out`
    /// has the reason and no answer follows.
    pub open: unsafe extern "C" fn(
        host: *const Host,
        settings: *const Cell<'_>,
        ticket: u64,
        out: *mut Answer,
    ) -> *mut c_void,
    /// Runs the service at this place in `services`. Returns [`NOW`] with `out`
    /// filled, or [`LATER`].
    pub start: unsafe extern "C" fn(
        instance: *mut c_void,
        service: u32,
        args: *const Cell<'_>,
        ticket: u64,
        out: *mut Answer,
    ) -> u32,
    /// Nobody waits for this ticket any more. A hint: its answer still comes.
    /// An unknown or finished ticket is ignored.
    pub cancel: unsafe extern "C" fn(instance: *mut c_void, ticket: u64),
    /// Answers to what the module asked through [`Host::start`]. `to` is the
    /// instance.
    pub done: DoneFn,
    /// The stop of the app has begun. A hint like `cancel`: nothing is answered,
    /// and calls are still made. It does not block. Called once at most.
    pub stopping: unsafe extern "C" fn(instance: *mut c_void),
    /// Answer `ticket` with `OK` when the work of the module's own that it wants
    /// to end has ended. Asked once at most, after `stopping`. It is answered
    /// also when `close` comes first.
    pub stopped: unsafe extern "C" fn(instance: *mut c_void, ticket: u64),
    /// No new calls. The running ones end within a short time, then `ticket` is
    /// answered as the last thing.
    pub close: unsafe extern "C" fn(instance: *mut c_void, ticket: u64),
    pub free: unsafe extern "C" fn(instance: *mut c_void),
}

// The table is static and is only read.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

/// The levels of [`Host::log`].
pub mod level {
    pub const ERROR: u32 = 1;
    pub const WARN: u32 = 2;
    pub const INFO: u32 = 3;
}

/// Returned by [`Host::find`] when no module gives the service.
pub const NOT_FOUND: u32 = u32::MAX;

/// What the engine shares with its modules while a test client runs the app. The
/// engine alone writes it.
#[repr(C)]
#[derive(Debug)]
pub struct Test {
    /// Not 0 while the test runs. Then a module sends nothing out of the computer.
    pub on: AtomicU32,
    /// How far the clock of the test is from the clock of the computer, in
    /// microseconds. 0 while `on` is 0.
    pub offset: AtomicI64,
}

/// The table of the engine, one for each instance of a module. It lives until the
/// instance is freed.
#[repr(C)]
#[derive(Debug)]
pub struct Host {
    pub head: Head,
    /// The first argument of every function here.
    pub this: *mut c_void,
    /// Answers to `open`, `start` and `close`.
    pub done: DoneFn,
    /// Writes one line to the log of the app. Never put a secret in it.
    pub log: unsafe extern "C" fn(this: *mut c_void, level: u32, message: Text),
    /// Finds a service of another module, for example `db.run/1`. `entry` is
    /// the name of a settings entry (`logs` in `@db("logs")`) or empty. Ask once,
    /// in `open`, and keep the number.
    pub find: unsafe extern "C" fn(this: *mut c_void, service: Text, entry: Text) -> u32,
    /// Asks another module. Works like [`Module::start`]; the answer comes to
    /// [`Module::done`].
    pub start: unsafe extern "C" fn(
        this: *mut c_void,
        service: u32,
        args: *const Cell<'_>,
        ticket: u64,
        out: *mut Answer,
    ) -> u32,
    pub cancel: unsafe extern "C" fn(this: *mut c_void, ticket: u64),
    /// The `uses` of this module, in the order of module.toml. So a module
    /// looks nothing up by name. It lives as long as the table.
    pub uses: *const Use,
    pub uses_len: usize,
    /// Null outside a test. It lives as long as the program.
    pub test: *const Test,
}

// The table is only read; `this` belongs to the engine and is made for any thread.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}
