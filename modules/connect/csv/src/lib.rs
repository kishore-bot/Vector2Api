//! The module `csv`: typed CSV in and out. A sync module, with no tokio in it.
//! It ports `vector2/csvfile` of 1.0.0: the same rules and error texts. Python only
//! declares the functions; all the work is here.
//!
//! The cells (the contract with the Python declarations, in `vector2.csv`):
//!
//! - `csv.read/1` args: `LIST [BYTES data, LIST fields, LIST limits, TEXT delimiter]`.
//!   - `fields`: one `LIST [TEXT name, TEXT kind, BOOL required, BOOL nullable]` per
//!     column, in declaration order. `kind` is one of `bool int float str date
//!     datetime timeofday duration uuid decimal choice`. The fourth item may be left out (not nullable).
//!   - `limits`: `LIST [INT max_bytes, INT max_rows, INT max_columns, INT max_cell,
//!     INT max_errors]`, the fields of `CsvLimits` in order.
//! - `csv.read/1` answer: `LIST [LIST good, LIST errors, INT bad_lines]`.
//!   - `good`: one `LIST` per good row, one cell per field in field order. A cell is
//!     `NULL` for an empty nullable cell, and for a non-nullable field that is absent
//!     (use the default then). Dates, UUIDs and decimals come as `TEXT`.
//!   - `errors`: one `LIST [INT line, TEXT field, TEXT message]` per bad cell or line.
//!   - A whole file that cannot be taken is a refusal with code `E_CSV`.
//! - `csv.write/1` args: `LIST [LIST rows, LIST fields, BOOL bom]`. Each row is a
//!   `LIST` with one cell per field. An `int` cell is `INT`, a `float` cell is `FLOAT`,
//!   a `bool` cell is `BOOL`, and every other kind is `TEXT` (or `NULL` for none).
//! - `csv.write/1` answer: `BYTES`, the CSV text.

mod float;
mod kind;
mod read;
mod records;
mod sheet;
mod spec;
mod write;

use v2_sdk::{Error, Host, Module, NoSettings, Service};

/// The module. It has no settings and no instance state.
pub struct Csv;

impl Module for Csv {
    type Settings = NoSettings;
    type Instance = ();

    const NAME: &'static str = "csv";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<()>] = &[
        Service::now("csv.read/1", read::read),
        Service::now("csv.write/1", write::write),
    ];

    fn open(_settings: NoSettings, _host: &Host) -> Result<(), Error> {
        Ok(())
    }
}

v2_sdk::export_module!(Csv);
