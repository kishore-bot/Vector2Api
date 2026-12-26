//! How the tests install the fixture modules of `tests/modules`, and wait for a
//! future without tokio. The fixtures are built as cdylibs into the target folder.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread;

/// The folder the fixtures were built into.
fn built() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"),
        PathBuf::from,
    );
    target.join("debug")
}

#[cfg(target_os = "windows")]
fn library_name(name: &str) -> String {
    format!("v2_fixture_{name}.dll")
}
#[cfg(target_os = "macos")]
fn library_name(name: &str) -> String {
    format!("libv2_fixture_{name}.dylib")
}
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn library_name(name: &str) -> String {
    format!("libv2_fixture_{name}.so")
}

/// Installs fixture `name` into `root/name/` with a manifest. The library is copied
/// under the name `module.so` (or `.dll`, `.dylib`), as the installer does.
pub fn install(root: &Path, name: &str, manifest: &str) {
    let folder = root.join(name);
    fs::create_dir_all(&folder).expect("folder");
    fs::write(folder.join("module.toml"), manifest).expect("manifest");
    let from = built().join(library_name(name));
    fs::copy(&from, folder.join(v2_loader::LIBRARY)).expect("the fixture is built");
}

pub fn manifest(name: &str) -> String {
    format!("[module]\nname = \"{name}\"\nabout = \"fixture\"\nstate = \"trial\"\n")
}

/// Runs a future to its end on this thread.
pub fn block_on<F: Future>(future: F) -> F::Output {
    struct Parker(thread::Thread);
    impl Wake for Parker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Parker(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        thread::park();
    }
}
