//! Events of the file system, to wake the watcher at once. They only wake it:
//! the scan decides what changed.

use std::path::Path;

pub use system::Notify;

#[cfg(target_os = "linux")]
mod system {
    use std::mem::MaybeUninit;
    use std::os::fd::OwnedFd;
    use std::path::Path;

    use rustix::fs::inotify::{self, CreateFlags, Reader, ReadFlags, WatchFlags};
    use rustix::io::Errno;
    use tokio::io::Interest;
    use tokio::io::unix::AsyncFd;

    /// The file systems that tell about every change. Anything else, such as a
    /// Windows folder in WSL (9p) or a network folder, is polled.
    const LOCAL: [u64; 8] = [
        0xEF53,      // ext2, ext3, ext4
        0x9123_683E, // btrfs
        0x5846_5342, // xfs
        0x0102_1994, // tmpfs
        0x794C_7630, // overlayfs
        0xF2F5_2010, // f2fs
        0x2FC1_2FC1, // zfs
        0xCA45_1A4E, // bcachefs
    ];

    const NO_ROOM: &str = "too many folders for file events (fs.inotify.max_user_watches): \
                           looking at the files now and then instead";

    pub struct Notify {
        events: AsyncFd<OwnedFd>,
    }

    impl Notify {
        /// None when the folder is polled. Call inside the runtime.
        pub fn open(folder: &Path) -> Option<Self> {
            let kind = rustix::fs::statfs(folder).ok()?.f_type;
            if !LOCAL.contains(&(kind as u64 & 0xFFFF_FFFF)) {
                return None;
            }
            let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).ok()?;
            // SAFETY: an `OwnedFd` gives the same open descriptor until it is
            // dropped, and the `AsyncFd` owns it.
            let events = unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) };
            Some(Self { events: events.ok()? })
        }

        /// Watches one folder; again is no harm. False: there is no room for
        /// more, so the caller has to poll, and one line has said so.
        pub fn watch(&self, folder: &Path) -> bool {
            let flags = WatchFlags::CLOSE_WRITE
                | WatchFlags::MOVED_FROM
                | WatchFlags::MOVED_TO
                | WatchFlags::CREATE
                | WatchFlags::DELETE
                | WatchFlags::ATTRIB
                | WatchFlags::DELETE_SELF;
            match inotify::add_watch(self.events.get_ref(), folder, flags) {
                Err(Errno::NOSPC | Errno::NOMEM) => {
                    println!("{NO_ROOM}");
                    false
                }
                // The folder can be gone already: the scan sees that.
                _ => true,
            }
        }

        /// Ends when a file that is watched, or a folder, may have changed.
        pub async fn woken(&self) {
            loop {
                let Ok(mut ready) = self.events.readable().await else {
                    return std::future::pending().await;
                };
                let found = self.drain();
                ready.clear_ready();
                if found {
                    return;
                }
            }
        }

        /// Takes the events that wait. True when one of them matters.
        pub fn drain(&self) -> bool {
            let mut room = [MaybeUninit::<u8>::uninit(); 4096];
            let mut reader = Reader::new(self.events.get_ref(), &mut room);
            let mut found = false;
            while let Ok(event) = reader.next() {
                let folder = ReadFlags::ISDIR | ReadFlags::QUEUE_OVERFLOW | ReadFlags::DELETE_SELF;
                found |= event.events().intersects(folder)
                    || event.file_name().is_some_and(|name| {
                        let name = name.to_bytes();
                        name.ends_with(b".py") || name.ends_with(b".toml")
                    });
            }
            found
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    use std::path::Path;

    /// No events here yet: every folder is polled.
    pub struct Notify;

    impl Notify {
        pub fn open(_: &Path) -> Option<Self> {
            None
        }

        pub fn watch(&self, _: &Path) -> bool {
            true
        }

        pub async fn woken(&self) {
            std::future::pending::<()>().await;
        }

        pub fn drain(&self) -> bool {
            false
        }
    }
}

/// Opens the events of a folder, when its file system has them.
pub fn open(folder: &Path) -> Option<Notify> {
    Notify::open(folder)
}
