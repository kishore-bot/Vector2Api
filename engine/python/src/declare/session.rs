//! Reads `Session[In, Out]` of a `@session` method: the check of what a client
//! sends, the builder of its Python object, and what the method may send.

use pyo3::prelude::*;
use pyo3::types::PyBytes;
use v2_runtime::SessionInput;

use super::build::Builder;
use super::tools::Tools;
use crate::bridge::promise::Promise;
use crate::bridge::session::Session;
use crate::errors::stop;
use crate::values::is_class;

pub(crate) struct SessionShape {
    pub input: SessionInput,
    /// None: the messages are `bytes`.
    pub builder: Option<Builder>,
    /// `send` takes `bytes` and sends them as a binary message.
    pub binary: bool,
    /// What `send` writes of an object: the fields of `Out`.
    pub promise: Option<Promise>,
}

impl<'py> Tools<'py> {
    /// Whether the hint is `Session` or `Session[In, Out]`.
    pub fn is_session(&self, hint: &Bound<'py, PyAny>) -> PyResult<bool> {
        let session = self.py.get_type::<Session>().into_any();
        Ok(hint.is(&session) || self.is_origin(hint, &session)?)
    }

    pub fn session_shape(&self, hint: &Bound<'py, PyAny>, here: &str) -> PyResult<SessionShape> {
        let args = self.args(hint)?;
        let [taken, sent] = args.as_slice() else {
            stop!(
                "{here}: write Session[In, Out], such as Session[Message, Reply]: what the client \
                 sends, and what the method sends"
            );
        };
        let (input, builder) = match is_class::<PyBytes>(taken) {
            true => (SessionInput::Bytes, None),
            false => {
                let shape = self.shape(taken, here)?;
                let (ty, builder) = shape.checked();
                (SessionInput::Json(ty), Some(builder))
            }
        };
        let binary = is_class::<PyBytes>(sent);
        let promise = match binary {
            true => None,
            false => {
                self.check_value(sent, here)?;
                Promise::of(self, sent, here)?
            }
        };
        Ok(SessionShape { input, builder, binary, promise })
    }
}
