//! Reading answers: which ones are errors, and building an error answer on this side.

use std::ffi::c_void;
use std::fmt;
use std::ptr;

use v2_abi::{Answer, CANCELLED, Cell, OK, PANICKED, REFUSED, Value, shape};

/// The kinds of a failed call, as the module names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Refused,
    Failed,
    Panicked,
    Cancelled,
}

/// A call that did not end with `OK`. Only a `Refused` message may be shown to
/// the client; the other texts are for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    pub kind: Kind,
    pub code: String,
    pub message: String,
    /// `(field, rule)` of each field of the input that the refusal names.
    pub fields: Vec<(String, String)>,
}

impl CallError {
    /// The text the client may see. Only a refusal has one.
    #[must_use]
    pub fn for_client(&self) -> Option<&str> {
        match self.kind {
            Kind::Refused => Some(&self.message),
            _ => None,
        }
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} ({}): {}", self.kind, self.code, self.message)
    }
}

/// Keeps an answer with status `OK`, and turns every other one into a [`CallError`].
///
/// # Errors
/// The status is not `OK`. The texts are read from the `[code, message]` cells,
/// and the named fields from the third.
pub fn into_result(answer: Answer) -> Result<Answer, CallError> {
    let kind = match answer.status {
        OK => return Ok(answer),
        REFUSED => Kind::Refused,
        PANICKED => Kind::Panicked,
        CANCELLED => Kind::Cancelled,
        _ => Kind::Failed,
    };
    let (code, message, fields) = match answer.cell() {
        Value::List(items) => (text_of(items.first()), text_of(items.get(1)), fields_of(items.get(2))),
        _ => (String::new(), String::new(), Vec::new()),
    };
    Err(CallError {
        kind,
        code,
        message,
        fields,
    })
}

fn fields_of(cell: Option<&Cell<'_>>) -> Vec<(String, String)> {
    let Some(Value::List(items)) = cell.map(Cell::get) else {
        return Vec::new();
    };
    let mut texts = items.iter().map(|item| text_of(Some(item)));
    std::iter::from_fn(|| Some((texts.next()?, texts.next()?))).collect()
}

fn text_of(cell: Option<&Cell<'_>>) -> String {
    match cell.map(Cell::get) {
        Some(Value::Text(text)) => text.to_owned(),
        _ => String::new(),
    }
}

/// Owned parts of an error answer built on this side. Freed with the answer.
struct Failure {
    code: String,
    message: String,
    cells: Vec<Cell<'static>>,
    top: Cell<'static>,
}

/// Builds an answer with status `status` and `[code, message]` cells, the same
/// shape a module gives.
#[must_use]
pub fn failure(status: u32, code: &str, message: &str) -> Answer {
    let mut boxed = Box::new(Failure {
        code: code.to_owned(),
        message: message.to_owned(),
        cells: Vec::new(),
        top: Cell::NULL,
    });
    // SAFETY: the strings live in the box, and the box lives until `free_failure`.
    // Their heap buffers do not move, so the cells point at the right bytes.
    let code_ref: &'static str = unsafe { &*ptr::from_ref::<str>(boxed.code.as_str()) };
    // SAFETY: as above.
    let message_ref: &'static str = unsafe { &*ptr::from_ref::<str>(boxed.message.as_str()) };
    boxed.cells = vec![
        Cell::text(code_ref).unwrap_or(Cell::NULL),
        Cell::text(message_ref).unwrap_or(Cell::NULL),
    ];
    // SAFETY: the vector is not changed again, so its buffer stays where it is.
    let parts: &'static [Cell<'static>] =
        unsafe { &*ptr::from_ref::<[Cell<'static>]>(boxed.cells.as_slice()) };
    boxed.top = Cell::list(parts).unwrap_or(Cell::NULL);
    let raw = Box::into_raw(boxed);
    // SAFETY: `raw` is the box above, alive until `free_failure`; `top` is a field of it.
    let top = unsafe { ptr::addr_of!((*raw).top) };
    // SAFETY: the pointer and the owner stay valid until `free_failure` runs once.
    unsafe {
        Answer::from_parts(
            status,
            shape::CELL,
            top.cast::<c_void>(),
            1,
            raw.cast::<c_void>(),
            free_failure,
        )
    }
}

unsafe extern "C" fn free_failure(owner: *mut c_void) {
    // SAFETY: `owner` came from `Box::into_raw` in `failure`, and is freed once.
    drop(unsafe { Box::from_raw(owner.cast::<Failure>()) });
}

#[cfg(test)]
mod tests {
    use super::{Kind, into_result};
    use v2_abi::{Answer, FAILED, REFUSED};

    #[test]
    fn a_refusal_keeps_its_message_and_the_others_do_not() {
        let refused =
            into_result(super::failure(REFUSED, "bad", "name is empty")).expect_err("error");
        assert_eq!(refused.kind, Kind::Refused);
        assert_eq!(refused.for_client(), Some("name is empty"));
        let failed = into_result(super::failure(FAILED, "db", "secret text")).expect_err("error");
        assert_eq!(failed.for_client(), None);
        assert!(into_result(Answer::EMPTY).is_ok());
    }
}
