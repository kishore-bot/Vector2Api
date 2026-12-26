//! Checks a vector of the model and writes it as pgvector reads it.

use std::fmt::Write as _;

use v2_sdk::Error;

use crate::errors::invalid;

const MAX_COMPONENT: f64 = 1e18;

/// The bytes of `ai.embed/1` (little-endian f32) as a unit vector in the text of
/// pgvector. Unit vectors keep the arithmetic of the norm in range.
pub(crate) fn text(bytes: &[u8], dimensions: usize) -> Result<String, Error> {
    if bytes.len() != dimensions * 4 {
        return Err(invalid("The embedder returned a vector with the wrong dimensions."));
    }
    let values: Vec<f64> =
        bytes.as_chunks::<4>().0.iter().map(|four| f64::from(f32::from_le_bytes(*four))).collect();
    if values.iter().any(|value| !value.is_finite() || value.abs() > MAX_COMPONENT) {
        return Err(invalid("The embedder returned an invalid vector coordinate."));
    }
    let norm = values.iter().map(|value| value * value).sum::<f64>().sqrt();
    if norm == 0.0 {
        return Err(invalid("The embedder returned a zero-magnitude vector."));
    }
    let mut out = String::with_capacity(dimensions * 12 + 2);
    out.push('[');
    for (at, value) in values.iter().enumerate() {
        if at > 0 {
            out.push(',');
        }
        // Writing to a text cannot fail.
        let _ = write!(out, "{}", (value / norm) as f32);
    }
    out.push(']');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|value| value.to_le_bytes()).collect()
    }

    #[test]
    fn a_good_vector_becomes_a_unit_vector() {
        assert_eq!(text(&bytes(&[3.0, 4.0]), 2).unwrap(), "[0.6,0.8]");
    }

    #[test]
    fn a_wrong_size_zero_nan_and_huge_are_refused() {
        for wrong in [&[1.0][..], &[0.0, 0.0], &[f32::NAN, 1.0], &[f32::INFINITY, 1.0], &[1e19, 1.0], &[1.0, 2.0, 3.0]] {
            assert!(text(&bytes(wrong), 2).is_err(), "{wrong:?}");
        }
        assert!(text(&[0; 7], 2).is_err());
    }
}
