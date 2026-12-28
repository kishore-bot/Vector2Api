//! The object of a form class, from what the network side checked.

use std::fs::File;

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyFrozenSet, PyList, PySet};

use super::form_in::{Body, Filled, Holds, Received, UploadBody};
use crate::declare::{FormBody, check_refusal};

pub(super) fn build<'py>(py: Python<'py>, form: &FormBody, filled: &Filled) -> PyResult<Bound<'py, PyAny>> {
    let arguments = PyDict::new(py);
    for ((field, slot), got) in form.fields.iter().zip(&form.layout.slots).zip(&filled.0) {
        let name = field.name.bind(py);
        let many = matches!(slot.holds, Holds::Many { .. } | Holds::Files { many: true, .. });
        let set = match slot.holds {
            Holds::Many { set, .. } => set,
            _ => None,
        };
        if got.values.is_empty() && got.files.is_empty() {
            // A default stays; else `None`, or the empty list that was checked.
            if !slot.has_default {
                match slot.nullable {
                    true => arguments.set_item(name, py.None())?,
                    false => match set {
                        Some(true) => arguments.set_item(name, PyFrozenSet::empty(py)?)?,
                        Some(false) => arguments.set_item(name, PySet::empty(py)?)?,
                        None => arguments.set_item(name, PyList::empty(py))?,
                    },
                }
            }
            continue;
        }
        let mut made = Vec::new();
        for value in &got.values {
            let builder = field.builder.as_ref().ok_or_else(|| PyRuntimeError::new_err("a file field has values"))?;
            made.push(builder.value(py, value)?);
        }
        for file in &got.files {
            made.push(upload(py, file)?);
        }
        match many {
            true if set == Some(true) => arguments.set_item(name, PyFrozenSet::new(py, made)?)?,
            true if set == Some(false) => arguments.set_item(name, PySet::new(py, made)?)?,
            true => arguments.set_item(name, PyList::new(py, made)?)?,
            false => arguments.set_item(name, made.into_iter().next())?,
        }
    }
    form.class.bind(py).call((), Some(&arguments)).map_err(|error| check_refusal(py, form.checks, error))
}

fn upload<'py>(py: Python<'py>, file: &Received) -> PyResult<Bound<'py, PyAny>> {
    let io = py.import("io")?;
    let body = match &file.body {
        Body::Memory(bytes) => io.getattr("BytesIO")?.call1((PyBytes::new(py, bytes),))?,
        Body::Disk(disk) => io.getattr("open")?.call1((descriptor(py, disk)?, "rb"))?,
    };
    let class = py.import("vector2.forms")?.getattr("Upload")?;
    let content = match &file.body {
        Body::Memory(bytes) => Body::Memory(bytes.clone()),
        Body::Disk(disk) => Body::Disk(disk.clone()),
    };
    let content = Py::new(py, UploadBody { body: content, size: file.size })?;
    class.call1((&file.filename, &file.claimed, file.sniffed, file.size, body, content))
}

/// A descriptor of its own for Python, which closes it.
#[cfg(unix)]
fn descriptor(_: Python<'_>, file: &File) -> PyResult<i32> {
    use std::os::fd::IntoRawFd;

    let own = file.try_clone().map_err(|error| PyValueError::new_err(error.to_string()))?;
    Ok(own.into_raw_fd())
}

/// The same on Windows. Python itself makes the number, as each C runtime counts its own.
#[cfg(windows)]
fn descriptor(py: Python<'_>, file: &File) -> PyResult<i32> {
    use std::os::windows::io::{AsRawHandle, IntoRawHandle};

    let own = file.try_clone().map_err(|error| PyValueError::new_err(error.to_string()))?;
    let handle = own.as_raw_handle() as isize;
    let read_binary = 0x8000; // O_RDONLY | O_BINARY
    let number = py.import("msvcrt")?.getattr("open_osfhandle")?.call1((handle, read_binary))?.extract()?;
    // The number owns the handle now.
    let _ = own.into_raw_handle();
    Ok(number)
}
