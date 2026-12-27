//! From the rest of a matched path to the name of a file. The engine has decoded
//! it and refused `..`, `/` written `%2F` and `\\`.

/// The longest path of a file below its folder, in bytes.
const MOST: usize = 1024;

/// Whether the file of this name may be served: no name with a dot in front.
pub(crate) fn servable(rest: &str) -> bool {
    rest.len() <= MOST && rest.split('/').all(part_ok)
}

/// Not empty, no dot in front (so no `.` and `..`), and none of `/ \\ :` or NUL.
pub(crate) fn part_ok(part: &str) -> bool {
    !part.is_empty() && !part.starts_with('.') && !part.bytes().any(|b| matches!(b, b'/' | b'\\' | b':' | 0))
}
