//! All the cells of one value in one block: one allocation, one free.
//!
//! The root takes the first cell. The items of a list take the cells next to each
//! other, after the cells already reserved. Text and bytes come after all cells.
//! The block is never resized once built, so the pointers inside it stay valid.

use std::mem::size_of;
use std::ptr;
use std::slice;
use std::str;

use v2_abi::{Answer, Cell, TooLong, shape};

use crate::answer::free_block;
#[cfg(feature = "async")]
use crate::args::Args;
#[cfg(feature = "async")]
use crate::error::Error;
use crate::value::{Node, View};

/// Bytes of one cell.
const CELL: usize = size_of::<Cell<'static>>();

/// One value, copied into one block of memory.
pub(crate) struct Arena {
    block: Vec<u64>,
}

impl Arena {
    /// Copies `value` into one block.
    ///
    /// # Errors
    /// A text, bytes or list has more than `u32::MAX` bytes or items.
    pub(crate) fn new<N: Node>(value: &N) -> Result<Self, TooLong> {
        let (mut nodes, mut data) = (0, 0);
        count(value, &mut nodes, &mut data)?;
        // Cells first, so the data starts at a known place. Whole words keep the
        // cells aligned.
        let bytes = nodes * CELL + data;
        let mut block = vec![0_u64; bytes.div_ceil(8)];
        let mut writer = Writer {
            base: block.as_mut_ptr().cast::<u8>(),
            next_cell: 1,
            next_data: nodes * CELL,
        };
        writer.put(value, 0);
        Ok(Self { block })
    }

    /// The root cell. It is the first cell of the block.
    pub(crate) fn root(&self) -> &Cell<'_> {
        // SAFETY: `new` wrote a complete cell at the start of the block, and the
        // block is not changed afterwards.
        unsafe { &*self.block.as_ptr().cast::<Cell<'_>>() }
    }

    /// The arguments of a call, when the root is a list.
    #[cfg(feature = "async")]
    pub(crate) fn args(&self) -> Result<Args<'_>, Error> {
        Args::from_cell(self.root())
    }

    /// The block as an answer. The answer frees the block with one call.
    pub(crate) fn into_answer(self, status: u32) -> Answer {
        let root = ptr::from_ref(self.root()).cast();
        let owner = Box::into_raw(Box::new(self)).cast();
        // SAFETY: the root and everything it points to stay in the block until
        // `free_block` gets the owner back. The answer calls it exactly once.
        unsafe { Answer::from_parts(status, shape::CELL, root, 1, owner, free_block) }
    }
}

/// Counts the cells and the data bytes, and refuses what a cell cannot hold.
fn count<N: Node>(value: &N, nodes: &mut usize, data: &mut usize) -> Result<(), TooLong> {
    *nodes += 1;
    match value.view() {
        View::Text(text) => *data += checked(text.len())?,
        View::Bytes(bytes) => *data += checked(bytes.len())?,
        View::List(items) => {
            checked(items.len())?;
            for item in items {
                count(item, nodes, data)?;
            }
        }
        View::Null | View::Bool(_) | View::Int(_) | View::Float(_) => {}
    }
    Ok(())
}

fn checked(len: usize) -> Result<usize, TooLong> {
    u32::try_from(len).map(|_| len).map_err(|_| TooLong)
}

/// Writes cells and data into the block. Every position is counted in `count`.
struct Writer {
    base: *mut u8,
    next_cell: usize,
    next_data: usize,
}

impl Writer {
    /// Writes the node of `value` at `slot`, and all nodes below it first.
    fn put<N: Node>(&mut self, value: &N, slot: usize) {
        let cell = match value.view() {
            View::Null => Cell::NULL,
            View::Bool(flag) => Cell::bool(flag),
            View::Int(number) => Cell::int(number),
            View::Float(number) => Cell::float(number),
            View::Text(text) => {
                let stored = self.data(text.as_bytes());
                // The bytes were copied from a `str`, so they are still UTF-8.
                str::from_utf8(stored)
                    .ok()
                    .and_then(|text| Cell::text(text).ok())
                    .unwrap_or(Cell::NULL)
            }
            View::Bytes(bytes) => {
                let stored = self.data(bytes);
                Cell::bytes(stored).unwrap_or(Cell::NULL)
            }
            View::List(items) => {
                let first = self.next_cell;
                self.next_cell += items.len();
                for (offset, item) in items.iter().enumerate() {
                    self.put(item, first + offset);
                }
                // SAFETY: the items were written just above, and they are next to
                // each other in the block.
                let children = unsafe { self.cells(first, items.len()) };
                Cell::list(children).unwrap_or(Cell::NULL)
            }
        };
        // SAFETY: `slot` is a cell of the block that nothing else writes.
        unsafe { ptr::write(self.base.cast::<Cell<'static>>().add(slot), cell) };
    }

    /// Copies bytes into the data part of the block and returns the copy.
    fn data(&mut self, bytes: &[u8]) -> &'static [u8] {
        let at = self.next_data;
        self.next_data += bytes.len();
        // SAFETY: `count` made room for all data after the cells, so the copy and
        // the slice are inside the block. The block lives as long as the answer.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(at), bytes.len());
            slice::from_raw_parts(self.base.add(at), bytes.len())
        }
    }

    /// # Safety
    /// The `len` cells from `first` are written.
    unsafe fn cells(&self, first: usize, len: usize) -> &'static [Cell<'static>] {
        // SAFETY: promised by the caller; the cells are in the block.
        unsafe { slice::from_raw_parts(self.base.cast::<Cell<'static>>().add(first), len) }
    }
}
