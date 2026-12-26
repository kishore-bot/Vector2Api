//! Answers that the engine builds from owned values: texts, numbers, bytes and
//! lists. The memory lives in one box, which `free` drops. Texts, bytes and lists
//! keep their heap buffers where they are, so the cells that point at them stay right.

use std::ffi::c_void;
use std::ptr;

use bytes::Bytes;
use v2_abi::{Answer, Cell, TooLong, shape};

use crate::answer::failure;

/// A value the engine gives back to a module.
#[derive(Debug, Clone, PartialEq)]
pub enum Owned {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Bytes),
    List(Vec<Owned>),
}

/// Everything that the cells of one answer point at.
#[derive(Default)]
struct Store {
    texts: Vec<String>,
    bytes: Vec<Bytes>,
    lists: Vec<Box<[Cell<'static>]>>,
}

/// The owner of an answer: the store, and the top cell that the answer points at.
struct Parts {
    _store: Store,
    top: Cell<'static>,
}

/// Turns `value` into one cell. Every pointer it takes stays valid while `store` lives.
fn build(store: &mut Store, value: Owned) -> Result<Cell<'static>, TooLong> {
    Ok(match value {
        Owned::Null => Cell::NULL,
        Owned::Bool(value) => Cell::bool(value),
        Owned::Int(value) => Cell::int(value),
        Owned::Float(value) => Cell::float(value),
        Owned::Text(text) => {
            store.texts.push(text);
            let last = store.texts.last().map_or("", String::as_str);
            // SAFETY: the buffer of a String does not move when the vector grows,
            // and the store keeps it until the answer is freed.
            let kept: &'static str = unsafe { &*ptr::from_ref::<str>(last) };
            Cell::text(kept)?
        }
        Owned::Bytes(bytes) => {
            store.bytes.push(bytes);
            let last: &[u8] = store.bytes.last().map_or(&[], Bytes::as_ref);
            // SAFETY: as for the text above; `Bytes` keeps its buffer in place.
            let kept: &'static [u8] = unsafe { &*ptr::from_ref::<[u8]>(last) };
            Cell::bytes(kept)?
        }
        Owned::List(items) => {
            let mut cells = Vec::with_capacity(items.len());
            for item in items {
                cells.push(build(store, item)?);
            }
            store.lists.push(cells.into_boxed_slice());
            let last: &[Cell<'static>] = store.lists.last().map_or(&[], |list| &list[..]);
            // SAFETY: as for the text above; the boxed slice keeps its buffer.
            let kept: &'static [Cell<'static>] = unsafe { &*ptr::from_ref::<[Cell<'static>]>(last) };
            Cell::list(kept)?
        }
    })
}

/// An answer with status `status` and `value` as its one cell. A value that is too
/// long for one answer becomes a failure, never a wrong answer.
#[must_use]
pub fn cell_answer(status: u32, value: Owned) -> Answer {
    let mut store = Store::default();
    let Ok(top) = build(&mut store, value) else {
        return failure(v2_abi::FAILED, "too-long", "a value is too long for one answer");
    };
    let raw = Box::into_raw(Box::new(Parts { _store: store, top }));
    // SAFETY: `raw` is the box above, alive until `free_parts`; `top` is one of its fields.
    let top = unsafe { ptr::addr_of!((*raw).top) };
    // SAFETY: the pointer and the owner stay valid until `free_parts` runs once.
    unsafe {
        Answer::from_parts(status, shape::CELL, top.cast::<c_void>(), 1, raw.cast::<c_void>(), free_parts)
    }
}

unsafe extern "C" fn free_parts(owner: *mut c_void) {
    // SAFETY: `owner` came from `Box::into_raw` in `cell_answer`, and is freed once.
    drop(unsafe { Box::from_raw(owner.cast::<Parts>()) });
}
