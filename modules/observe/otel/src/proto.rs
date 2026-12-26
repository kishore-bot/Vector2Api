//! A writer of protobuf messages: only the kinds of fields that OTLP needs.

#[derive(Default)]
pub(crate) struct Message(pub(crate) Vec<u8>);

impl Message {
    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn key(&mut self, field: u32, wire: u32) {
        self.varint(u64::from(field << 3 | wire));
    }

    /// `int64`, `uint32`, an enum or a bool.
    pub(crate) fn uint(&mut self, field: u32, value: u64) {
        self.key(field, 0);
        self.varint(value);
    }

    pub(crate) fn fixed64(&mut self, field: u32, value: u64) {
        self.key(field, 1);
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn double(&mut self, field: u32, value: f64) {
        self.fixed64(field, value.to_bits());
    }

    /// Bytes, a text, or a message that is already written.
    pub(crate) fn bytes(&mut self, field: u32, value: &[u8]) {
        self.key(field, 2);
        self.varint(value.len() as u64);
        self.0.extend_from_slice(value);
    }

    pub(crate) fn message(&mut self, field: u32, write: impl FnOnce(&mut Message)) {
        let mut inner = Message::default();
        write(&mut inner);
        self.bytes(field, &inner.0);
    }

    /// A packed list of `fixed64` or `double`, given as bits.
    pub(crate) fn packed(&mut self, field: u32, values: impl Iterator<Item = u64>) {
        let bytes: Vec<u8> = values.flat_map(u64::to_le_bytes).collect();
        self.bytes(field, &bytes);
    }

    /// `KeyValue` with a string value, at `field`.
    pub(crate) fn text(&mut self, field: u32, key: &str, value: &str) {
        self.message(field, |pair| {
            pair.bytes(1, key.as_bytes());
            pair.message(2, |any| any.bytes(1, value.as_bytes()));
        });
    }

    /// `KeyValue` with a whole number, at `field`.
    pub(crate) fn number(&mut self, field: u32, key: &str, value: u64) {
        self.message(field, |pair| {
            pair.bytes(1, key.as_bytes());
            pair.message(2, |any| any.uint(3, value));
        });
    }
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

/// The first field with this number: its number for a varint, its bytes for a
/// message. `None` for a missing field or a broken message.
fn field(mut bytes: &[u8], number: u64) -> Option<(u64, &[u8])> {
    while !bytes.is_empty() {
        let key = varint(&mut bytes)?;
        let (value, inner): (u64, &[u8]) = match key & 7 {
            0 => (varint(&mut bytes)?, &[]),
            1 => (0, bytes.split_off(..8)?),
            2 => {
                let length = usize::try_from(varint(&mut bytes)?).ok()?;
                (0, bytes.split_off(..length)?)
            }
            5 => (0, bytes.split_off(..4)?),
            _ => return None,
        };
        if key >> 3 == number {
            return Some((value, inner));
        }
    }
    None
}

/// `partial_success.rejected_spans` of an `ExportTraceServiceResponse`.
pub(crate) fn rejected(response: &[u8]) -> u64 {
    let partial = field(response, 1).and_then(|(_, partial)| field(partial, 1));
    partial.map_or(0, |(count, _)| count)
}

/// An `Export...ServiceRequest` of one resource and one scope: `items` writes the
/// spans or metrics, each at field 2 of the scope message.
pub(crate) fn request(resource: &[u8], items: impl FnOnce(&mut Message)) -> Vec<u8> {
    let mut all = Message::default();
    all.message(1, |of_resource| {
        of_resource.bytes(1, resource);
        of_resource.message(2, |of_scope| {
            of_scope.message(1, |scope| {
                scope.bytes(1, b"vector2");
                scope.bytes(2, env!("CARGO_PKG_VERSION").as_bytes());
            });
            items(of_scope);
        });
    });
    all.0
}
