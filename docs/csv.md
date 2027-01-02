# CSV in and out

```bash
vector2 install csv
```

A dataclass says what the columns are. `read_csv` gives the good rows, and says for
each bad one where it is and why.

```toml
[modules]
use = ["csv"]
```

```python
from dataclasses import dataclass
from datetime import date
from typing import Annotated

from vector2 import App, File, Form, Upload, command, query, unit
from vector2.csv import CsvLimits, LineError, read_csv, write_csv
from vector2.fields import MaxLen


@dataclass
class Order:
    number: int
    customer: str
    day: date
    note: str | None = None


@dataclass
class Taken:
    good: int
    bad: int
    errors: list[LineError]


@dataclass
class Text:
    text: Annotated[str, MaxLen(100_000)]


@unit(path="/orders")
class Orders:
    @command(path="/import", public=True)
    def take(self, new: Text) -> Taken:
        sheet = read_csv(new.text.encode(), Order, limits=CsvLimits(max_rows=1_000))
        return Taken(len(sheet.good), sheet.bad_lines, sheet.errors)

    @query(path="/export", public=True)
    def export(self) -> File:
        rows = [Order(1, "Ann", date(2027, 1, 1)), Order(2, "Bob; and Co", date(2027, 1, 2), "call first")]
        return File.of(write_csv(rows, Order, bom=True), "orders.csv")


app = App(Orders)
```

```http
POST /orders/import {"text": "number,customer,day\n1,Ann,2027-01-01\nx,Bob,2027-01-02\n"} -> 200 {"good": 1, "bad": 1, "errors": [{"line": 3, "field": "number", "message": "must be a whole number"}]}
GET /orders/export -> 200
```

A file of a form comes as `Upload` ([forms.md](forms.md)): read its bytes and give them to
`read_csv`.

## What counts

- The first line names the columns, in any order. A column that the class does not
  have, one that is there twice, or a missing one without a default is an error
  of the whole file.
- **Some rows are bad:** they are in `errors` (the first 100) and counted in
  `bad_lines`. You decide whether the good ones are stored.
- **The file cannot be taken at all** (empty, not UTF-8, a wrong column, over a limit):
  `read_csv` raises, and the client gets the first problem as the message.
- An empty cell is `None` for a field with `| None`.
- `delimiter=";"` for files of a spreadsheet in many countries.
- `CsvLimits`: 10 MiB, 100,000 rows, 100 columns, 65,536 characters in a cell. Set
  them lower for a route that everybody may call.

`write_csv(rows, Order)` gives the bytes, with the fields of the class as columns. `bom=True`
makes Excel read letters such as `ä` right.

A cell that begins with `=`, `+`, `-` or `@` is a formula for a spreadsheet, and strangers
may have filled it in. So `write_csv` puts a `'` in front of such a text: `=1+1` becomes
`'=1+1`. Numbers and dates stay as they are. `read_csv` does not take the `'` away again.
