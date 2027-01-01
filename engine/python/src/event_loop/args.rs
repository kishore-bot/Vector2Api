//! Methods of the loop that take the arguments as CPython has them, so no tuple
//! and no bound method is made on the way of a call.

use pyo3::exceptions::PyTypeError;
use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyString, PyTuple};

use super::LoopCore;
use super::handle::{Args, Call};

/// `(fixed..., *rest, context=None)`.
pub(super) struct Given<'a, 'py> {
    pub(super) py: Python<'py>,
    fixed: [*mut ffi::PyObject; 2],
    pub(super) rest: &'a [*mut ffi::PyObject],
    context: *mut ffi::PyObject,
    /// As CPython gave them, to hand them on to a method of asyncio.
    raw: (*const *mut ffi::PyObject, usize, *mut ffi::PyObject),
}

impl<'py> Given<'_, 'py> {
    pub(super) fn fixed(&self, at: usize) -> Bound<'py, PyAny> {
        // SAFETY: `read` filled the places that are asked for, or refused the call.
        unsafe { Bound::from_borrowed_ptr(self.py, self.fixed[at]) }
    }

    pub(super) fn context(&self) -> Option<Bound<'py, PyAny>> {
        // SAFETY: null or an argument of this call.
        let context = unsafe { Bound::from_borrowed_ptr_or_opt(self.py, self.context) };
        context.filter(|context| !context.is_none())
    }

    /// The context that was given, or a copy of the present one.
    pub(super) fn context_or_copy(&self) -> PyResult<Py<PyAny>> {
        match self.context() {
            Some(context) => Ok(context.unbind()),
            // SAFETY: a new reference, or null with an error set.
            None => Ok(unsafe { Bound::from_owned_ptr_or_err(self.py, ffi::PyContext_CopyCurrent()) }?.unbind()),
        }
    }

    fn owned(&self, pointer: *mut ffi::PyObject) -> Py<PyAny> {
        // SAFETY: an argument of this call.
        unsafe { Bound::from_borrowed_ptr(self.py, pointer) }.unbind()
    }

    pub(super) fn args_tuple(&self) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(self.py, self.rest.iter().map(|&one| self.owned(one)))
    }

    /// The callback at `at` with the arguments behind the fixed ones.
    #[inline]
    pub(super) fn call(&self, at: usize) -> PyResult<Call> {
        let args = match self.rest {
            [] => Args::None,
            [one] => Args::One(self.owned(*one)),
            _ => Args::Many(self.args_tuple()?.unbind()),
        };
        Ok(Call { callback: self.owned(self.fixed[at]), args })
    }

    /// Gives the call to the same method of `asyncio.BaseEventLoop`.
    pub(super) fn forward(&self, core: &Bound<'py, LoopCore>, method: &str) -> PyResult<Py<PyAny>> {
        let function = self.py.import("asyncio")?.getattr("BaseEventLoop")?.getattr(method)?;
        let (args, positional, names) = self.raw;
        // SAFETY: the keyword values stand behind the positional ones.
        let named = if names.is_null() { 0 } else { unsafe { ffi::PyTuple_Size(names) as usize } };
        let mut all = vec![core.as_ptr()];
        all.extend_from_slice(unsafe { std::slice::from_raw_parts(args, positional + named) });
        // SAFETY: `all` holds self, the positional and the keyword arguments.
        let result = unsafe { ffi::PyObject_Vectorcall(function.as_ptr(), all.as_mut_ptr(), positional + 1, names) };
        unsafe { Bound::from_owned_ptr_or_err(self.py, result) }.map(Bound::unbind)
    }
}

#[inline]
unsafe fn is_context_kw(py: Python<'_>, kw_name: *mut ffi::PyObject) -> bool {
    static CONTEXT_KW: PyOnceLock<Py<PyString>> = PyOnceLock::new();
    let interned = CONTEXT_KW.get_or_init(py, || PyString::intern(py, "context").unbind());
    kw_name == interned.as_ptr()
        // SAFETY: `kw_name` is a keyword name string from CPython.
        || unsafe { ffi::PyUnicode_CompareWithASCIIString(kw_name, c"context".as_ptr()) } == 0
}

unsafe fn read<'a, 'py>(
    py: Python<'py>,
    method: &str,
    names: &[&str],
    args: *const *mut ffi::PyObject,
    positional: usize,
    keywords: *mut ffi::PyObject,
) -> PyResult<Given<'a, 'py>> {
    let all: &[*mut ffi::PyObject] = if positional == 0 { &[] } else { unsafe { std::slice::from_raw_parts(args, positional) } };
    let mut fixed = [std::ptr::null_mut(); 2];
    let named = positional.min(names.len());
    fixed[..named].copy_from_slice(&all[..named]);
    let mut context = std::ptr::null_mut();
    if !keywords.is_null() {
        let keywords_given = unsafe { Bound::from_borrowed_ptr(py, keywords) }.cast_into::<PyTuple>()?;
        for (at, name) in keywords_given.iter().enumerate() {
            let value = unsafe { *args.add(positional + at) };
            // The C `Task` and `Future` name it on every step, with a string object
            // of their own: compared by its text, and no String is made for it.
            // SAFETY: a keyword name is a string.
            if unsafe { is_context_kw(py, name.as_ptr()) } {
                context = value;
                continue;
            }
            let name: String = name.extract()?;
            match names.iter().position(|&known| known == name) {
                Some(place) if fixed[place].is_null() => fixed[place] = value,
                Some(_) => return Err(PyTypeError::new_err(format!("{method}() got multiple values for argument '{name}'"))),
                None => return Err(PyTypeError::new_err(format!("{method}() got an unexpected keyword argument '{name}'"))),
            }
        }
    }
    if let Some(missing) = names.iter().enumerate().find(|&(at, _)| fixed[at].is_null()) {
        return Err(PyTypeError::new_err(format!("{method}() missing a required argument: '{}'", missing.1)));
    }
    Ok(Given { py, fixed, rest: &all[named..], context, raw: (args, positional, keywords) })
}

pub(super) type Body = for<'py> fn(&Bound<'py, LoopCore>, &Given<'_, 'py>) -> PyResult<Py<PyAny>>;

/// What every one of these methods does around its body.
///
/// # Safety
/// The pointers are those CPython gave to a `METH_FASTCALL | METH_KEYWORDS`
/// method of `LoopCore`.
pub(super) unsafe fn enter(
    slf: *mut ffi::PyObject,
    args: *const *mut ffi::PyObject,
    positional: ffi::Py_ssize_t,
    keywords: *mut ffi::PyObject,
    method: &str,
    names: &[&str],
    body: Body,
) -> *mut ffi::PyObject {
    // SAFETY: CPython holds the GIL when invoking `METH_FASTCALL` descriptors.
    let py = unsafe { Python::assume_attached() };
    let result = (|| {
        // SAFETY: a method descriptor of `LoopCore` refuses any other self.
        let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
        let given = unsafe { read(py, method, names, args, positional as usize, keywords) }?;
        body(&core, &given)
    })();
    match result {
        Ok(value) => value.into_ptr(),
        Err(error) => {
            error.restore(py);
            std::ptr::null_mut()
        }
    }
}

/// `call_soon` fast path when `positional >= 1`, at most one `"context"` keyword,
/// loop is open and not debugging. Returns `None` to fall back to general `enter`.
#[inline]
unsafe fn try_fast_call_soon(
    py: Python<'_>,
    slf: *mut ffi::PyObject,
    args: *const *mut ffi::PyObject,
    positional: usize,
    keywords: *mut ffi::PyObject,
) -> Option<PyResult<Py<PyAny>>> {
    if positional == 0 {
        return None;
    }
    let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
    let inner = core.get();
    if inner.closed.load(std::sync::atomic::Ordering::Relaxed) || inner.debug.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let context_ptr = if keywords.is_null() {
        std::ptr::null_mut()
    } else {
        if unsafe { ffi::PyTuple_GET_SIZE(keywords) } != 1 {
            return None;
        }
        let kw_name = unsafe { ffi::PyTuple_GET_ITEM(keywords, 0) };
        if !unsafe { is_context_kw(py, kw_name) } {
            return None;
        }
        unsafe { *args.add(positional) }
    };
    let slice = unsafe { std::slice::from_raw_parts(args, positional) };
    let callback = unsafe { Bound::from_borrowed_ptr(py, slice[0]) }.unbind();
    let call_args = match &slice[1..] {
        [] => Args::None,
        [one] => Args::One(unsafe { Bound::from_borrowed_ptr(py, *one) }.unbind()),
        rest => match PyTuple::new(py, rest.iter().map(|&p| unsafe { Bound::from_borrowed_ptr(py, p) })) {
            Ok(tuple) => Args::Many(tuple.unbind()),
            Err(err) => return Some(Err(err)),
        },
    };
    let context = if context_ptr.is_null() || unsafe { ffi::Py_IsNone(context_ptr) } != 0 {
        match unsafe { Bound::from_owned_ptr_or_err(py, ffi::PyContext_CopyCurrent()) } {
            Ok(ctx) => ctx.unbind(),
            Err(err) => return Some(Err(err)),
        }
    } else {
        unsafe { Bound::from_borrowed_ptr(py, context_ptr) }.unbind()
    };
    Some(super::schedule::push_local(inner, py, Call { callback, args: call_args }, context))
}

pub(super) unsafe extern "C" fn enter_call_soon(
    slf: *mut ffi::PyObject,
    args: *const *mut ffi::PyObject,
    positional: ffi::Py_ssize_t,
    keywords: *mut ffi::PyObject,
) -> *mut ffi::PyObject {
    // SAFETY: CPython holds the GIL when invoking `METH_FASTCALL` descriptors.
    let py = unsafe { Python::assume_attached() };
    if positional >= 1
        && let Some(result) = unsafe { try_fast_call_soon(py, slf, args, positional as usize, keywords) }
    {
        return match result {
            Ok(value) => value.into_ptr(),
            Err(error) => {
                error.restore(py);
                std::ptr::null_mut()
            }
        };
    }
    unsafe { enter(slf, args, positional, keywords, "call_soon", &["callback"], super::schedule::call_soon) }
}

/// Puts a method on the type of `LoopCore`.
macro_rules! method {
    ($on:expr, $name:literal, [$($param:literal),+], $body:path) => {{
        unsafe extern "C" fn entry(
            slf: *mut pyo3::ffi::PyObject,
            args: *const *mut pyo3::ffi::PyObject,
            positional: pyo3::ffi::Py_ssize_t,
            keywords: *mut pyo3::ffi::PyObject,
        ) -> *mut pyo3::ffi::PyObject {
            unsafe { $crate::event_loop::args::enter(slf, args, positional, keywords, $name, &[$($param),+], $body) }
        }
        let definition = Box::leak(Box::new(pyo3::ffi::PyMethodDef {
            ml_name: concat!($name, "\0").as_ptr().cast(),
            ml_meth: pyo3::ffi::PyMethodDefPointer { PyCFunctionFastWithKeywords: entry },
            ml_flags: pyo3::ffi::METH_FASTCALL | pyo3::ffi::METH_KEYWORDS,
            ml_doc: std::ptr::null(),
        }));
        // SAFETY: the type and the definition live as long as the process.
        let descriptor = unsafe {
            Bound::from_owned_ptr_or_err($on.py(), pyo3::ffi::PyDescr_NewMethod($on.as_type_ptr(), definition))
        }?;
        $on.setattr($name, descriptor)?;
    }};
}
