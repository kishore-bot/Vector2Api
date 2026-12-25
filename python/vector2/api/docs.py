"""`vector docs`: writes the docs of an app as a Markdown file, from its code."""

import inspect
import typing
from pathlib import Path
from typing import Any

from vector2.api.app import App
from vector2.api.explain import _agent_capabilities, _model_gateway, _native_extensions, _retrieval, _transports
from vector2.core.errors import CliError, StartupError
from vector2.runtime.flow import Flow
from vector2.api.load import folder_of
from vector2.core.plan import Operation, Parameter
from vector2.core.reply import answer_hint
from vector2.core.types import FLOAT, INT64, Shape, hints, shape_of, type_name

FIRST_LINE = "<!-- Made by `vector docs`. Changes by hand are lost. -->"

# Every class that the operations use, and whether it is only in answers.
type Types = dict[type, tuple[Shape, bool]]


def docs_path(target: str) -> Path:
    """`docs/api.md` next to the app."""
    return folder_of(target) / "docs" / "api.md"


def write_docs(app: App, path: Path) -> bool:
    """Returns whether the file changed."""
    text = render(app)
    old = _read(path)
    if old == text:
        return False
    if old is not None and not old.startswith(FIRST_LINE):
        raise CliError(f"{path} was written by hand and is kept. Move it, then run this again")
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    except OSError as error:
        raise CliError(f"cannot write {path}: {error.strerror}") from error
    return True


def is_outdated(app: App, path: Path) -> bool:
    """Only for a file that `vector docs` made."""
    old = _read(path)
    return old is not None and old.startswith(FIRST_LINE) and old != render(app)


def render(app: App) -> str:
    types: Types = {}
    parts = [FIRST_LINE, "# API", "All answers are JSON over HTTP/3. Errors look like this:"]
    parts.append('```json\n{"error": {"code": "not_found", "message": "..."}}\n```')
    if app._operations:
        parts.append("Use `vector export` to generate OpenAPI, Postman and Bruno files.")
    if transports := _transports(app):
        parts.append("## Additional transports\n\n" + ", ".join(transports) + ".")
    if _native_extensions(app):
        parts.append("## Native extensions\n\nThis app uses trusted native ABI 1.0.")
    if _agent_capabilities(app):
        parts.append("## Agent integration\n\nStream an async agent with `agent_flow` inside `@stream`.")
    if _model_gateway(app):
        parts.append("## Model gateway\n\nUsage and quotas apply to the verified tenant and user. Review `vector ai schema`.")
    if _retrieval(app):
        parts.append("## Retrieval\n\nPassages are scoped to the authenticated tenant. Review `vector rag schema`.")
    unit = None
    for operation in app._operations:
        name, _, _ = operation.name.rpartition(".")
        if name != unit:
            unit = name
            parts.append(f"## {unit}")
        parts += _operation(app, operation, types)
    if app._graph.cached_methods:
        parts.append("## Cached methods")
        for name, method in sorted(app._graph.cached_methods.items()):
            tags = ", ".join(_code(tag) for tag in method.tags) or "none"
            parts.append(f"### {name}\n\nTTL {_code(f'{method.ttl:g}s')}. Tags {tags}.")
    events = app._graph.events
    jobs = [(name, job) for name, job in sorted(app._graph.jobs.items()) if events is None or name not in events.listeners]
    if jobs:
        parts.append("## Background jobs")
        for name, job in jobs:
            method = name.rsplit(".", 1)[-1]
            arguments = ", ".join(f"{parameter}=..." for parameter in job.parameters)
            parts.append(f"### {name}\n\nEnqueue with `await {method}.later({arguments})` on its unit.")
    if events is not None:
        parts.append("## Events")
        for unit, names in sorted(events.publishers.items()):
            for name in sorted(names):
                parts.append(f"### {name}\n\nPublished by `{unit}`.")
                listeners = [f"`{job.removeprefix('Event.')}`" for job, event in sorted(events.listeners.items())
                             if event == name]
                if listeners:
                    parts.append("Listeners include " + ", ".join(listeners) + ".")
    if types:
        parts.append("## Types")
        for cls, (shape, answer) in types.items():
            parts += [f"### {cls.__name__}", _fields(shape, types, answer)]
    return "\n\n".join(parts) + "\n"


def _read(path: Path) -> str | None:
    try:
        return path.read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    except (OSError, UnicodeDecodeError) as error:
        raise CliError(f"cannot read {path}: {error}") from error


def _operation(app: App, operation: Operation, types: Types) -> list[str]:
    unit, _, method = operation.name.rpartition(".")
    cls = next(c for c in app._graph.units if c.__name__ == unit)
    function = inspect.getattr_static(cls, method)
    parts = [f"### {operation.name}", f"`{operation.method} {operation.path}`"]
    if operation.native:
        parts.append("Runs in the engine, without Python.")
    elif text := inspect.getdoc(function):
        parts.append(text)
    parts.append("Open to everyone." if operation.public else "Needs a login (bearer token).")
    rows = [_row(p, "path", types) for p in operation.path_params]
    rows += [_row(p, "query", types) for p in operation.query_params]
    if rows:
        parts.append("| Name | In | Type | Required |\n| --- | --- | --- | --- |\n" + "\n".join(rows))
    if operation.body is not None:
        parts.append(f"Body: {_describe(operation.body, types)}")
    answer = _page(operation, types) if operation.page else _row_answer(operation, types) if operation.row else _answer(function, operation, types)
    parts.append(f"Answer: {answer}")
    parts.append(f"```bash\n{_example(operation)}\n```")
    return parts


def _row(parameter: Parameter, place: str, types: Types) -> str:
    required = "yes"
    if parameter.optional:
        default = parameter.default
        required = "no" if default is None else f"no, default {_code(getattr(default, 'value', default))}"
    return f"| `{parameter.name}` | {place} | {_describe(parameter.shape, types)} | {required} |"


def _fields(shape: Shape, types: Types, answer: bool) -> str:
    rows = [
        f"| `{f.name}` | {_describe(f.shape, types, answer)} | {'yes' if f.required else 'no'} |"
        for f in shape.fields
    ]
    return "| Field | Type | Required |\n| --- | --- | --- |\n" + "\n".join(rows)


def _answer(function: Any, operation: Operation, types: Types) -> str:
    hint = answer_hint(hints(function, operation.name).get("return"))
    if hint is None or hint is type(None):
        return "nothing"
    if operation.streams:
        # Flow[T] and AsyncIterator[T]: one line of JSON for each T.
        inner = typing.get_args(hint)
        if typing.get_origin(hint) is Flow or inner:
            return f"a stream of {_answer_type(inner[0], operation, types)}"
        return "a stream"
    return _answer_type(hint, operation, types)


def _page(operation: Operation, types: Types) -> str:
    assert operation.page
    fields = ", ".join(
        f"`{field.name}` ({_describe(field.shape, types, answer=True)})" for field in operation.page.shown
    )
    return (
        f"a page: `rows`, a list of objects with {fields}, and `next_cursor`, text or null. "
        "Send that as `cursor` for the rows after them."
    )


def _row_answer(operation: Operation, types: Types) -> str:
    assert operation.row
    if not operation.row.shown:
        return "null"
    fields = ", ".join(
        f"`{field.name}` ({_describe(field.shape, types, answer=True)})" for field in operation.row.shown
    )
    return f"an object with {fields}. 404 when there is no such row."


def _answer_type(hint: Any, operation: Operation, types: Types) -> str:
    try:
        return _describe(shape_of(hint, operation.name), types, answer=True)
    except StartupError:
        return _code(type_name(hint))  # an answer may be more than a request can be


def _describe(shape: Shape, types: Types, answer: bool = False) -> str:
    """`answer` leaves out limits, because they are checked only in requests."""
    match shape.kind:
        case "object":
            name = shape.build.__name__
            known = types.get(shape.build)
            if known is None or (known[1] and not answer):
                types[shape.build] = (shape, answer)
                for field in shape.fields:
                    _describe(field.shape, types, answer)
            text = f"[{name}](#{name.lower()})"
        case "union":
            text = " or ".join(_describe(member, types, answer) for member in shape.members)
        case "list":
            text = f"list of {_describe(shape.item, types, answer)}"
            text += "" if answer else f", {shape.min} to {shape.max} items"
        case "choice":
            text = "one of " + ", ".join(_code(value) for value in shape.build)
        case "str":
            text = {"email": "e-mail address", "url": "URL"}.get(shape.format, "text")
            text += "" if answer else f", {shape.min} to {shape.max} characters"
            if shape.pattern and not answer:
                text += f", matching {_code(shape.pattern)}"
        case "secret":
            text = f"secret text, {shape.min} to {shape.max} characters"
        case "int" | "float":
            limits = INT64 if shape.kind == "int" else FLOAT
            text = shape.kind
            low, high = shape.min != limits.min, shape.max != limits.max
            if answer or not (low or high):
                pass
            elif low and high:
                text += f", {shape.min} to {shape.max}"
            else:
                text += f", at least {shape.min}" if low else f", at most {shape.max}"
        case kind:
            text = kind
    return f"{text}, or null" if shape.nullable else text


def _code(value: object) -> str:
    text = value if isinstance(value, str) else str(value)
    return "`" + text.replace("`", "'").replace("|", "\\|").replace("\n", " ") + "`"


def _example(operation: Operation) -> str:
    words = ["vector call", operation.name]
    words += [f"{p.name}=..." for p in operation.path_params]
    words += [f"{p.name}=..." for p in operation.query_params if not p.optional]
    if operation.body is not None:
        words.append("--data @body.json")
    if not operation.public:
        words.append("--token ...")
    return " ".join(words)
