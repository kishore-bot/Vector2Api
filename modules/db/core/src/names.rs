//! Names: the rule for identifiers, and the constraint names of 1.0.0. The
//! names must match 1.0.0, so an old database is found under the same names.
//! They are here because two parts need them: the migration makes them, and
//! `fault_name` reads them back from a failed statement.

/// PostgreSQL keeps 63 bytes of a name.
const LONGEST: usize = 63;

/// Same rule as 1.0.0 migrations: a plain identifier of at most 63 characters.
#[must_use]
pub fn valid(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_');
    starts && name.len() <= LONGEST && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `orders_customer_id_fkey`. A name that is too long ends with a checksum, so
/// two long names stay different.
#[must_use]
pub fn constraint(table: &str, columns: &[&str], kind: &str) -> String {
    let mut name = table.to_owned();
    for column in columns {
        name.push('_');
        name.push_str(column);
    }
    name.push('_');
    name.push_str(kind);
    if name.len() <= LONGEST {
        return name;
    }
    let checksum = crc32(name.as_bytes());
    name.truncate(LONGEST - 9);
    format!("{name}_{checksum:08x}")
}

/// The same checksum as Python's `zlib.crc32`.
#[must_use]
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}
