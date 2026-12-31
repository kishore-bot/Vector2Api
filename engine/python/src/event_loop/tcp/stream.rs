//! The short way for `asyncio.StreamReader`: what `StreamReaderProtocol.data_received`
//! and `StreamReader.feed_data` do, without their Python frames. It is taken only
//! for exactly these two classes with their methods as asyncio has them.

use pyo3::exceptions::PyNotImplementedError;
use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyDict, PyInt, PyString, PyTuple, PyWeakrefMethods, PyWeakrefReference};

/// True when `object.name` is asyncio's own function: neither its class, which
/// is exactly `class`, nor the object itself has another one.
fn kept(object: &Bound<'_, PyAny>, class: &Bound<'_, PyAny>, names: &[(&Bound<'_, PyString>, Bound<'_, PyAny>)]) -> PyResult<bool> {
    let py = object.py();
    // SAFETY: a new reference to the dict of the object, or null with an error.
    let own = unsafe { Bound::from_owned_ptr_or_err(py, ffi::PyObject_GenericGetDict(object.as_ptr(), std::ptr::null_mut())) }?;
    let own = own.cast_into::<PyDict>()?;
    for (name, original) in names {
        if !class.getattr(*name)?.is(original) || own.contains(*name)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// False when this is not the ordinary case; then nothing was done.
///
/// `originals` is (StreamReaderProtocol, its data_received, StreamReader, its
/// feed_data, its _wakeup_waiter).
pub(super) fn feed(protocol: &Bound<'_, PyAny>, originals: &Bound<'_, PyTuple>, data: &[u8]) -> PyResult<bool> {
    let py = protocol.py();
    let protocols = originals.get_item(0)?;
    if !protocol.get_type().is(&protocols) || !kept(protocol, &protocols, &[(intern!(py, "data_received"), originals.get_item(1)?)])? {
        return Ok(false);
    }
    let weak = protocol.getattr(intern!(py, "_stream_reader_wr"))?;
    if weak.is_none() {
        return Ok(true);
    }
    let Some(reader) = weak.cast::<PyWeakrefReference>()?.upgrade() else {
        return Ok(true);
    };
    let readers = originals.get_item(2)?;
    let methods =
        [(intern!(py, "feed_data"), originals.get_item(3)?), (intern!(py, "_wakeup_waiter"), originals.get_item(4)?)];
    if !reader.get_type().is(&readers)
        || !kept(&reader, &readers, &methods)?
        // `feed_data` refuses this itself, with its own words.
        || reader.getattr(intern!(py, "_eof"))?.is_truthy()?
    {
        return Ok(false);
    }
    // Read before anything changes: a limit of another kind takes the ordinary way.
    let Ok(limit) = reader.getattr(intern!(py, "_limit"))?.cast_into::<PyInt>() else {
        return Ok(false);
    };
    let limit: usize = limit.extract().unwrap_or(usize::MAX);
    let held = reader.getattr(intern!(py, "_buffer"))?;
    let Ok(buffer) = held.cast_exact::<PyByteArray>() else {
        return Ok(false);
    };
    let before = buffer.len();
    // Fails with BufferError while the bytearray is lent out, as `extend` does.
    buffer.resize(before + data.len())?;
    // SAFETY: the bytearray has just this size, and nothing ran since.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), buffer.data().add(before), data.len()) };
    let size = before + data.len();
    wake(&reader)?;
    if size > limit.saturating_mul(2) {
        pause(&reader)?;
    }
    Ok(true)
}

fn wake(reader: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = reader.py();
    let name = intern!(py, "_waiter");
    let waiter = reader.getattr(name)?;
    if waiter.is_none() {
        return Ok(());
    }
    reader.setattr(name, py.None())?;
    if !waiter.call_method0(intern!(py, "cancelled"))?.is_truthy()? {
        waiter.call_method1(intern!(py, "set_result"), (py.None(),))?;
    }
    Ok(())
}

fn pause(reader: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = reader.py();
    let transport = reader.getattr(intern!(py, "_transport"))?;
    let paused = intern!(py, "_paused");
    if transport.is_none() || reader.getattr(paused)?.is_truthy()? {
        return Ok(());
    }
    match transport.call_method0(intern!(py, "pause_reading")) {
        Ok(_) => reader.setattr(paused, true),
        Err(error) if error.is_instance_of::<PyNotImplementedError>(py) => reader.setattr(intern!(py, "_transport"), py.None()),
        Err(error) => Err(error),
    }
}
