"""`vector call`: calls one operation of a running app over HTTP/3."""

import json
import math
import os
from pathlib import Path

from vector2 import _native
from vector2.api.address import find, target
from vector2.api.app import App
from vector2.core.errors import CliError


def call(
    app: App,
    name: str,
    values: list[str],
    *,
    url: str,
    data: str | None,
    token: str | None,
    ca: str | None,
    timeout: float,
    answer_headers: list[tuple[str, str]] | None = None,
) -> tuple[int, str]:
    """Returns the status and the answer, ready to print. The headers of the answer
    are added to `answer_headers` when it is given, in the order they came."""
    operation = find(app, name)
    address = url.rstrip("/") + target(operation, values)
    headers = []
    body = b""
    if operation.body is None and data is not None:
        raise CliError(f"{operation.name} takes no body. Leave out --data")
    if operation.body is not None:
        if data is None:
            raise CliError(f"{operation.name} needs a body. Add --data '{{...}}' or --data @file.json")
        body = _body(data)
        headers.append(("content-type", "application/json"))
    # A token in the arguments can be seen by other users of the computer.
    token = token or os.environ.get("VECTOR_TOKEN")
    if token and not operation.public:
        headers.append(("authorization", f"Bearer {token}"))
    try:
        status, received, answer = _native.call(operation.method, address, headers, body, ca, timeout)
    except (OSError, ValueError) as error:
        raise CliError(str(error)) from error
    if answer_headers is not None:
        answer_headers.extend((str(name), str(value)) for name, value in received)
    text = answer.decode("utf-8", "replace")
    try:
        text = json.dumps(json.loads(text), indent=2, ensure_ascii=False)
    except ValueError:
        pass  # a stream or an empty answer is printed as it came
    return status, text


def _body(data: str) -> bytes:
    where = "--data"
    if data.startswith("@"):
        where = data[1:]
        try:
            data = Path(where).read_text(encoding="utf-8")
        except OSError as error:
            raise CliError(f"cannot read {where}: {error.strerror}") from error
    try:
        json.loads(data)
    except ValueError as error:
        raise CliError(f"{where} is not valid JSON: {error}") from error
    return data.encode()


def summarize_durations(durations: list[float]) -> dict:
    """Median and 95th percentile (nearest rank) of call times in milliseconds."""
    if not durations:
        return {"p50_ms": 0.0, "p95_ms": 0.0, "max_ms": 0.0}
    ordered = sorted(durations)

    def rank(percent: int) -> float:
        return round(ordered[max(math.ceil(percent / 100 * len(ordered)) - 1, 0)], 2)

    return {"p50_ms": rank(50), "p95_ms": rank(95), "max_ms": round(ordered[-1], 2)}
