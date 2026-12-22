//! Rust side of the Vector2API native kernels (see native/include/vector2.h).
//!
//! The C23 and C++26 functions are called through the stable ABI. Every call
//! returns a status, so nothing crosses the boundary as an exception or panic.

pub mod extension;

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Overflow,
    NullArgument,
    Unknown(i32),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Overflow => write!(f, "size arithmetic overflows usize"),
            Error::NullArgument => write!(f, "native kernel got a null argument"),
            Error::Unknown(code) => write!(f, "native kernel returned status {code}"),
        }
    }
}

impl std::error::Error for Error {}

const V2_OK: i32 = 0;
const V2_OVERFLOW: i32 = 1;
const V2_NULL_ARGUMENT: i32 = 2;

fn check(status: i32) -> Result<(), Error> {
    match status {
        V2_OK => Ok(()),
        V2_OVERFLOW => Err(Error::Overflow),
        V2_NULL_ARGUMENT => Err(Error::NullArgument),
        other => Err(Error::Unknown(other)),
    }
}

unsafe extern "C" {
    fn v2_abi_version() -> u32;
    fn v2_checked_bytes(count: usize, elem_size: usize, out: *mut usize) -> i32;
    fn v2_json_first_escape(data: *const u8, len: usize, out: *mut usize) -> i32;
}

/// ABI (major, minor) reported by the linked C kernels.
pub fn abi_version() -> (u16, u16) {
    // SAFETY: the function takes no arguments and has no side effects.
    let raw = unsafe { v2_abi_version() };
    ((raw >> 16) as u16, (raw & 0xffff) as u16)
}

/// `count * elem_size` computed by the C23 kernel with `ckd_mul`.
pub fn checked_bytes(count: usize, elem_size: usize) -> Result<usize, Error> {
    let mut out = 0usize;
    // SAFETY: `out` is a valid, writable usize for the duration of the call.
    check(unsafe { v2_checked_bytes(count, elem_size, &mut out) })?;
    Ok(out)
}

/// Index of the first byte that needs JSON escaping, from the C++26 kernel.
/// Returns `data.len()` when nothing needs escaping.
pub fn json_first_escape(data: &[u8]) -> Result<usize, Error> {
    let mut out = 0usize;
    // SAFETY: a slice's pointer is valid for `len` bytes, or null with len 0,
    // which the kernel accepts. `out` is valid and writable.
    check(unsafe { v2_json_first_escape(data.as_ptr(), data.len(), &mut out) })?;
    Ok(out)
}

/// Pure Rust version of `json_first_escape`, kept as the reference and fallback.
pub fn json_first_escape_fallback(data: &[u8]) -> usize {
    data.iter()
        .position(|&b| b < 0x20 || b == b'"' || b == b'\\')
        .unwrap_or(data.len())
}
