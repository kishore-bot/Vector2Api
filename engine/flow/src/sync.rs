//! The lock and the atomic of std, or of loom for the tests of thread orders.
//! `Arc` stays the one of std: loom has no `Weak`, and what is to be tested is
//! the order of locks, atomics and wake-ups.

use std::sync::PoisonError;

#[cfg(loom)]
pub(crate) use loom::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicUsize, Ordering},
};
#[cfg(not(loom))]
pub(crate) use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicUsize, Ordering},
};

/// A panic of another thread must not stop every later flow: the states here
/// are changed in steps that each leave them right.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
