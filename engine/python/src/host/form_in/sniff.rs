//! What a file is, told by its first bytes. What the client says is not asked.

/// The types that `Types(..)` may name.
pub(crate) const SNIFFED: [&str; 11] = [
    "image/png", "image/jpeg", "image/gif", "image/webp", "application/pdf", "application/zip", "application/gzip",
    "video/mp4", "video/webm", "audio/wav", "audio/ogg",
];

/// The bytes that are enough to tell.
pub(super) const ENOUGH: usize = 12;

/// Pictures and sound in the container of MP4: the brand says so.
const NOT_VIDEO: [&[u8]; 11] = [
    b"heic", b"heix", b"hevc", b"heim", b"heis", b"mif1", b"msf1", b"avif", b"avis", b"M4A ", b"M4B ",
];

pub(super) fn sniff(start: &[u8]) -> Option<&'static str> {
    let at = |from: usize, mark: &[u8]| start.get(from..from + mark.len()) == Some(mark);
    let found = if at(0, b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if at(0, b"\xff\xd8\xff") {
        "image/jpeg"
    } else if at(0, b"GIF87a") || at(0, b"GIF89a") {
        "image/gif"
    } else if at(0, b"RIFF") && at(8, b"WEBP") {
        "image/webp"
    } else if at(0, b"%PDF-") {
        "application/pdf"
    } else if at(0, b"PK\x03\x04") || at(0, b"PK\x05\x06") {
        "application/zip"
    } else if at(0, b"\x1f\x8b\x08") {
        "application/gzip"
    } else if at(4, b"ftyp") && !start.get(8..12).is_some_and(|brand| NOT_VIDEO.contains(&brand)) {
        "video/mp4"
    } else if at(0, b"\x1a\x45\xdf\xa3") {
        "video/webm"
    } else if at(0, b"RIFF") && at(8, b"WAVE") {
        "audio/wav"
    } else if at(0, b"OggS") {
        "audio/ogg"
    } else {
        return None;
    };
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zip_is_not_a_png_whatever_it_is_called() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n\0\0\0\0"), Some("image/png"));
        assert_eq!(sniff(b"PK\x03\x04rest of it"), Some("application/zip"));
        for none in [&b""[..], b"\x89PNG", b"<svg></svg>", b"RIFF1234AVI "] {
            assert_eq!(sniff(none), None, "{none:?}");
        }
    }

    #[test]
    fn a_picture_or_sound_in_the_mp4_container_is_no_video() {
        for brand in ["isom", "mp42", "avc1", "3gp4"] {
            assert_eq!(sniff(format!("\0\0\0 ftyp{brand}").as_bytes()), Some("video/mp4"), "{brand}");
        }
        for brand in ["heic", "mif1", "avif", "M4A "] {
            assert_eq!(sniff(format!("\0\0\0 ftyp{brand}").as_bytes()), None, "{brand}");
        }
    }
}
