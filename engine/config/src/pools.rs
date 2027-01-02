//! `[pools]`: the threads for methods with `@on(blocking)` and `@on(cpu)`.

use std::thread::available_parallelism;

use v2_core::StartupError;

use crate::file::Config;
use crate::settings::{number, optional};

/// How many threads each pool may have. They are made when they are needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSettings {
    /// For what waits: a file, a library without `async`.
    pub blocking: usize,
    /// For what calculates.
    pub cpu: usize,
}

impl Default for PoolSettings {
    fn default() -> Self {
        Self { blocking: 32, cpu: available_parallelism().map_or(4, std::num::NonZero::get).min(64) }
    }
}

impl Config {
    /// `[pools]`, checked. All defaults when the file has no such section.
    ///
    /// # Errors
    /// A value is out of range, or a key is unknown.
    pub fn pools(&mut self) -> Result<PoolSettings, StartupError> {
        let code = PoolSettings::default();
        let fields = vec![
            optional("blocking", number(1, 1024), &code.blocking.to_string()),
            optional("cpu", number(1, 1024), &code.cpu.to_string()),
        ];
        let mut values = self.fields("pools", "Pools", fields)?;
        Ok(PoolSettings {
            blocking: values.number().unwrap_or(code.blocking),
            cpu: values.number().unwrap_or(code.cpu),
        })
    }
}
