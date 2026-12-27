//! The only thread that writes. A slow terminal blocks it and nothing else:
//! what does not fit in the queue is dropped and counted.

use std::io::{self, Write};
use std::panic;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread;
use std::time::Duration;

/// The other screen, without a cursor; and back.
const ENTER: &str = "\x1b[?1049h\x1b[?25l\x1b[2J";
const LEAVE: &str = "\x1b[0m\x1b[?25h\x1b[?1049l";

/// How long the end waits for a terminal that does not read.
const LAST_WAIT: Duration = Duration::from_secs(1);

pub(crate) struct Writer {
    queue: Option<SyncSender<String>>,
    done: Receiver<()>,
}

/// Why a text was not written.
#[derive(Debug)]
pub(crate) enum NotSent {
    Dropped,
    /// Nobody reads any more.
    Gone,
}

impl Writer {
    /// `full`: draws on the other screen and puts the terminal back at the end,
    /// also after a panic. `room`: texts that may wait.
    pub(crate) fn start(full: bool, room: usize) -> Self {
        let (queue, texts) = sync_channel::<String>(room);
        let (finished, done) = sync_channel(1);
        if full {
            // Before the message of the panic, or it is lost with the screen.
            let usual = panic::take_hook();
            panic::set_hook(Box::new(move |info| {
                let _ = io::stderr().write_all(LEAVE.as_bytes());
                usual(info);
            }));
        }
        thread::spawn(move || {
            write_all(full, &texts);
            let _ = finished.send(());
        });
        Self {
            queue: Some(queue),
            done,
        }
    }

    pub(crate) fn send(&self, text: String) -> Result<(), NotSent> {
        match self.queue.as_ref().map(|queue| queue.try_send(text)) {
            Some(Ok(())) => Ok(()),
            Some(Err(TrySendError::Full(_))) => Err(NotSent::Dropped),
            _ => Err(NotSent::Gone),
        }
    }
}

fn write_all(full: bool, texts: &Receiver<String>) {
    let mut out = io::stdout();
    let mut put = |text: &str| out.write_all(text.as_bytes()).and_then(|()| out.flush()).is_ok();
    if full && !put(ENTER) {
        return;
    }
    while let Ok(text) = texts.recv() {
        if !put(&text) {
            break;
        }
    }
    if full {
        put(LEAVE);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.queue = None;
        let _ = self.done.recv_timeout(LAST_WAIT);
    }
}

/// One screen as one text: from the top, each line cleared, then the rest.
pub(crate) fn frame(lines: &[String]) -> String {
    let mut text = String::from("\x1b[H");
    for (at, line) in lines.iter().enumerate() {
        if at > 0 {
            text.push_str("\r\n");
        }
        text.push_str(line);
        text.push_str("\x1b[K");
    }
    text.push_str("\x1b[J");
    text
}
