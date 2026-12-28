//! What this process uses: memory in RAM and time of the processor. `None` where
//! the system is not asked. The limit `max_memory` and Pulse read these.

/// Memory of this process in RAM, in bytes.
#[must_use]
pub fn memory_bytes() -> Option<u64> {
    system::memory_bytes()
}

/// Processor time that all threads of this process used since it started, in
/// nanoseconds. It only grows; a reader makes a share of it from two values.
#[must_use]
pub fn cpu_ns() -> Option<u64> {
    system::cpu_ns()
}

#[cfg(unix)]
mod system {
    use rustix::time::{ClockId, clock_gettime};

    /// Only Linux says it in this file.
    pub(super) fn memory_bytes() -> Option<u64> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?;
        let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kib.checked_mul(1024)
    }

    pub(super) fn cpu_ns() -> Option<u64> {
        let time = clock_gettime(ClockId::ProcessCPUTime);
        let seconds = u64::try_from(time.tv_sec).ok()?;
        let nanos = u64::try_from(time.tv_nsec).ok()?;
        seconds.checked_mul(1_000_000_000)?.checked_add(nanos)
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;
    use std::mem::size_of;

    /// `PROCESS_MEMORY_COUNTERS` of `psapi.h`.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        peak_paged_pool: usize,
        paged_pool: usize,
        peak_non_paged_pool: usize,
        non_paged_pool: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }

    /// `FILETIME`: a time in steps of 100 nanoseconds, in two halves.
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    impl FileTime {
        fn steps(self) -> u64 {
            (u64::from(self.high) << 32) | u64::from(self.low)
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// A handle that means this process. It is not closed.
        safe fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, size: u32) -> i32;
        fn GetProcessTimes(
            process: *mut c_void,
            created: *mut FileTime,
            ended: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    pub(super) fn memory_bytes() -> Option<u64> {
        let mut counters = Counters::default();
        let size = u32::try_from(size_of::<Counters>()).ok()?;
        counters.size = size;
        // SAFETY: the system writes at most `size` bytes, which is the whole of `counters`.
        let done = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, size) };
        (done != 0).then_some(counters.working_set as u64)
    }

    pub(super) fn cpu_ns() -> Option<u64> {
        let (mut created, mut ended) = (FileTime::default(), FileTime::default());
        let (mut kernel, mut user) = (FileTime::default(), FileTime::default());
        // SAFETY: four places of the size the system writes, all of this frame.
        let done = unsafe {
            GetProcessTimes(GetCurrentProcess(), &raw mut created, &raw mut ended, &raw mut kernel, &raw mut user)
        };
        (done != 0).then(|| kernel.steps().saturating_add(user.steps()).saturating_mul(100))
    }
}

#[cfg(not(any(unix, windows)))]
mod system {
    pub(super) fn memory_bytes() -> Option<u64> {
        None
    }

    pub(super) fn cpu_ns() -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{cpu_ns, memory_bytes};

    #[test]
    #[cfg(any(target_os = "linux", windows))]
    fn memory_is_said_and_grows_with_what_is_held() {
        let before = memory_bytes().expect("memory");
        assert!(before > 1 << 20, "{before}");
        // Every page is written, so it is in RAM.
        let held = vec![7_u8; 64 << 20];
        let after = memory_bytes().expect("memory");
        assert!(!std::hint::black_box(&held).is_empty() && after > before + (32 << 20), "{before} {after}");
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn processor_time_only_grows() {
        let before = cpu_ns().expect("time");
        let began = std::time::Instant::now();
        let mut sum = 0_u64;
        // Windows counts in steps of about 16 ms, so work until the value moved.
        while cpu_ns().expect("time") <= before {
            sum = std::hint::black_box(sum.wrapping_add(1));
            assert!(began.elapsed().as_secs() < 20, "the time never moved");
        }
    }
}
