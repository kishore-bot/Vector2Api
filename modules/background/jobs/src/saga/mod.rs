//! A saga is a class whose steps run one after the other, each as a job with an
//! undo. This file builds it from the marks of its methods and checks it.

pub(crate) mod advance;
pub(crate) mod ask;
pub(crate) mod command;
pub(crate) mod def;

pub(crate) use def::{Part, Saga, sagas};
