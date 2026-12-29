//! The key of a kept answer. Every value has a tag, and every text, list and
//! bytes its length, so two different calls can never give the same bytes. The
//! whole key is compared, not only its hash.

use crate::datum::Datum;
use crate::rules::Caller;

pub(crate) struct Call<'a> {
    /// [`crate::cache::Keep::id`].
    pub plan: u64,
    /// The variant: which optionals are None, and which rules count.
    pub variant: usize,
    pub json: bool,
    pub tenant: &'a Datum,
    pub args: &'a [Datum],
    /// Only for a plan that a rule of `only` touches.
    pub caller: Option<&'a Caller>,
}

fn length(out: &mut Vec<u8>, length: usize) {
    out.extend_from_slice(&(length as u64).to_le_bytes());
}

fn bytes(out: &mut Vec<u8>, tag: u8, value: &[u8]) {
    out.push(tag);
    length(out, value.len());
    out.extend_from_slice(value);
}

fn number(out: &mut Vec<u8>, tag: u8, value: [u8; 8]) {
    out.push(tag);
    out.extend_from_slice(&value);
}

pub(super) fn datum(out: &mut Vec<u8>, value: &Datum) {
    match value {
        Datum::Null => out.push(0),
        Datum::Bool(value) => out.extend_from_slice(&[1, u8::from(*value)]),
        Datum::Int(value) => number(out, 2, value.to_le_bytes()),
        // By its bits: a NaN is then equal to itself, and -0.0 is not 0.0.
        Datum::Float(value) => number(out, 3, value.to_bits().to_le_bytes()),
        Datum::Text(value) => bytes(out, 4, value.as_bytes()),
        Datum::Bytes(value) => bytes(out, 5, value),
        Datum::Time(value) => number(out, 6, value.to_le_bytes()),
        Datum::Duration(value) => number(out, 8, value.to_le_bytes()),
        Datum::List(items) => {
            out.push(7);
            length(out, items.len());
            items.iter().for_each(|item| datum(out, item));
        }
    }
}

pub(crate) fn of(call: &Call<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&call.plan.to_le_bytes());
    length(&mut out, call.variant);
    out.push(u8::from(call.json));
    datum(&mut out, call.tenant);
    length(&mut out, call.args.len());
    call.args.iter().for_each(|arg| datum(&mut out, arg));
    match call.caller {
        None => out.push(0),
        Some(caller) => {
            out.push(1);
            datum(&mut out, &caller.user);
            datum(&mut out, &caller.permissions);
        }
    }
    out
}

/// The bytes of the tenant alone, for its share of the cache. None without one.
pub(crate) fn share(tenant: &Datum) -> Option<Vec<u8>> {
    if tenant.is_null() {
        return None;
    }
    let mut out = Vec::new();
    datum(&mut out, tenant);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Datum {
        Datum::Text(value.into())
    }

    fn key(tenant: &Datum, args: &[Datum]) -> Vec<u8> {
        of(&Call { plan: 0, variant: 0, json: true, tenant, args, caller: None })
    }

    #[test]
    fn joined_texts_and_other_types_never_look_alike() {
        let none = Datum::Null;
        assert_ne!(key(&none, &[text("ab"), text("c")]), key(&none, &[text("a"), text("bc")]));
        assert_ne!(key(&none, &[Datum::Int(1)]), key(&none, &[Datum::Time(1)]));
        assert_ne!(key(&none, &[Datum::List(vec![Datum::Null].into())]), key(&none, &[Datum::Null]));
        assert_ne!(key(&text("a"), &[]), key(&text("b"), &[]));
        assert_eq!(key(&none, &[Datum::Float(f64::NAN)]), key(&none, &[Datum::Float(f64::NAN)]));
    }
}
