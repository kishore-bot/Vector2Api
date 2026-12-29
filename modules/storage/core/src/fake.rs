//! A small fake server for tests: it answers each request with the next reply of a
//! script and keeps what it was asked. It listens on 127.0.0.1 only.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// One scripted answer.
pub struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    pub fn new(status: u16) -> Self {
        Self { status, headers: Vec::new(), body: String::new() }
    }

    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    #[must_use]
    pub fn body(mut self, body: &str) -> Self {
        body.clone_into(&mut self.body);
        self
    }
}

/// One request as it came. `head` is the request line and the headers, names in lower case.
#[derive(Clone)]
pub struct Seen {
    pub head: String,
    pub body: Vec<u8>,
}

type Shared<T> = Arc<Mutex<T>>;

pub struct Server {
    /// `http://127.0.0.1:PORT`
    pub url: String,
    script: Shared<VecDeque<Reply>>,
    seen: Shared<Vec<Seen>>,
}

impl Server {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        let script: Shared<VecDeque<Reply>> = Arc::default();
        let seen: Shared<Vec<Seen>> = Arc::default();
        let (replies, asked) = (Arc::clone(&script), Arc::clone(&seen));
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, Arc::clone(&replies), Arc::clone(&asked)));
            }
        });
        Self { url, script, seen }
    }

    /// Adds the next answers. A request without one gets status 500.
    pub fn answer(&self, replies: impl IntoIterator<Item = Reply>) {
        self.script.lock().unwrap_or_else(PoisonError::into_inner).extend(replies);
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

async fn serve(mut socket: TcpStream, script: Shared<VecDeque<Reply>>, seen: Shared<Vec<Seen>>) {
    let mut data: Vec<u8> = Vec::new();
    let mut piece = [0u8; 4096];
    loop {
        let end = loop {
            if let Some(at) = data.windows(4).position(|four| four == b"\r\n\r\n") {
                break at + 4;
            }
            match socket.read(&mut piece).await {
                Ok(0) | Err(_) => return,
                Ok(read) => data.extend_from_slice(&piece[..read]),
            }
        };
        let text = String::from_utf8_lossy(&data[..end]).into_owned();
        let mut lines = text.lines();
        let mut head = lines.next().unwrap_or_default().to_owned();
        let mut length = 0usize;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                let name = name.to_ascii_lowercase();
                if name == "content-length" {
                    length = value.trim().parse().unwrap_or(0);
                }
                head.push('\n');
                head.push_str(&format!("{name}: {}", value.trim()));
            }
        }
        data.drain(..end);
        while data.len() < length {
            match socket.read(&mut piece).await {
                Ok(0) | Err(_) => return,
                Ok(read) => data.extend_from_slice(&piece[..read]),
            }
        }
        let body: Vec<u8> = data.drain(..length).collect();
        seen.lock().unwrap_or_else(PoisonError::into_inner).push(Seen { head, body });
        let next = script.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
        let reply = next.unwrap_or_else(|| Reply::new(500));
        let mut out = format!("HTTP/1.1 {} X\r\n", reply.status);
        for (name, value) in &reply.headers {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        if !reply.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-length")) {
            out.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
        }
        out.push_str("\r\n");
        out.push_str(&reply.body);
        if socket.write_all(out.as_bytes()).await.is_err() {
            return;
        }
    }
}
