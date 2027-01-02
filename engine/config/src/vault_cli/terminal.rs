//! Reads a secret without echo from the terminal, or all of it from a pipe.
//!
//! The echo is turned off with the operating system's own call, so no crate is
//! needed. The old setting comes back when the guard is dropped.

use std::io::{self, IsTerminal, Read, Write};

/// Reads one value. On a terminal it asks with `prompt` and turns the echo
/// off. From a pipe it reads all of stdin, so the value must not contain a
/// line break; a final line break is removed, as in 1.0.0.
pub fn read_value(prompt: &str) -> io::Result<String> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        let mut text = String::new();
        stdin.lock().read_to_string(&mut text)?;
        return Ok(strip_break(text));
    }
    eprint!("{prompt}");
    io::stderr().flush()?;
    let quiet = os::Quiet::on()?;
    let read = os::read(&mut stdin.lock());
    // The echo is back before the next message, so the line break is seen.
    drop(quiet);
    eprintln!();
    Ok(strip_break(read?))
}

/// Removes one line break at the end: `\n`, or `\r\n` from Windows.
fn strip_break(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
    }
    if text.ends_with('\r') {
        text.pop();
    }
    text
}

#[cfg(unix)]
mod os {
    use std::io::{self, Read};
    use std::os::fd::AsFd;

    use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};

    /// Turns the echo of stdin off until it is dropped.
    pub struct Quiet {
        saved: Termios,
    }

    impl Quiet {
        pub fn on() -> io::Result<Self> {
            let stdin = io::stdin();
            let saved = tcgetattr(stdin.as_fd())?;
            let mut quiet = saved.clone();
            // Keys come one by one, also Ctrl+C: Python would only take note of
            // the signal, and the command would seem to hang.
            quiet
                .local_modes
                .remove(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG);
            tcsetattr(stdin.as_fd(), OptionalActions::Now, &quiet)?;
            Ok(Self { saved })
        }
    }

    /// Reads the keys of one line. Backspace and Ctrl+U work as in a shell.
    pub fn read(input: &mut impl Read) -> io::Result<String> {
        let mut line = Vec::new();
        let mut key = [0];
        while input.read(&mut key)? == 1 {
            match key[0] {
                b'\n' | b'\r' => return text(line),
                3 => return Err(io::Error::other("stopped with Ctrl+C")),
                4 if line.is_empty() => break,
                // Ctrl+D in the middle of a line is no part of the secret.
                4 => {}
                8 | 127 => {
                    // One character may be several bytes.
                    while line.pop().is_some_and(|byte| byte & 0xC0 == 0x80) {}
                }
                21 => line.clear(),
                byte => line.push(byte),
            }
        }
        Err(io::Error::other("no value was given"))
    }

    fn text(line: Vec<u8>) -> io::Result<String> {
        String::from_utf8(line).map_err(|_| io::Error::other("the value is not UTF-8"))
    }

    impl Drop for Quiet {
        fn drop(&mut self) {
            // Nothing can be done here if this fails, so the error is left out.
            let _ = tcsetattr(io::stdin().as_fd(), OptionalActions::Now, &self.saved);
        }
    }
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use std::io::{self, BufRead};

    pub fn read(input: &mut impl BufRead) -> io::Result<String> {
        let mut line = String::new();
        input.read_line(&mut line)?;
        Ok(line)
    }

    /// `GetStdHandle` takes this value for the input of the console.
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    /// The console mode bit that shows typed characters.
    const ENABLE_ECHO_INPUT: u32 = 0x0004;

    // The console functions of the Windows system library, which Rust links anyway.
    unsafe extern "system" {
        fn GetStdHandle(kind: u32) -> *mut c_void;
        fn GetConsoleMode(handle: *mut c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: *mut c_void, mode: u32) -> i32;
    }

    /// Turns the echo of the console input off until it is dropped.
    pub struct Quiet {
        handle: *mut c_void,
        saved: u32,
    }

    impl Quiet {
        pub fn on() -> io::Result<Self> {
            // SAFETY: the handle is only read here and passed back to the console calls.
            let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
            let mut saved = 0;
            // SAFETY: `saved` is a valid place for the mode of this handle.
            if unsafe { GetConsoleMode(handle, &mut saved) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the mode is the old one without the echo bit.
            if unsafe { SetConsoleMode(handle, saved & !ENABLE_ECHO_INPUT) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { handle, saved })
        }
    }

    impl Drop for Quiet {
        fn drop(&mut self) {
            // SAFETY: the handle and the old mode were read by `on`.
            unsafe { SetConsoleMode(self.handle, self.saved) };
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod os {
    use std::io::{self, BufRead};

    pub fn read(_: &mut impl BufRead) -> io::Result<String> {
        Ok(String::new())
    }

    /// Other systems have no echo switch here, so a secret is refused.
    pub struct Quiet;

    impl Quiet {
        pub fn on() -> io::Result<Self> {
            let text = "typing a secret needs a terminal with no echo. Pipe the value into the command";
            Err(io::Error::new(io::ErrorKind::Unsupported, text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::strip_break;

    #[cfg(unix)]
    #[test]
    fn a_key_that_ends_the_input_is_no_part_of_the_secret() {
        let read = |keys: &[u8]| super::os::read(&mut { keys });
        assert_eq!(read(b"se\x04cret\n").expect("a line"), "secret");
        assert!(read(b"\x04").is_err());
    }

    #[test]
    fn one_line_break_is_removed() {
        assert_eq!(strip_break("abc\n".into()), "abc");
        assert_eq!(strip_break("abc\r\n".into()), "abc");
        assert_eq!(strip_break("abc\n\n".into()), "abc\n");
        assert_eq!(strip_break("abc".into()), "abc");
        assert_eq!(strip_break(String::new()), "");
    }
}
