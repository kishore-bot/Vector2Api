//! Pure Python GraphQL schema preparation on the bounded blocking lane.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::pybacked::PyBackedBytes;
use pyo3::types::PyBytes;
use v2_transport::{
    GraphqlCall, GraphqlFailure, GraphqlFieldSpec, GraphqlPlan, GraphqlPlanner, GraphqlPrepared,
    GraphqlResult,
};

#[derive(FromPyObject)]
struct OperationSpec {
    method: String,
    path: String,
    path_names: Vec<String>,
    query_names: Vec<String>,
    has_body: bool,
}

pub(crate) fn new(contract: &Bound<'_, PyAny>) -> PyResult<GraphqlPlan> {
    let operations: Vec<OperationSpec> = contract.getattr("operations")?.extract()?;
    let fields = operations
        .into_iter()
        .map(|spec| GraphqlFieldSpec {
            method: spec.method,
            path: spec.path,
            path_names: spec.path_names,
            query_names: spec.query_names,
            has_body: spec.has_body,
        })
        .collect();
    let prepare = contract.getattr("prepare")?.unbind();
    GraphqlPlan::new(fields, Arc::new(Compiler { prepare }))
        .map_err(|error| PyValueError::new_err(error.to_string()))
}

struct Compiler {
    prepare: Py<PyAny>,
}

type Call = (usize, HashMap<String, String>, PyBackedBytes);

impl GraphqlPlanner for Compiler {
    fn prepare(&self, body: Bytes) -> Result<GraphqlPrepared, GraphqlFailure> {
        Python::attach(|py| {
            let compiled = self
                .prepare
                .call1(py, (PyBytes::new(py, &body),))
                .map_err(|_| GraphqlFailure::Internal)?;
            let (calls, finish): (Vec<Call>, Py<PyAny>) =
                compiled.extract(py).map_err(|_| GraphqlFailure::Internal)?;
            let calls = calls
                .into_iter()
                .map(|(index, values, body)| GraphqlCall {
                    index,
                    values,
                    body: Bytes::copy_from_slice(&body),
                })
                .collect();
            Ok(GraphqlPrepared {
                calls,
                finish: Box::new(move |results| project(finish, results)),
            })
        })
    }
}

fn project(finish: Py<PyAny>, results: Vec<GraphqlResult>) -> Result<Bytes, GraphqlFailure> {
    Python::attach(|py| {
        let values: Vec<_> = results
            .into_iter()
            .map(|result| (result.code, PyBytes::new(py, &result.response)))
            .collect();
        let reply = finish
            .call1(py, (values,))
            .map_err(|_| GraphqlFailure::Internal)?;
        let data: PyBackedBytes = reply.extract(py).map_err(|_| GraphqlFailure::Internal)?;
        Ok(Bytes::copy_from_slice(&data))
    })
}
