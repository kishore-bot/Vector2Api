//! Files on this machine, under the project folder (`[storage] path`).
//!
//! Every step goes through a directory handle and `O_NOFOLLOW`, so a symbolic
//! link planted in the tree cannot send a read or a write outside it, even if it
//! is swapped in while a request runs. Uploads are written to a hidden temporary
//! file in the same folder and renamed at `end`; an upload that is cut short
//! removes its temporary file. On Windows `dirs_windows.rs` does the same steps;
//! there `A.txt` and `a.txt` are one file, as everywhere on that system.
//!
//! Nothing is synced to the disk (no `fsync`), as in 1.0.0. A crash of the app
//! loses nothing that was stored. After a power failure, on the usual Linux file
//! systems with their defaults (ext4), a replaced file is the whole new one or the
//! old one, and the newest files may be missing. A file stored for the first time
//! just before the failure may, on some file systems, be empty.

mod backend;
#[cfg(unix)]
mod dirs;
#[cfg(windows)]
#[path = "dirs_windows.rs"]
mod dirs;
mod list;
mod reader;
mod upload;

#[cfg(test)]
mod tests;

pub use backend::LocalBackend;

// The module: `local`, serving the entries of `kind = "local"`.
v2_storage::export_storage!(LocalModule, LocalBackend);
