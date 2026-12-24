"""`vector call`: calls one operation of a running app over HTTP/3."""

import json
import math
import os
from pathlib import Path
from urllib.parse import quote, urlencode

from vector2 import _native
from vector2.api.app import App
from vector2.core.errors import CliError
from vector2.core.plan import Operation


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


def find(app: App, name: str) -> Operation:
    for operation in app._operations:
        if operation.name.lower() == name.lower():
            return operation
    names = ", ".join(sorted(operation.name for operation in app._operations))
    raise CliError(f"there is no operation {name}. The app has: {names}")


def target(operation: Operation, values: list[str]) -> str:
    """Path and query string, from `name=value` arguments."""
    given: dict[str, str] = {}
    for item in values:
        key, sign, value = item.partition("=")
        if not sign:
            raise CliError(f"write {item} as name=value")
        if key in given:
            raise CliError(f"{key} is given twice")
        given[key] = value
    path = operation.path
    for parameter in operation.path_params:
        if parameter.name not in given:
            raise CliError(f"{operation.name} needs {parameter.name}=...")
        value = quote(given.pop(parameter.name), safe="")
        if value in {".", ".."}:
            # quote() keeps dots, and a client or proxy may fold "/../" into another route.
            raise CliError(f"{parameter.name} cannot be . or ..")
        path = path.replace(f"{{{parameter.name}}}", value)
    for parameter in operation.query_params:
        if parameter.name not in given and not parameter.optional:
            raise CliError(f"{operation.name} needs {parameter.name}=...")
    known = {parameter.name for parameter in operation.query_params}
    if unknown := sorted(given.keys() - known):
        allowed = [p.name for p in (*operation.path_params, *operation.query_params)]
        takes = ", ".join(allowed) if allowed else "no values"
        raise CliError(f"{operation.name} does not know {unknown[0]}. It takes {takes}")
    # The server reads a plus sign as a space, so quote() sends a real plus as %2B and a space as %20.
    return path + (f"?{urlencode(given, quote_via=quote)}" if given else "")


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
