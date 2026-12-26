//! A fake relay on 127.0.0.1. It answers like a relay and records what it was sent.
//! Each mode is one way a session can go wrong.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Accepts everything.
    Accept,
    /// Refuses every recipient with 550.
    RejectAll,
    /// Refuses the second recipient only.
    RejectSecond,
    /// Closes the connection after the first line of the data, before the end line.
    DropBeforeEnd,
    /// Closes the connection after the end line, without a reply.
    DropAfterEnd,
    /// Offers STARTTLS and sends an extra reply in the same packet as the 220.
    SmuggleAfterStarttls,
}

#[derive(Default, Debug)]
pub(crate) struct Seen {
    /// The command lines, without CRLF. Data lines are not in here.
    pub(crate) commands: Vec<String>,
    /// The data as the relay got it, dot-stuffing included.
    pub(crate) data: Vec<u8>,
}

/// Starts the fake relay. It serves one connection. Returns the port and the task
/// that gives back what it saw.
pub(crate) async fn serve(mode: Mode) -> (u16, tokio::task::JoinHandle<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let port = listener.local_addr().expect("the address").port();
    let task = tokio::spawn(async move {
        let mut seen = Seen::default();
        let Ok((socket, _)) = listener.accept().await else {
            return seen;
        };
        let mut reader = BufReader::new(socket);
        if reader
            .get_mut()
            .write_all(b"220 fake relay ready\r\n")
            .await
            .is_err()
        {
            return seen;
        }
        let mut recipients = 0usize;
        loop {
            let Some(line) = next_line(&mut reader).await else {
                return seen;
            };
            seen.commands.push(line.clone());
            let verb = line.split(' ').next().unwrap_or("").to_ascii_uppercase();
            let answer: &[u8] = match verb.as_str() {
                "EHLO" if mode == Mode::SmuggleAfterStarttls => {
                    b"250-fake\r\n250-STARTTLS\r\n250 AUTH PLAIN\r\n"
                }
                "EHLO" => b"250-fake\r\n250 AUTH PLAIN LOGIN\r\n",
                "MAIL" => b"250 sender ok\r\n",
                "RCPT" => {
                    recipients += 1;
                    let refuse =
                        mode == Mode::RejectAll || (mode == Mode::RejectSecond && recipients == 2);
                    if refuse {
                        b"550 no such user\r\n"
                    } else {
                        b"250 recipient ok\r\n"
                    }
                }
                "DATA" => {
                    if write(&mut reader, b"354 go on\r\n").await.is_err() {
                        return seen;
                    }
                    if read_data(&mut reader, &mut seen.data, mode).await.is_err() {
                        return seen;
                    }
                    if mode == Mode::DropAfterEnd {
                        return seen;
                    }
                    b"250 queued\r\n"
                }
                "STARTTLS" if mode == Mode::SmuggleAfterStarttls => {
                    let _ = write(&mut reader, b"220 go ahead\r\n250 injected\r\n").await;
                    return seen;
                }
                "QUIT" => {
                    let _ = write(&mut reader, b"221 bye\r\n").await;
                    return seen;
                }
                _ => b"500 unknown command\r\n",
            };
            if write(&mut reader, answer).await.is_err() {
                return seen;
            }
        }
    });
    (port, task)
}

/// Reads the data lines up to the end line. `DropBeforeEnd` stops after one line.
async fn read_data(
    reader: &mut BufReader<tokio::net::TcpStream>,
    out: &mut Vec<u8>,
    mode: Mode,
) -> Result<(), ()> {
    loop {
        let mut line = Vec::new();
        let read =
            tokio::time::timeout(Duration::from_secs(5), reader.read_until(b'\n', &mut line))
                .await
                .map_err(|_| ())?
                .map_err(|_| ())?;
        if read == 0 {
            return Err(());
        }
        if line == b".\r\n" {
            return Ok(());
        }
        out.extend_from_slice(&line);
        if mode == Mode::DropBeforeEnd {
            return Err(());
        }
    }
}

async fn next_line(reader: &mut BufReader<tokio::net::TcpStream>) -> Option<String> {
    let mut line = String::new();
    let read = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .ok()?
        .ok()?;
    if read == 0 {
        return None;
    }
    Some(line.trim_end_matches(['\r', '\n']).to_owned())
}

async fn write(reader: &mut BufReader<tokio::net::TcpStream>, bytes: &[u8]) -> std::io::Result<()> {
    reader.get_mut().write_all(bytes).await
}
