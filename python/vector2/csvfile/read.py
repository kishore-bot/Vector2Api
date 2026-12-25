"""An uploaded CSV file as typed rows, checked as a request body is."""

import csv
import io
import json
import re
from collections.abc import Iterator
from dataclasses import dataclass, field
from pathlib import Path

from vector2 import _native
from vector2.core.errors import Invalid, StartupError
from vector2.core.types import FieldShape, Shape, shape_of
from vector2.csvfile.columns import columns_of
from vector2.data.model import Model

_INT = re.compile(r"-?[0-9]{1,19}")
_FLOAT = re.compile(r"-?[0-9]{1,30}(\.[0-9]{1,30})?([eE][+-]?[0-9]{1,3})?")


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


class CsvRejected(Invalid):
    """The file cannot be taken. `errors` says why, line by line."""

    status = 422
    code = "E_CSV"

    def __init__(self, errors: list[LineError]):
        first = errors[0]
        where = f"line {first.line}" + (f", {first.field}" if first.field else "")
        super().__init__(f"the CSV file is not valid. {where}: {first.message}")
        self.errors = errors


@dataclass(slots=True)
class Sheet[T]:
    """`rows` gives all rows, or raises `CsvRejected` when one line is bad, so that
    nothing is stored by mistake. An app that wants only the good ones reads `good`."""

    good: list[T] = field(default_factory=list)
    errors: list[LineError] = field(default_factory=list)
    bad_lines: int = 0

    @property
    def rows(self) -> list[T]:
        if self.errors:
            raise CsvRejected(self.errors)
        return self.good


def read_csv[T](data: bytes | Path, row: type[T], *, limits: CsvLimits = CsvLimits(),
                delimiter: str = ",") -> Sheet[T]:
    """Reads a UTF-8 file, with or without BOM, whose first line names the columns:

        sheet = read_csv(request.body, NewOrder)
        sheet.rows          # list[NewOrder]

    A whole file that is too large or has wrong columns raises `CsvRejected` at once."""
    if isinstance(row, type) and issubclass(row, Model):
        raise StartupError(f"{row.__name__} is a Model, and a file could set every field of the table. "
                           "Read a dataclass with the fields it may set")
    fields = {one.name: one for one in columns_of(row)}
    shape = shape_of(row, row.__name__)
    lines = _lines(_text(data, limits.max_bytes), delimiter)
    header = _header(next(lines, None), fields, limits)
    sheet: Sheet[T] = Sheet()
    for count, (line, cells) in enumerate(lines):
        if count >= limits.max_rows:
            raise CsvRejected([LineError(line, "", f"a file has at most {limits.max_rows} rows")])
        found, problems = _read_row(shape, header, fields, cells, limits)
        if not problems:
            sheet.good.append(found)
            continue
        sheet.bad_lines += 1
        sheet.errors += [LineError(line, name, message) for name, message in
                         problems[: limits.max_errors - len(sheet.errors)]]
    return sheet


def _text(data: bytes | Path, most: int) -> str:
    if isinstance(data, Path):
        with data.open("rb") as handle:
            data = handle.read(most + 1)
    if len(data) > most:
        raise CsvRejected([LineError(0, "", f"a file has at most {most} bytes")])
    try:
        return data.decode("utf-8-sig")
    except UnicodeDecodeError as error:
        line = data.count(b"\n", 0, error.start) + 1
        raise CsvRejected([LineError(line, "", "the file is not UTF-8")]) from None


def _lines(text: str, delimiter: str) -> Iterator[tuple[int, list[str]]]:
    """Each record with the line where it starts. A quoted cell may have line breaks."""
    reader = csv.reader(io.StringIO(text, newline=""), delimiter=delimiter, strict=True)
    start = 1
    try:
        for cells in reader:
            if cells:
                yield start, cells
            start = reader.line_num + 1
    except csv.Error as error:
        raise CsvRejected([LineError(start, "", f"the CSV is broken: {error}")]) from None


def _header(first: tuple[int, list[str]] | None, fields: dict[str, FieldShape], limits: CsvLimits) -> list[str]:
    if first is None:
        raise CsvRejected([LineError(1, "", "the file is empty")])
    line, names = first
    if len(names) > limits.max_columns:
        raise CsvRejected([LineError(line, "", f"a file has at most {limits.max_columns} columns")])
    wrong = [LineError(line, name[:64], "there is no such column") for name in names if name not in fields]
    wrong += [LineError(line, name, "the column is there twice") for name in fields if names.count(name) > 1]
    wrong += [LineError(line, name, "the column is missing") for name, one in fields.items()
              if one.required and name not in names]
    if wrong:
        raise CsvRejected(wrong[: limits.max_errors])
    return names


def _read_row(shape: Shape, header: list[str], fields: dict[str, FieldShape], cells: list[str],
              limits: CsvLimits) -> tuple[object, list[tuple[str, str]]]:
    if len(cells) != len(header):
        return None, [("", f"the line has {len(cells)} cells, and the file has {len(header)} columns")]
    values = {}
    for name, cell in zip(header, cells):
        if len(cell) > limits.max_cell:
            return None, [(name, f"a cell has at most {limits.max_cell} characters")]
        one = fields[name]
        # An empty cell is: no value, or the default, or an empty text.
        if not cell and one.shape.nullable:
            values[name] = None
        elif cell or one.required:
            values[name] = _value(one.shape, cell)
    return _native.check(shape, json.dumps(values))


def _value(shape: Shape, cell: str) -> object:
    """The JSON value of a cell. One that does not fit stays text, and the check says so."""
    kind = shape.kind
    if kind == "choice":
        kind = "int" if all(type(value) is int for value in shape.build) else "str"
    if kind == "int" and _INT.fullmatch(cell):
        return int(cell)
    if kind == "float" and _FLOAT.fullmatch(cell):
        return float(cell)
    if kind == "bool" and cell.lower() in ("true", "false"):
        return cell.lower() == "true"
    return cell
