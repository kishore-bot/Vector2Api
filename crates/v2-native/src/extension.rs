//! Loads one trusted extension and copies its synchronous outputs.

use std::ffi::c_void;
use std::fmt;
use std::path::Path;

use libloading::Library;
use vector2_sdk::{self as sdk, Extension, Run, Status};

const MAX_INPUT: usize = 1024 * 1024;
const MAX_OUTPUT: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub enum ExtensionError {
    Library,
    Symbol,
    Abi,
    InvalidInput,
    Failed,
    Output,
}

impl fmt::Display for ExtensionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Library => "Could not load the trusted native library.",
            Self::Symbol => "Export v2_extension_entry from the trusted library.",
            Self::Abi => "Build the extension with the current Vector2API ABI.",
            Self::InvalidInput => "Use an extension input of at most 1 MiB.",
            Self::Failed => "The native extension did not complete.",
            Self::Output => "The native extension exceeded its output budget.",
        })
    }
}

impl std::error::Error for ExtensionError {}

/// One loaded extension. The library stays loaded for the function pointer.
pub struct NativeExtension {
    _library: Library,
    run: Run,
}

impl NativeExtension {
    /// Load and validate a trusted descriptor.
    ///
    /// # Safety
    /// The library can run arbitrary code on load, call and unload. Only load
    /// an approved file that follows the ABI and does not retain callbacks.
    pub unsafe fn load(path: &Path) -> Result<Self, ExtensionError> {
        // SAFETY: the caller explicitly trusts the mapped code.
        let library = unsafe { Library::new(path) }.map_err(|_| ExtensionError::Library)?;
        // SAFETY: the trusted library publishes this exact named C function.
        let entry = unsafe {
            library.get::<unsafe extern "C" fn() -> *const Extension>(b"v2_extension_entry\0")
        }
        .map_err(|_| ExtensionError::Symbol)?;
        // SAFETY: the entry point returns a live descriptor or null.
        let descriptor = unsafe { entry() };
        if descriptor.is_null() || !descriptor.is_aligned() {
            return Err(ExtensionError::Abi);
        }
        // SAFETY: every supported descriptor has the version and size prefix.
        let (version, size) = unsafe {
            (
                (*descriptor.cast::<u32>()),
                *descriptor.cast::<u32>().add(1),
            )
        };
        if version != sdk::ABI_VERSION || (size as usize) < size_of::<Extension>() {
            return Err(ExtensionError::Abi);
        }
        // SAFETY: the version and declared size match the descriptor layout.
        let run = unsafe { (*descriptor).run }.ok_or(ExtensionError::Abi)?;
        Ok(Self {
            _library: library,
            run,
        })
    }

    /// Run a transformation synchronously and return a host-owned copy.
    pub fn call(&self, input: &[u8]) -> Result<Vec<u8>, ExtensionError> {
        if input.len() > MAX_INPUT {
            return Err(ExtensionError::InvalidInput);
        }
        let mut output = Buffer::default();
        // SAFETY: the callback and spans stay live until the trusted function returns.
        let status = unsafe {
            (self.run)(
                input.as_ptr(),
                input.len(),
                (&raw mut output).cast(),
                Some(copy_reply),
            )
        };
        if output.exceeded || status == sdk::OUTPUT_LIMIT {
            return Err(ExtensionError::Output);
        }
        if status != sdk::OK {
            return Err(ExtensionError::Failed);
        }
        Ok(output.bytes)
    }
}

#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    exceeded: bool,
}

unsafe extern "C" fn copy_reply(user: *mut c_void, data: *const u8, len: usize) -> Status {
    if user.is_null() || (data.is_null() && len > 0) {
        return sdk::NULL_ARGUMENT;
    }
    if len == 0 {
        return sdk::OK;
    }
    // SAFETY: user points to the host-owned Buffer passed for this call.
    let output = unsafe { &mut *user.cast::<Buffer>() };
    if len > MAX_OUTPUT.saturating_sub(output.bytes.len()) || output.bytes.try_reserve(len).is_err()
    {
        output.exceeded = true;
        return sdk::OUTPUT_LIMIT;
    }
    // SAFETY: the trusted extension lends len bytes valid during the callback.
    let bytes = unsafe { core::slice::from_raw_parts(data, len) };
    output.bytes.extend_from_slice(bytes);
    sdk::OK
}
