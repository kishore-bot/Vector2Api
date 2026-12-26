//! The answers of flows: a block of items, the number of a flow, and the fault
//! that ends one.

use std::ffi::c_void;
use std::ptr;
use std::slice;
use std::task::{Context, Poll};

use v2_abi::{Answer, Cell, FLOW_TAG, OK, TooLong, shape};
use v2_flow::{Fault, Got};

use super::Receiver;
use crate::arena::Arena;
use crate::error::Error;
use crate::value::Val;

/// Everything a block answer points at.
struct Block {
    /// Never read again: texts and bytes of the cells stay in these buffers.
    _items: Vec<Val>,
    _cells: Vec<Cell<'static>>,
    root: Cell<'static>,
}

/// `[LIST of items, ended]`. The items are taken over: their texts and bytes are
/// not copied. Two allocations, whatever the number of items.
pub(crate) fn block(items: Vec<Val>, ended: bool) -> Answer {
    match build(items, ended) {
        Ok(answer) => answer,
        Err(TooLong) => Error::failed("too_long", "an item is too long").into_answer(),
    }
}

fn build(items: Vec<Val>, ended: bool) -> Result<Answer, TooLong> {
    let mut nodes = 2;
    for item in &items {
        count(item, &mut nodes)?;
    }
    let mut cells = vec![Cell::NULL; nodes];
    let mut writer = Writer { base: cells.as_mut_ptr(), next: 2 + items.len() };
    for (at, item) in items.iter().enumerate() {
        writer.put(item, 2 + at)?;
    }
    // SAFETY: the `items.len()` cells from 2 were written just above, and the
    // vector of cells is not resized, so they stay where they are.
    let list = unsafe { slice::from_raw_parts(writer.base.add(2), items.len()) };
    // SAFETY: cells 0 and 1 are inside the vector, and nothing else writes them.
    unsafe {
        writer.base.write(Cell::list(list)?);
        writer.base.add(1).write(Cell::bool(ended));
    }
    // SAFETY: as for `list`; the two cells live as long as the vector.
    let top = unsafe { slice::from_raw_parts(writer.base, 2) };
    let root = Cell::list(top)?;
    let raw = Box::into_raw(Box::new(Block { _items: items, _cells: cells, root }));
    // SAFETY: `raw` is the box above, alive until `free_block`; `root` is a field of it.
    let root = unsafe { ptr::addr_of!((*raw).root) };
    // SAFETY: the pointers inside point into the buffers of the two vectors of the
    // box, which do not move when the box does. Memory: owned by the answer, freed
    // once by `free_block`, on any thread. Nobody changes it after this line.
    // The answer stands alone: a cancel or a close of the module leaves it valid,
    // and nothing that can panic runs between `into_raw` and here.
    Ok(unsafe { Answer::from_parts(OK, shape::CELL, root.cast(), 1, raw.cast(), free_block) })
}

unsafe extern "C" fn free_block(owner: *mut c_void) {
    // SAFETY: `build` made the owner with `Box::into_raw`; the answer calls this
    // once, on any thread, also after a cancel or after the module closed (its
    // library is never unloaded). Only plain memory is freed.
    drop(unsafe { Box::from_raw(owner.cast::<Block>()) });
}

/// Counts the cells of one item, and refuses what a cell cannot hold.
fn count(value: &Val, nodes: &mut usize) -> Result<(), TooLong> {
    *nodes += 1;
    let len = match value {
        Val::Text(text) => text.len(),
        Val::Bytes(bytes) => bytes.len(),
        Val::List(items) => {
            for item in items {
                count(item, nodes)?;
            }
            items.len()
        }
        Val::Null | Val::Bool(_) | Val::Int(_) | Val::Float(_) => 0,
    };
    u32::try_from(len).map(|_| ()).map_err(|_| TooLong)
}

struct Writer {
    base: *mut Cell<'static>,
    next: usize,
}

impl Writer {
    /// Writes the cell of `value` at `slot`; `count` made room for all below it.
    fn put(&mut self, value: &Val, slot: usize) -> Result<(), TooLong> {
        let cell = match value {
            Val::Null => Cell::NULL,
            Val::Bool(value) => Cell::bool(*value),
            Val::Int(value) => Cell::int(*value),
            Val::Float(value) => Cell::float(*value),
            // SAFETY: the buffer of the text belongs to the items, which live as
            // long as the answer does.
            Val::Text(text) => Cell::text(unsafe { &*ptr::from_ref::<str>(text) })?,
            // SAFETY: as for the text.
            Val::Bytes(bytes) => Cell::bytes(unsafe { &*ptr::from_ref::<[u8]>(bytes) })?,
            Val::List(items) => {
                let first = self.next;
                self.next += items.len();
                for (offset, item) in items.iter().enumerate() {
                    self.put(item, first + offset)?;
                }
                // SAFETY: the cells were written just above, next to each other,
                // inside the vector that is never resized.
                Cell::list(unsafe { slice::from_raw_parts(self.base.add(first), items.len()) })?
            }
        };
        // SAFETY: `slot` is a cell of the vector that only this write touches.
        unsafe { self.base.add(slot).write(cell) };
        Ok(())
    }
}

/// `["flow", number]`: the answer to the start of a flow service.
pub(crate) fn number(number: u64) -> Answer {
    let value = Val::list([Val::from(FLOW_TAG), Val::Int(number as i64)]);
    match Arena::new(&value) {
        Ok(arena) => arena.into_answer(OK),
        Err(_) => Error::failed("too_long", "the answer is too long").into_answer(),
    }
}

/// Reads the items that are ready, `max` at most, as the answer of an ask. The
/// flag says that the flow is over: it ended, or this answer is its fault.
pub(crate) fn poll(reader: &mut Receiver, cx: &mut Context<'_>, max: usize) -> Poll<(Answer, bool)> {
    let mut items = Vec::new();
    reader.poll_block(cx, max, &mut items).map(|got| match got {
        Ok(got) => (block(items, got == Got::End), got == Got::End),
        Err(Fault::Failed(error)) => (error.into_answer(), true),
        Err(Fault::Dropped) => {
            let message = "the flow stopped before its end. The log of the module says why.";
            (Error::failed("flow_dropped", message).into_answer(), true)
        }
    })
}
