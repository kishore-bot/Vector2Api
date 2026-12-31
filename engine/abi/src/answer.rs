//! The answer of a call, and who frees what it points at.

use std::ffi::c_void;
use std::ptr;

use crate::{Cell, OK, Value, bytes, shape};

/// The owned result of a call.
///
/// `shape` says what the pointer is, so safe code cannot change it:
///
/// ```compile_fail
/// let mut answer = v2_abi::Answer::EMPTY;
/// answer.shape = 1;
/// ```
#[repr(C)]
#[derive(Debug)]
pub struct Answer {
    pub status: u32,
    shape: u32,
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

    /// Where `shape` stands in the layout, for the check against the C header.
    #[doc(hidden)]
    pub const SHAPE_AT: usize = std::mem::offset_of!(Self, shape);

    /// What the pointer of this answer is: one of [`shape`].
    #[must_use]
    pub const fn shape(&self) -> u32 {
        self.shape
    }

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
