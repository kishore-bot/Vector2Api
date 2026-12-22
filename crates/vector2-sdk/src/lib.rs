//! Trusted, synchronous native extension ABI for Vector2API.

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Compatible extension ABI version (major in the high 16 bits).
pub const ABI_VERSION: u32 = 1 << 16;

/// The extension's return code.
pub type Status = i32;
pub const OK: Status = 0;
pub const NULL_ARGUMENT: Status = 2;
pub const EXTENSION_FAILED: Status = 3;
pub const OUTPUT_LIMIT: Status = 4;

/// Copies one output span into storage owned by the host.
pub type Emit = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> Status;
/// Runs a synchronous extension with a callback valid until the call returns.
pub type Run = unsafe extern "C" fn(*const u8, usize, *mut c_void, Option<Emit>) -> Status;

/// Descriptor returned by the exported ABI entry point.
#[repr(C)]
pub struct Extension {
    pub abi_version: u32,
    pub size: u32,
    pub run: Option<Run>,
}

impl Extension {
    /// Describe a callback compiled for this ABI.
    pub const fn new(run: Run) -> Self {
        Self {
            abi_version: ABI_VERSION,
            size: size_of::<Self>() as u32,
            run: Some(run),
        }
    }
}

/// A handle to the host's output buffer for one call.
pub struct Output<'a> {
    user: *mut c_void,
    emit: Emit,
    scope: core::marker::PhantomData<&'a mut ()>,
}

impl Output<'_> {
    /// Copy bytes before returning to the host.
    pub fn write(&mut self, data: &[u8]) -> Status {
        // SAFETY: the host callback and user pointer are valid for this call.
        unsafe { (self.emit)(self.user, data.as_ptr(), data.len()) }
    }
}

/// Invoke trusted Rust code and convert panics into a status.
///
/// # Safety
/// `data` must describe readable input for this call, except a zero-length
/// span may be null. `emit` and `user` must be a valid host callback pair.
pub unsafe fn invoke(
    data: *const u8,
    len: usize,
    user: *mut c_void,
    emit: Option<Emit>,
    f: impl FnOnce(&[u8], &mut Output<'_>) -> Status,
) -> Status {
    let Some(emit) = emit else {
        return NULL_ARGUMENT;
    };
    if (data.is_null() && len > 0) || len > isize::MAX as usize {
        return NULL_ARGUMENT;
    }
    let input = if len == 0 {
        &[]
    } else {
        // SAFETY: the caller guarantees a valid bounded input span.
        unsafe { core::slice::from_raw_parts(data, len) }
    };
    let mut output = Output {
        user,
        emit,
        scope: core::marker::PhantomData,
    };
    catch_unwind(AssertUnwindSafe(|| f(input, &mut output))).unwrap_or(EXTENSION_FAILED)
}

/// Export one trusted transformation using the current ABI.
#[macro_export]
macro_rules! export_extension {
    ($handler:path) => {
        unsafe extern "C" fn __vector2_run(
            data: *const u8,
            len: usize,
            user: *mut core::ffi::c_void,
            emit: Option<$crate::Emit>,
        ) -> $crate::Status {
            // SAFETY: the host owns input and the callback for this call only.
            unsafe { $crate::invoke(data, len, user, emit, $handler) }
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn v2_extension_entry() -> *const $crate::Extension {
            static DESCRIPTOR: $crate::Extension = $crate::Extension::new(__vector2_run);
            &DESCRIPTOR
        }
    };
}
