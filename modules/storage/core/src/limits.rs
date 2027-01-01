//! Every limit of storage in one place. Each one is there so that a client cannot
//! make the server hold more than a fixed amount of memory, disk or open files.

use std::time::UNIX_EPOCH;

/// The size of one read from disk or a provider, in bytes.
pub const CHUNK: usize = 64 * 1024;
/// The size of one part of a cloud upload, in bytes. S3 needs at least 5 MiB for every part but the last.
pub const PART: usize = 8 * 1024 * 1024;
/// Largest file size an entry may set, in bytes. It is also why a cloud upload never
/// runs out of parts: 10 GiB are 1,280 parts of 8 MiB, and S3 takes 10,000, Azure 50,000.
pub const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024 * 1024;
/// Default largest file size, in bytes.
pub const DEFAULT_MAX_SIZE: u64 = 50 * 1024 * 1024;
/// Memory for the part buffers of one cloud module, unless `upload_memory` says other.
pub const DEFAULT_UPLOAD_MEMORY: u64 = 256 * 1024 * 1024;
/// The smallest `upload_memory`: two parts, so that one upload can always go on.
pub const MIN_UPLOAD_MEMORY: u64 = 2 * PART as u64;
/// The largest `upload_memory`.
pub const MAX_UPLOAD_MEMORY: u64 = 4 * 1024 * 1024 * 1024;
/// How often idle and left-over uploads are cleaned, in seconds.
pub const SWEEP_SECONDS: u64 = 30;
/// How long a stop waits for open uploads to be cancelled, in seconds.
pub const STOP_SECONDS: u64 = 3;
/// Longest time a read link or share link may live, in seconds.
pub const MAX_LINK_SECONDS: u64 = 7 * 24 * 3600;
/// Default time a link lives, in seconds.
pub const DEFAULT_LINK_SECONDS: u64 = 3600;
/// An upload nobody writes to for this long is thrown away, in seconds.
pub const UPLOAD_IDLE_SECONDS: u64 = 60;
/// Open uploads, in total and per tenant.
pub const MAX_UPLOADS: usize = 256;
pub const MAX_UPLOADS_PER_TENANT: usize = 8;
/// How often an upload is aborted at a provider that does not do it.
pub const MAX_ABORTS: u32 = 5;
/// Open reads, in total and per tenant. The engine closes one nobody asks for.
pub const MAX_STREAMS: usize = 512;
pub const MAX_STREAMS_PER_TENANT: usize = 16;
/// Reads through links of one tenant, counted apart from its own reads. A link
/// needs no login, so whoever holds one must not take every seat.
pub const MAX_LINK_STREAMS_PER_TENANT: usize = 128;
/// Files that one listing returns at most.
pub const MAX_LIST: usize = 10_000;
/// Files of one tenant that `storage.used/1` counts at most.
pub const MAX_COUNTED: usize = 1_000_000;
/// Disk or provider jobs that run at once, per entry.
pub const JOBS: usize = 16;
/// The longest link text that is read.
pub const MAX_LINK_BYTES: usize = 2048;

/// The current time in whole seconds since 1970, for links and expiry.
pub fn now_secs() -> u64 {
    v2_sdk::test::now().duration_since(UNIX_EPOCH).map_or(0, |age| age.as_secs())
}
