//! Where the lines of modules go. The app sets the sink once; until then they go
//! to standard error.

use std::sync::OnceLock;

/// Gets the level (`v2_abi::level`) and one line of text.
pub type Sink = fn(u32, &str);

static SINK: OnceLock<Sink> = OnceLock::new();

/// Sets the sink. The first call wins; later calls change nothing.
pub fn set_sink(sink: Sink) {
    let _ = SINK.set(sink);
}

/// Writes one line to the log of the app, or to standard error before a sink is set.
pub fn write(level: u32, line: &str) {
    match SINK.get() {
        Some(sink) => sink(level, line),
        None => eprintln!("{line}"),
    }
}
