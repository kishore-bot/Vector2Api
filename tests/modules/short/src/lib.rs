//! Fixture `short`: its table is only the head, so it is shorter than the table of
//! the contract. The engine must refuse it before it reads any other field.

use std::mem::size_of;
use std::ptr;

use v2_abi::{Head, Module, VERSION};

/// The head of a table, and nothing else.
#[repr(C)]
pub struct Short {
    head: Head,
}

static TABLE: Short = Short { head: Head { version: VERSION, size: size_of::<Head>() as u32 } };

#[unsafe(no_mangle)]
pub extern "C" fn v2_module() -> *const Module {
    ptr::from_ref(&TABLE).cast()
}
