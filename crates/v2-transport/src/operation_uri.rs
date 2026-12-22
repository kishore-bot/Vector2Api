//! Assemble an internal operation URI with the same escaping across transports.

use http::Uri;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetError {
    Invalid,
    TooLarge,
}

/// A bounded path and query renderer for values from an already matched contract.
pub(crate) struct OperationUri {
    text: String,
    limit: usize,
    query_separator: char,
}

impl OperationUri {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            limit,
            query_separator: '?',
        }
    }

    pub(crate) fn literal(&mut self, segment: &str) -> Result<(), TargetError> {
        self.reserve(1 + segment.len())?;
        self.text.push('/');
        self.text.push_str(segment);
        Ok(())
    }

    pub(crate) fn path_value(&mut self, value: &str) -> Result<(), TargetError> {
        if value.is_empty() {
            return Err(TargetError::Invalid);
        }
        self.reserve(1)?;
        self.text.push('/');
        self.escaped(value)
    }

    pub(crate) fn query_value(&mut self, name: &str, value: &str) -> Result<(), TargetError> {
        self.reserve(1)?;
        self.text.push(self.query_separator);
        self.query_separator = '&';
        self.escaped(name)?;
        self.reserve(1)?;
        self.text.push('=');
        self.escaped(value)
    }

    pub(crate) fn finish(self) -> Result<Uri, TargetError> {
        self.text.parse().map_err(|_| TargetError::Invalid)
    }

    fn reserve(&self, additional: usize) -> Result<(), TargetError> {
        if additional > self.limit.saturating_sub(self.text.len()) {
            Err(TargetError::TooLarge)
        } else {
            Ok(())
        }
    }

    fn escaped(&mut self, value: &str) -> Result<(), TargetError> {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                self.reserve(1)?;
                self.text.push(char::from(byte));
            } else {
                self.reserve(3)?;
                self.text.push('%');
                self.text.push(char::from(HEX[usize::from(byte >> 4)]));
                self.text.push(char::from(HEX[usize::from(byte & 15)]));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_path_and_query_values_as_data() {
        let mut uri = OperationUri::new(128);
        uri.literal("inventory").unwrap();
        uri.path_value("a/f? é").unwrap();
        uri.query_value("filter", "x&kind=y+z").unwrap();
        uri.query_value("other", "").unwrap();
        assert_eq!(
            uri.finish().unwrap(),
            "/inventory/a%2Ff%3F%20%C3%A9?filter=x%26kind%3Dy%2Bz&other="
        );
    }

    #[test]
    fn counts_escaped_bytes_before_appending() {
        let mut uri = OperationUri::new(4);
        assert_eq!(uri.path_value("é"), Err(TargetError::TooLarge));
        let mut uri = OperationUri::new(4);
        assert_eq!(uri.path_value(""), Err(TargetError::Invalid));
        uri.path_value("/").unwrap();
        assert_eq!(uri.finish().unwrap(), "/%2F");
    }
}
