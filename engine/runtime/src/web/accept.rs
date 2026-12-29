//! `Accept-Encoding`: which coding the client takes, with its q values.

use http::HeaderMap;
use http::header::ACCEPT_ENCODING;

/// A coding the engine can ask a module for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    Zstd,
    Br,
    Gzip,
}

impl Coding {
    pub fn name(self) -> &'static str {
        match self {
            Self::Zstd => "zstd",
            Self::Br => "br",
            Self::Gzip => "gzip",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Zstd, Self::Br, Self::Gzip]
            .into_iter()
            .find(|coding| coding.name() == name)
    }
}

/// What a client takes, among the codings that the app offers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Accepted {
    pub coding: Option<Coding>,
    /// `identity;q=0`, or `*;q=0` without `identity`: it does not want the body as it is.
    pub identity_refused: bool,
}

/// The offered coding with the highest quality. A tie goes to the one offered
/// first. `q=0` refuses a coding, and `*` covers the ones not named.
pub(crate) fn negotiate(headers: &HeaderMap, offered: &[Coding]) -> Accepted {
    // Thousandths, as three decimals are the most that q has.
    let mut named = [None::<u16>; 3];
    let (mut any, mut identity) = (None::<u16>, None::<u16>);
    let lines = headers.get_all(ACCEPT_ENCODING).iter();
    for item in lines
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(','))
    {
        let mut pieces = item.split(';');
        let name = pieces.next().unwrap_or_default().trim();
        if name.is_empty() {
            continue;
        }
        let quality = pieces.fold(1000, |quality, piece| match piece.split_once('=') {
            Some((key, value)) if key.trim().eq_ignore_ascii_case("q") => thousandths(value),
            _ => quality,
        });
        let slot = if name == "*" {
            &mut any
        } else if name.eq_ignore_ascii_case("identity") {
            &mut identity
        } else if let Some(at) = offered
            .iter()
            .position(|coding| name.eq_ignore_ascii_case(coding.name()))
        {
            &mut named[at]
        } else {
            continue;
        };
        *slot = Some(slot.unwrap_or(0).max(quality));
    }
    let mut best = (None, 0);
    for (coding, quality) in offered.iter().zip(named) {
        let quality = quality.or(any).unwrap_or(0);
        if quality > best.1 {
            best = (Some(*coding), quality);
        }
    }
    Accepted {
        coding: best.0,
        identity_refused: identity.or(any) == Some(0),
    }
}

/// A q value from 0 to 1. Anything else counts as 0, as in 1.0.0.
fn thousandths(value: &str) -> u16 {
    match value.trim().parse::<f32>() {
        Ok(q) if (0.0..=1.0).contains(&q) => (q * 1000.0).round() as u16,
        _ => 0,
    }
}
