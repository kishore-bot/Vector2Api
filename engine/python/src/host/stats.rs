//! What a server has done so far.

use pyo3::prelude::*;
use v2_transport::Stats as Counters;

#[pyclass(frozen, get_all, module = "vector2")]
pub(crate) struct Stats {
    in_flight: usize,
    served: u64,
    shed: u64,
    cancelled: u64,
    refused_connections: u64,
}

impl From<Counters> for Stats {
    fn from(from: Counters) -> Self {
        Self {
            in_flight: from.in_flight,
            served: from.served,
            shed: from.shed,
            cancelled: from.cancelled,
            refused_connections: from.refused_connections,
        }
    }
}

#[pymethods]
impl Stats {
    fn __repr__(&self) -> String {
        format!(
            "Stats(in_flight={}, served={}, shed={}, cancelled={}, refused_connections={})",
            self.in_flight, self.served, self.shed, self.cancelled, self.refused_connections
        )
    }
}
