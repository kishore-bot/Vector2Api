//! Lets the code ask for the version of Python: `cfg(Py_3_14)`.

fn main() {
    pyo3_build_config::use_pyo3_cfgs();
}
