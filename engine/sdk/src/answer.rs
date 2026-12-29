//! Answers made from owned parts. Each answer frees its own memory, once.

use std::ffi::c_void;
use std::ptr;

use v2_abi::{Answer, OK, shape};

use crate::arena::Arena;

/// An answer with no value and the given status.
pub(crate) fn empty(status: u32) -> Answer {
    // SAFETY: no pointer is set, so there is nothing to free. The free function
    // does nothing.
    unsafe { Answer::from_parts(status, shape::NOTHING, ptr::null(), 0, ptr::null_mut(), free_nothing) }
}

/// Bytes that the answer takes over. No copy is made.
pub(crate) fn bytes(value: Vec<u8>) -> Answer {
    let boxed = Box::new(value);
    let data = boxed.as_ptr().cast::<c_void>();
    let len = boxed.len();
    let owner = Box::into_raw(boxed).cast::<c_void>();
    // SAFETY: `data` is the buffer of the vector that `owner` holds. `free_bytes`
    // drops the vector once, and nothing else changes it.
    unsafe { Answer::from_parts(OK, shape::BYTES, data, len, owner, free_bytes) }
}

/// Bytes that live for the whole program. Nothing is copied or freed.
pub(crate) fn static_bytes(value: &'static [u8]) -> Answer {
    // SAFETY: the bytes live for the whole program, and there is no owner.
    unsafe {
        Answer::from_parts(OK, shape::BYTES, value.as_ptr().cast(), value.len(), ptr::null_mut(), free_nothing)
    }
}

/// A value in one block. See [`Arena`].
pub(crate) fn value(status: u32, arena: Arena) -> Answer {
    arena.into_answer(status)
}

/// Frees the block of an [`Arena`]. Called by the engine, once.
pub(crate) unsafe extern "C" fn free_block(owner: *mut c_void) {
    // SAFETY: `Arena::into_answer` made the owner with `Box::into_raw`.
    drop(unsafe { Box::from_raw(owner.cast::<Arena>()) });
}

unsafe extern "C" fn free_bytes(owner: *mut c_void) {
    // SAFETY: `bytes` made the owner with `Box::into_raw` on a `Vec<u8>`.
    drop(unsafe { Box::from_raw(owner.cast::<Vec<u8>>()) });
}

unsafe extern "C" fn free_nothing(_owner: *mut c_void) {}
