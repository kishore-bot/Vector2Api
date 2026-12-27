//! What gRPC says in headers, frames and trailers.

use std::time::Duration;

/// Bytes before a message: a flag and the length.
pub(crate) const PREFIX: usize = 5;

/// The headers that the engine passes to the service, with lowercase names.
pub(crate) const HEADERS: [&str; 4] = ["content-type", "te", "grpc-encoding", "grpc-timeout"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrpcStatus {
    Ok,
    InvalidArgument,
    DeadlineExceeded,
    NotFound,
    PermissionDenied,
    ResourceExhausted,
    Aborted,
    Unimplemented,
    Internal,
    Unavailable,
    Unauthenticated,
}

impl GrpcStatus {
    pub(crate) fn from_http(code: i64) -> Self {
        match code {
            200..=299 => Self::Ok,
            400 | 422 => Self::InvalidArgument,
            401 => Self::Unauthenticated,
            402 | 403 => Self::PermissionDenied,
            404 => Self::NotFound,
            405 | 415 | 501 => Self::Unimplemented,
            408 | 504 => Self::DeadlineExceeded,
            409 | 412 => Self::Aborted,
            413 | 429 | 431 => Self::ResourceExhausted,
            502 | 503 => Self::Unavailable,
            _ => Self::Internal,
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Ok => "0",
            Self::InvalidArgument => "3",
            Self::DeadlineExceeded => "4",
            Self::NotFound => "5",
            Self::PermissionDenied => "7",
            Self::ResourceExhausted => "8",
            Self::Aborted => "10",
            Self::Unimplemented => "12",
            Self::Internal => "13",
            Self::Unavailable => "14",
            Self::Unauthenticated => "16",
        }
    }

    /// The class only: nothing of the inside goes to the client.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Ok => "",
            Self::InvalidArgument => "invalid argument",
            Self::DeadlineExceeded => "deadline exceeded",
            Self::NotFound => "not found",
            Self::PermissionDenied => "permission denied",
            Self::ResourceExhausted => "resource exhausted",
            Self::Aborted => "aborted",
            Self::Unimplemented => "unimplemented",
            Self::Internal => "internal",
            Self::Unavailable => "unavailable",
            Self::Unauthenticated => "unauthenticated",
        }
    }
}

/// The one value of a header. `Err` when it was sent twice.
fn one<'h>(headers: &[(&str, &'h str)], name: &str) -> Result<Option<&'h str>, GrpcStatus> {
    let mut values = headers.iter().filter(|(header, _)| *header == name).map(|(_, value)| *value);
    let first = values.next();
    match values.next() {
        None => Ok(first),
        Some(_) => Err(GrpcStatus::InvalidArgument),
    }
}

/// Checks the head of a call. Gives the time the client allows.
pub(crate) fn request(method: &str, query: &str, headers: &[(&str, &str)]) -> Result<Option<Duration>, GrpcStatus> {
    if method != "POST" || !query.is_empty() || one(headers, "te")?.is_some_and(|value| value != "trailers") {
        return Err(GrpcStatus::InvalidArgument);
    }
    let media = one(headers, "content-type")?.map(|value| value.split(';').next().unwrap_or_default().trim());
    if !matches!(media, Some("application/grpc" | "application/grpc+proto")) {
        return Err(GrpcStatus::Unimplemented);
    }
    if one(headers, "grpc-encoding")?.is_some_and(|value| value != "identity") {
        return Err(GrpcStatus::Unimplemented);
    }
    one(headers, "grpc-timeout")?.map(timeout).transpose()
}

fn timeout(value: &str) -> Result<Duration, GrpcStatus> {
    let bad = GrpcStatus::InvalidArgument;
    let (digits, unit) = value.split_at_checked(value.len().saturating_sub(1)).ok_or(bad)?;
    if digits.is_empty() || digits.len() > 8 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(bad);
    }
    let time: u64 = digits.parse().map_err(|_| bad)?;
    if time == 0 {
        return Err(bad);
    }
    Ok(match unit {
        "H" => Duration::from_secs(time * 3600),
        "M" => Duration::from_secs(time * 60),
        "S" => Duration::from_secs(time),
        "m" => Duration::from_millis(time),
        "u" => Duration::from_micros(time),
        "n" => Duration::from_nanos(time),
        _ => return Err(bad),
    })
}

/// The one message of a request: not compressed, and nothing after it.
pub(crate) fn unframe(framed: &[u8], limit: usize) -> Result<&[u8], GrpcStatus> {
    let [flag, a, b, c, d, rest @ ..] = framed else {
        return Err(GrpcStatus::InvalidArgument);
    };
    match flag {
        0 => {}
        1 => return Err(GrpcStatus::Unimplemented),
        _ => return Err(GrpcStatus::InvalidArgument),
    }
    let size = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
    if size > limit {
        return Err(GrpcStatus::ResourceExhausted);
    }
    if rest.len() != size {
        return Err(GrpcStatus::InvalidArgument);
    }
    Ok(rest)
}

pub(crate) fn frame(message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PREFIX + message.len());
    out.push(0);
    out.extend_from_slice(&u32::try_from(message.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(message);
    out
}
