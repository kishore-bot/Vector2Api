//! What a service answers when it succeeds, and how it becomes an engine answer.

use v2_abi::Answer;
#[cfg(feature = "async")]
use v2_abi::{Value, shape};

use crate::answer;
use crate::arena::Arena;
use crate::error::Error;
#[cfg(feature = "async")]
use crate::flow::Feed;
use crate::value::Val;

/// A successful result. Pick the form that avoids a copy.
#[derive(Debug, PartialEq)]
pub enum Reply {
    /// No value.
    Nothing,
    /// Bytes, for example finished JSON. The vector is taken, not copied.
    Bytes(Vec<u8>),
    /// Bytes that live for the whole program. Nothing is copied.
    Static(&'static [u8]),
    /// A value of cells, built in one block.
    Value(Val),
    /// A list whose last item is a flow: see [`Reply::with_flow`] and
    /// [`Reply::giving`]. Only an async service answers with it.
    #[cfg(feature = "async")]
    Flow(Feed),
}

impl From<Vec<u8>> for Reply {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes)
    }
}

impl From<Val> for Reply {
    fn from(value: Val) -> Self {
        Self::Value(value)
    }
}

impl Reply {
    /// The engine answer, with status `OK`.
    pub(crate) fn into_answer(self) -> Answer {
        match self {
            Self::Nothing => answer::empty(v2_abi::OK),
            Self::Bytes(bytes) => answer::bytes(bytes),
            Self::Static(bytes) => answer::static_bytes(bytes),
            Self::Value(value) => match Arena::new(&value) {
                Ok(arena) => answer::value(v2_abi::OK, arena),
                Err(_) => Error::failed("too_long", "the answer is too long").into_answer(),
            },
            // The thread of the instance makes the answer of a flow. Only a sync
            // service gets here.
            #[cfg(feature = "async")]
            Self::Flow(_) => {
                Error::failed("not_async", "a flow in an answer needs an async service").into_answer()
            }
        }
    }

    /// Reads an answer that another module gave. An error answer becomes an
    /// [`Error`] with the code and the message it carries.
    #[cfg(feature = "async")]
    pub(crate) fn from_answer(answer: &Answer) -> Result<Self, Error> {
        if answer.status != v2_abi::OK {
            return Err(Error::from_answer(answer));
        }
        Ok(match answer.shape() {
            shape::BYTES => Self::Bytes(answer.bytes().to_vec()),
            shape::CELL => match answer.cell() {
                Value::Null => Self::Nothing,
                value => Self::Value(Val::from_value(value)),
            },
            _ => Self::Nothing,
        })
    }
}

/// The engine answer for a result of a service.
pub(crate) fn answer_of(result: Result<Reply, Error>) -> Answer {
    match result {
        Ok(reply) => reply.into_answer(),
        Err(error) => error.into_answer(),
    }
}
