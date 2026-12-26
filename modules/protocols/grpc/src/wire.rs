//! What gRPC says in headers and trailers.

use std::time::Duration;

use http::header::{CONTENT_TYPE, TE};
use http::request::Parts;
use http::{HeaderMap, HeaderValue, Method, StatusCode, Version};

fn one<'h>(headers: &'h HeaderMap, name: &str) -> Result<Option<&'h HeaderValue>, GrpcStatus> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(GrpcStatus::InvalidArgument);
    }
    Ok(first)
}

fn media_type(value: &HeaderValue) -> Option<&str> {
    let text = value.to_str().ok()?;
    Some(text.split_once(';').map_or(text, |(head, _)| head).trim())
}

pub(crate) fn is_grpc(headers: &HeaderMap) -> bool {
    headers
        .get_all(CONTENT_TYPE)
        .iter()
        .filter_map(media_type)
        .any(|mime| mime == "application/grpc" || mime.starts_with("application/grpc+"))
}

pub(crate) fn validate_request(request: &Parts) -> Result<(), GrpcStatus> {
    if request.version != Version::HTTP_2
        || request.method != Method::POST
        || request.uri.query().is_some()
        || one(&request.headers, TE.as_str())?.is_some_and(|value| value != "trailers")
    {
        return Err(GrpcStatus::InvalidArgument);
    }
    match one(&request.headers, CONTENT_TYPE.as_str())?.and_then(media_type) {
        Some("application/grpc" | "application/grpc+proto") => {}
        _ => return Err(GrpcStatus::Unimplemented),
    }
    if one(&request.headers, "grpc-encoding")?.is_some_and(|value| value != "identity") {
        return Err(GrpcStatus::Unimplemented);
    }
    Ok(())
}

pub(crate) fn request_timeout(headers: &HeaderMap) -> Result<Option<Duration>, GrpcStatus> {
    let Some(header) = one(headers, "grpc-timeout")? else {
        return Ok(None);
    };
    let (unit, digits) = header
        .as_bytes()
        .split_last()
        .ok_or(GrpcStatus::InvalidArgument)?;
    if digits.is_empty() || digits.len() > 8 || !digits.iter().all(u8::is_ascii_digit) {
        return Err(GrpcStatus::InvalidArgument);
    }
    let time = digits
        .iter()
        .fold(0u64, |total, digit| total * 10 + u64::from(*digit - b'0'));
    if time == 0 {
        return Err(GrpcStatus::InvalidArgument);
    }
    let timeout = match unit {
        b'H' => Duration::from_secs(time * 3600),
        b'M' => Duration::from_secs(time * 60),
        b'S' => Duration::from_secs(time),
        b'm' => Duration::from_millis(time),
        b'u' => Duration::from_micros(time),
        b'n' => Duration::from_nanos(time),
        _ => return Err(GrpcStatus::InvalidArgument),
    };
    Ok(Some(timeout))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrpcStatus {
    Ok,
    Cancelled,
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
    pub(crate) fn from_http(code: StatusCode) -> Self {
        match code {
            ok if ok.is_success() => Self::Ok,
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => Self::InvalidArgument,
            StatusCode::UNAUTHORIZED => Self::Unauthenticated,
            StatusCode::FORBIDDEN => Self::PermissionDenied,
            StatusCode::NOT_FOUND => Self::NotFound,
            StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::UNSUPPORTED_MEDIA_TYPE
            | StatusCode::NOT_IMPLEMENTED => Self::Unimplemented,
            StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => Self::DeadlineExceeded,
            StatusCode::CONFLICT => Self::Aborted,
            StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE
            | StatusCode::TOO_MANY_REQUESTS => Self::ResourceExhausted,
            StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE => Self::Unavailable,
            _ => Self::Internal,
        }
    }

    pub(crate) fn metadata(self) -> HeaderMap {
        let code = match self {
            Self::Ok => "0",
            Self::Cancelled => "1",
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
        };
        let mut headers = HeaderMap::with_capacity(1);
        headers.insert("grpc-status", HeaderValue::from_static(code));
        headers
    }
}

#[cfg(test)]
mod tests {
    use http::Request;

    use super::*;

    #[test]
    fn metadata_validates_transport_media_and_one_bounded_timeout() {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/vector2.Orders/Save")
            .version(Version::HTTP_2)
            .header(CONTENT_TYPE, "application/grpc+proto")
            .header(TE, "trailers")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        assert!(is_grpc(&request.headers));
        assert_eq!(validate_request(&request), Ok(()));
        assert_eq!(request_timeout(&request.headers), Ok(None));
        for (raw, timeout) in [
            ("1H", Some(Duration::from_secs(3600))),
            ("02M", Some(Duration::from_secs(120))),
            ("3S", Some(Duration::from_secs(3))),
            ("4m", Some(Duration::from_millis(4))),
            ("5u", Some(Duration::from_micros(5))),
            ("99999999n", Some(Duration::from_nanos(99_999_999))),
            ("999999999n", None),
            ("0S", None),
            ("-1S", None),
            ("1s", None),
        ] {
            request
                .headers
                .insert("grpc-timeout", HeaderValue::from_static(raw));
            assert_eq!(
                request_timeout(&request.headers),
                timeout
                    .map(|v| Ok(Some(v)))
                    .unwrap_or(Err(GrpcStatus::InvalidArgument))
            );
        }
        request
            .headers
            .append("grpc-timeout", HeaderValue::from_static("1S"));
        assert_eq!(
            request_timeout(&request.headers),
            Err(GrpcStatus::InvalidArgument)
        );
        request.version = Version::HTTP_11;
        assert_eq!(validate_request(&request), Err(GrpcStatus::InvalidArgument));
        assert_eq!(
            GrpcStatus::from_http(StatusCode::FORBIDDEN).metadata()["grpc-status"],
            "7"
        );
    }
}
