//! The nesting depth of a JSON text, checked before it is parsed. A parser does
//! not count the depth of a value that it keeps as raw text, so this does.

/// False when arrays and objects nest more than `limit` deep. Text inside strings
/// does not count. A text that is not JSON passes; the parser refuses it.
pub(crate) fn within(body: &[u8], limit: usize) -> bool {
    let mut depth = 0usize;
    let mut in_text = false;
    let mut escaped = false;
    for &byte in body {
        if in_text {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_text = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_text = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > limit {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}
