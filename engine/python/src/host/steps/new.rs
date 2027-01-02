//! The three ways in which the values of a call start.

use pyo3::prelude::*;
use std::sync::{Arc, Mutex, OnceLock};
use super::super::make::{Made, Maker};
use crate::declare::{Operation, WorkMethod};
use super::{Steps, Target, Runs, Scopes};

impl Steps {
    pub fn of_app(makers: Arc<[Maker]>) -> Self {
        Self {
            makers,
            made: Mutex::default(),
            app: None,
            caller: None,
            sent: None,
            who: None,
            sets: None,
            lineage: (0, None),
            target: None,
            once: None,
            carry: None,
            trace: None,
            way: None,
            flows: false,
            late: None,
            asker: OnceLock::new(),
        }
    }

    pub fn of_request(
        makers: Arc<[Maker]>,
        app: Arc<Made>,
        caller: Option<Py<PyAny>>,
        operation: Arc<Operation>,
        scopes: Scopes,
        call: Py<PyAny>,
        args: Vec<Py<PyAny>>,
    ) -> Self {
        Self {
            makers,
            made: Mutex::default(),
            app: Some(app),
            caller,
            sent: None,
            who: None,
            sets: None,
            lineage: (0, None),
            target: Some(Target {
                runs: Runs::Route(operation, call, args),
                wraps: scopes.wraps,
                asks: scopes.asks,
                calls: scopes.calls,
                early: scopes.early,
                hooks: scopes.hooks,
            }),
            once: None,
            carry: None,
            trace: None,
            way: None,
            flows: false,
            late: None,
            asker: OnceLock::new(),
        }
    }

    /// The steps of one run of work. It has the scope of a command.
    pub fn of_work(
        makers: Arc<[Maker]>,
        app: Arc<Made>,
        caller: Option<Py<PyAny>>,
        method: Arc<WorkMethod>,
        given: Vec<Option<Py<PyAny>>>,
        (asks, calls): (bool, bool),
    ) -> Self {
        Self {
            makers,
            made: Mutex::default(),
            app: Some(app),
            caller,
            sent: None,
            who: None,
            sets: None,
            lineage: (0, None),
            target: Some(Target {
                runs: Runs::Work(method, given),
                wraps: true,
                asks,
                calls,
                early: false,
                hooks: None,
            }),
            once: None,
            carry: None,
            trace: None,
            way: None,
            flows: false,
            late: None,
            asker: OnceLock::new(),
        }
    }
}
