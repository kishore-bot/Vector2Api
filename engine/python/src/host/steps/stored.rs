//! The answer of a `once=True` request: what is kept and what is sent again.

use pyo3::prelude::*;
use pyo3::exceptions::PyRuntimeError;
use super::super::once::{Stored, kept};
use super::super::once_kept;
use super::super::out;
use super::{Steps, Runs};

impl Steps {
    /// The answer as it is stored, before the commit.
    pub(super) fn stored_answer(&self, py: Python<'_>, result: &Bound<'_, PyAny>, entry: &str) -> PyResult<Stored> {
        let Some(once) = &self.once else {
            return Err(PyRuntimeError::new_err("this request has no key"));
        };
        let operation = self.target.as_ref().and_then(|target| match &target.runs {
            Runs::Route(operation, ..) => Some(operation),
            Runs::Work(..) => None,
        });
        // The fields that the route promises, so no secret gets into the table.
        let promise = operation.and_then(|operation| operation.promise.as_deref());
        let out = operation.and_then(|operation| operation.out.as_deref());
        let out = out.filter(|out| result.get_type().is(out.classes.reply.bind(py)));
        let (body, reply) = match out {
            Some(out) => {
                let response = out::reply(out, &once.rules, &once.encoder, promise, result)?;
                let row = once_kept::write(&response, &once.keys, entry, once.claim.row())
                    .map_err(PyRuntimeError::new_err)?;
                (row, Some(kept(response)))
            }
            None => {
                let json = match promise {
                    Some(promise) => once.encoder.encode_promised(result, promise)?,
                    None => once.encoder.encode(result)?,
                };
                (json, None)
            }
        };
        let most = once.claim.keeping.1;
        if body.len() > most {
            let text = format!(
                "the answer has {} bytes, and an Idempotency-Key keeps at most {most} \
                 ([limits] once_answer_bytes), so nothing was saved",
                body.len()
            );
            let error = py.import("vector2.errors")?.getattr("TooLarge")?.call1((text,))?;
            return Err(PyErr::from_value(error));
        }
        let mut stored = Stored::new(body.into());
        stored.reply = reply;
        if let Some(operation) = operation.filter(|operation| !operation.after.is_empty()) {
            let value = out::heard_of(operation.out.as_deref(), result.clone())?;
            stored.first = Some(value.unbind());
        }
        Ok(stored)
    }

    pub(super) fn replayed(&self, body: Vec<u8>, entry: &str) -> PyResult<Stored> {
        if !once_kept::is_reply(&body) {
            return Ok(Stored::new(body.into()));
        }
        let response = self.once.as_ref().and_then(|once| once_kept::read(&body, &once.keys, entry, once.claim.row()));
        let Some(response) = response else {
            return Err(PyRuntimeError::new_err(
                "the stored answer of this Idempotency-Key cannot be opened. Was the encryption_key of the \
                 database changed without old_encryption_keys? The command was not run again.",
            ));
        };
        let mut stored = Stored::new(Default::default());
        stored.reply = Some(kept(response));
        Ok(stored)
    }
}
