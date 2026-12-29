"""CSV in and out, for typed rows.

Declarations only. The work is done in Rust, by the module `csv`
(services `csv.read/1` and `csv.write/1`).

    sheet = read_csv(request.body, NewOrder)
    good = sheet.good            # list[NewOrder]
    text = write_csv(rows, OrderLine)
"""

from dataclasses import dataclass, field

from vector2 import _engine

__all__ = ["CsvLimits", "LineError", "Sheet", "read_csv", "write_csv"]


@dataclass(frozen=True, slots=True, kw_only=True)
class CsvLimits:
    max_bytes: int = 10 * 1024 * 1024
    max_rows: int = 100_000
    max_columns: int = 100
    # Characters of one cell.
    max_cell: int = 64 * 1024
    # Bad lines that are reported. More of them are only counted.
    max_errors: int = 100


@dataclass(frozen=True, slots=True)
class LineError:
    """`line` is where the row starts in the file. `field` is empty for the whole line."""

    line: int
    field: str
    message: str


@dataclass(slots=True)
class Sheet[T]:
    good: list[T] = field(default_factory=list)
    errors: list[LineError] = field(default_factory=list)
    bad_lines: int = 0


def read_csv[T](data: bytes, row: type[T], *, limits: CsvLimits = CsvLimits(),
                delimiter: str = ",") -> Sheet[T]:
    """Reads a UTF-8 file, with or without BOM, whose first line names the columns.

    A file that cannot be taken at all (too large, wrong columns, not UTF-8) is
    refused by the engine with the first problem as its message."""
    return _engine.module_call("csv.read/1", (data, row, limits, delimiter), Sheet[row])


def write_csv[T](rows: list[T], row: type[T], *, bom: bool = False) -> bytes:
    """Writes `rows` as CSV text, with the fields of `row` as columns."""
    return _engine.module_call("csv.write/1", (rows, row, bom), bytes)
