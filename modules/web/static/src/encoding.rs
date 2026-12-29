//! Which packed files a client takes, from `Accept-Encoding`.

/// The packed files that may lie beside a file: the coding and the end of the name,
/// the smallest first.
const PACKED: [(&str, &str); 3] = [("br", ".br"), ("zstd", ".zst"), ("gzip", ".gz")];

/// The codings that the header takes, in the order to try them. A weight of 0 is
/// a refusal.
pub(crate) fn taken(header: Option<&str>) -> impl Iterator<Item = (&'static str, &'static str)> {
    let header = header.unwrap_or("");
    let mut ok = [false; PACKED.len()];
    for item in header.split(',') {
        let mut parts = item.split(';');
        let coding = parts.next().unwrap_or("").trim();
        let refused = parts.any(|part| {
            let weight = part.trim().strip_prefix("q=").and_then(|weight| weight.trim().parse::<f32>().ok());
            weight.is_some_and(|weight| weight <= 0.0)
        });
        if let Some(at) = PACKED.iter().position(|(name, _)| coding.eq_ignore_ascii_case(name)) {
            ok[at] = !refused;
        }
    }
    PACKED.into_iter().zip(ok).filter_map(|(packed, ok)| ok.then_some(packed))
}
