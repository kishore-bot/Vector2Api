//! The three codings. The output does not depend on the time.

use std::io::Write;

use brotli::enc::BrotliEncoderParams;
use flate2::write::GzEncoder;
use v2_sdk::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coding {
    Gzip,
    Br,
    Zstd,
}

impl Coding {
    pub(crate) fn named(name: &str) -> Result<Self, Error> {
        match name {
            "gzip" => Ok(Self::Gzip),
            "br" => Ok(Self::Br),
            "zstd" => Ok(Self::Zstd),
            _ => {
                let message = format!("there is no coding '{name}'. Use gzip, br or zstd");
                Err(Error::refused("unknown_coding", message))
            }
        }
    }
}

/// A level outside the range of the coding is brought into it.
pub(crate) fn encode(coding: Coding, level: i64, body: &[u8]) -> Result<Vec<u8>, Error> {
    let failed = |_| Error::failed("encode", "the body could not be compressed");
    // Text often shrinks to a quarter; the vector grows when it does not.
    let room = body.len() / 4 + 64;
    match coding {
        Coding::Gzip => {
            let level = flate2::Compression::new(level.clamp(1, 9) as u32);
            let mut out = GzEncoder::new(Vec::with_capacity(room), level);
            out.write_all(body).map_err(failed)?;
            out.finish().map_err(failed)
        }
        Coding::Br => {
            let params = BrotliEncoderParams {
                quality: level.clamp(0, 11) as i32,
                lgwin: 22,
                size_hint: body.len(),
                ..Default::default()
            };
            let mut out = Vec::with_capacity(room);
            brotli::BrotliCompress(&mut &body[..], &mut out, &params).map_err(failed)?;
            Ok(out)
        }
        // A browser reads windows of at most 8 MiB, which levels up to 19 keep.
        Coding::Zstd => zstd::bulk::compress(body, level.clamp(1, 19) as i32).map_err(failed),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn decode(coding: Coding, packed: &[u8], length: usize) -> Vec<u8> {
        let mut out = Vec::new();
        match coding {
            Coding::Gzip => {
                flate2::read::GzDecoder::new(packed).read_to_end(&mut out).unwrap();
            }
            Coding::Br => brotli::BrotliDecompress(&mut &packed[..], &mut out).unwrap(),
            Coding::Zstd => out = zstd::bulk::decompress(packed, length).unwrap(),
        }
        out
    }

    #[test]
    fn every_coding_gives_the_body_back_and_the_same_bytes_again() {
        let body = b"hello ".repeat(20_000);
        for coding in [Coding::Gzip, Coding::Br, Coding::Zstd] {
            let packed = encode(coding, 4, &body).unwrap();
            assert!(packed.len() < body.len() / 10, "{coding:?}");
            assert_eq!(packed, encode(coding, 4, &body).unwrap(), "{coding:?}");
            assert_eq!(decode(coding, &packed, body.len()), body, "{coding:?}");
        }
    }

    #[test]
    fn a_level_out_of_range_is_brought_into_it_and_names_are_checked() {
        for coding in [Coding::Gzip, Coding::Br, Coding::Zstd] {
            assert!(encode(coding, -5, b"a").is_ok());
            assert!(encode(coding, 100, b"a").is_ok());
        }
        assert!(Coding::named("deflate").is_err());
        assert_eq!(Coding::named("br").unwrap(), Coding::Br);
    }
}
