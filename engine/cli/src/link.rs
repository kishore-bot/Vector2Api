//! The link between `vector2 dev` and the app it starts: one TCP connection on
//! 127.0.0.1, opened with a random token, so no other program can take it.
//!
//! The child says `loaded`, then `ready URL`. The parent says `go [PORT]` and
//! `stop`. The first `stop` drains the requests, the second cuts them off. When
//! the parent's end closes, the child stops by itself.

use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ring::rand::{SecureRandom, SystemRandom};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as AsyncReader, Lines};
use tokio::net::{TcpListener, TcpStream as AsyncStream};

/// The environment variable that holds `port:token` for the child.
pub const VARIABLE: &str = "VECTOR_DEV_LINK";
const TOKEN_BYTES: usize = 32;
/// How long a child may take to say its token. The app is imported after it.
const HELLO_WAIT: Duration = Duration::from_secs(30);
const LINE_WAIT: Duration = Duration::from_secs(5);

/// Parent side: a listener and the value the child must send back.
pub struct Listen {
    listener: TcpListener,
    token: String,
}

impl Listen {
    pub async fn bind() -> io::Result<Self> {
        let mut bytes = [0u8; TOKEN_BYTES];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| io::Error::other("the system gave no random bytes"))?;
        Ok(Self {
            listener: TcpListener::bind("127.0.0.1:0").await?,
            token: hex(&bytes),
        })
    }

    /// What the child gets in `VARIABLE`.
    pub fn variable(&self) -> io::Result<String> {
        Ok(format!(
            "{}:{}",
            self.listener.local_addr()?.port(),
            self.token
        ))
    }

    /// The first connection that says the token. Other connections are closed.
    /// None when no right connection comes in time.
    pub async fn accept(&self) -> Option<Peer> {
        let wanted = async {
            loop {
                let (stream, _) = self.listener.accept().await.ok()?;
                let mut lines = AsyncReader::new(stream).lines();
                let said = tokio::time::timeout(LINE_WAIT, lines.next_line()).await;
                if let Ok(Ok(Some(line))) = said
                    && line.trim() == self.token
                {
                    return Some(Peer { lines });
                }
            }
        };
        tokio::time::timeout(HELLO_WAIT, wanted)
            .await
            .ok()
            .flatten()
    }
}

/// Parent side of an open link.
pub struct Peer {
    lines: Lines<AsyncReader<AsyncStream>>,
}

impl Peer {
    /// The text after `word` when the next line starts with it. None at the end
    /// of the link, or on another line.
    pub async fn says(&mut self, word: &str) -> Option<String> {
        let line = self.lines.next_line().await.ok()??;
        let mut parts = line.split_whitespace();
        if parts.next()? != word {
            return None;
        }
        Some(parts.next().unwrap_or_default().to_string())
    }

    /// Sends one line. A closed link is not an error here: the child has died.
    pub async fn tell(&mut self, line: &str) {
        let stream = self.lines.get_mut().get_mut();
        let _ = stream.write_all(format!("{line}\n").as_bytes()).await;
    }
}

/// Child side: the line reader, which stays with the thread that watches for `stop`.
pub struct Reader(BufReader<TcpStream>);

/// Child side: the writer, shared by the thread of the server.
pub struct Writer(TcpStream);

impl Reader {
    /// The next line without its end, or None at the end of the link.
    pub fn line(&mut self) -> Option<String> {
        let mut line = String::new();
        match self.0.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end().to_string()),
        }
    }
}

impl Writer {
    pub fn say(&mut self, line: &str) -> io::Result<()> {
        self.0.write_all(format!("{line}\n").as_bytes())
    }
}

/// Child side: connects with the value of `VARIABLE`, and says the token.
pub fn connect_child(value: &str) -> io::Result<(Reader, Writer)> {
    let bad = || io::Error::other(format!("{VARIABLE} is not port:token"));
    let (port, token) = value.split_once(':').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.write_all(format!("{token}\n").as_bytes())?;
    let reader = BufReader::new(stream.try_clone()?);
    Ok((Reader(reader), Writer(stream)))
}

/// Waits for `go [PORT]`. Gives the port to serve on, or None when the parent
/// asked to stop (or went away) before the server should start.
pub fn wait_go(reader: &mut Reader) -> Option<Option<u16>> {
    loop {
        let line = reader.line()?;
        let mut words = line.split_whitespace();
        match words.next() {
            Some("go") => return Some(words.next().and_then(|port| port.parse().ok())),
            Some("stop") => return None,
            _ => {}
        }
    }
}

/// Reads the rest of the link on a thread. Each `stop` and the end of the link
/// calls `on_stop` once.
pub fn watch_stops(mut reader: Reader, mut on_stop: impl FnMut() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name("vector-dev-link".into())
        .spawn(move || {
            while let Some(line) = reader.line() {
                if line.trim() == "stop" {
                    on_stop();
                }
            }
            on_stop();
        });
}

/// Stop requests from the parent. A request that comes before the server exists
/// is kept, and sent to the server when it is attached.
pub struct Gate<T> {
    state: Mutex<(Option<T>, u32)>,
}

impl<T> Default for Gate<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new((None, 0)),
        }
    }
}

impl<T> Gate<T> {
    fn lock(&self) -> MutexGuard<'_, (Option<T>, u32)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Calls `stop` for the server, or counts the request until there is one.
    pub fn request(&self, stop: impl Fn(&T)) {
        let mut state = self.lock();
        match &state.0 {
            Some(server) => stop(server),
            None => state.1 += 1,
        }
    }

    /// Gives the server to the gate and sends the requests that came before.
    pub fn attach(&self, server: T, stop: impl Fn(&T)) {
        let mut state = self.lock();
        for _ in 0..state.1 {
            stop(&server);
        }
        *state = (Some(server), 0);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::{Gate, hex};
    use std::cell::Cell;

    #[test]
    fn hex_is_two_digits_per_byte() {
        assert_eq!(hex(&[0, 15, 255]), "000fff");
    }

    #[test]
    fn requests_before_the_server_are_sent_once_it_is_attached() {
        let gate: Gate<u8> = Gate::default();
        let sent = Cell::new(0);
        gate.request(|_| sent.set(sent.get() + 1));
        gate.request(|_| sent.set(sent.get() + 1));
        assert_eq!(sent.get(), 0);
        gate.attach(7, |_| sent.set(sent.get() + 1));
        assert_eq!(sent.get(), 2);
        gate.request(|_| sent.set(sent.get() + 1));
        assert_eq!(sent.get(), 3);
    }
}
