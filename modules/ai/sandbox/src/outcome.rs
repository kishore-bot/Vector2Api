//! What a run is asked to do and how it ended.

/// The most bytes of the Python text.
pub(crate) const MOST_CODE: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct Limits {
    /// Wall clock; the CPU time is limited to the same.
    pub(crate) seconds: u64,
    pub(crate) memory_mb: u64,
    /// The most bytes of stdout, and of stderr.
    pub(crate) output: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// The exit code; minus the number of the signal that ended the process.
    pub(crate) code: i64,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) timed_out: bool,
    /// A stream passed its limit, and the process was killed.
    pub(crate) truncated: bool,
}
