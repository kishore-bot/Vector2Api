//! `grpc.health.v1.Health/Check`. `Watch` is not offered; the protocol lets a
//! server answer UNIMPLEMENTED to it.

use crate::wire::{GrpcStatus, frame, unframe};

pub(crate) const CHECK: &str = "/grpc.health.v1.Health/Check";

/// The answer to a check: SERVING for the app ("") and for each of its services.
pub(crate) fn check(framed: &[u8], limit: usize, serves: impl Fn(&str) -> bool) -> Result<Vec<u8>, GrpcStatus> {
    let message = unframe(framed, limit)?;
    // HealthCheckRequest { string service = 1; }
    let name = match message {
        [] => "",
        [0x0a, length, name @ ..] if usize::from(*length) == name.len() && *length < 128 => {
            std::str::from_utf8(name).map_err(|_| GrpcStatus::InvalidArgument)?
        }
        _ => return Err(GrpcStatus::InvalidArgument),
    };
    if !name.is_empty() && !serves(name) {
        return Err(GrpcStatus::NotFound);
    }
    // HealthCheckResponse { status = SERVING }
    Ok(frame(&[0x08, 0x01]))
}
