//! The errors of storage. Codes are the ones the engine knows (`E_NOT_FOUND`,
//! `E_FORBIDDEN`, ...). A message says what to change. It never shows a key, a
//! signature, a link or a path on disk: those stay in the log at most.

use v2_sdk::Error;

/// The client sent something wrong: a path, a size, a time.
pub fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

/// A file is bigger than the limit of `[storage] max_size`.
pub fn too_large(max: u64) -> Error {
    Error::refused("E_TOO_LARGE", format!("the file is bigger than {max} bytes"))
}

/// There is no file at the path.
pub fn no_file() -> Error {
    Error::refused("E_NOT_FOUND", "there is no such file")
}

/// There is no upload or stream with this number for this caller.
pub fn no_handle() -> Error {
    Error::refused("E_NOT_FOUND", "there is no such upload or stream for this caller")
}

/// The caller may not do this: no tenant, or a missing permission.
pub fn forbidden(message: impl Into<String>) -> Error {
    Error::refused("E_FORBIDDEN", message)
}

/// Too many uploads or streams are open; they wait for others to end.
pub fn busy() -> Error {
    Error::refused("E_UNAVAILABLE", "too many uploads or streams are open, try again later")
}

/// The part buffers of the module are full: many uploads run at once.
pub fn no_memory() -> Error {
    Error::refused("E_UNAVAILABLE", "the memory for uploads is full, try again later or raise [storage] upload_memory")
}

/// Every connection that may go to the provider is in use.
pub fn provider_busy() -> Error {
    Error::refused("E_UNAVAILABLE", "too many requests to the storage provider at once, try again later")
}

/// Something went wrong on the disk or at the provider. The log has the detail.
pub fn failed(message: impl Into<String>) -> Error {
    Error::failed("E_STORAGE", message)
}

/// A write may or may not have been done: the connection broke after it was sent.
/// Nobody knows the state, so the caller must check before it retries.
pub fn uncertain() -> Error {
    Error::refused("E_UNCERTAIN", "the provider may or may not have done the change, check before you retry")
}

/// A setting in vector.toml is wrong. The message says what to change.
pub fn settings(message: impl Into<String>) -> Error {
    Error::refused("bad_settings", message)
}
