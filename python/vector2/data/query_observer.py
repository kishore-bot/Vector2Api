"""Opt-in counts and value-free summaries of statements issued by app handlers."""

import re
from collections import Counter
from collections.abc import Iterator
from contextlib import asynccontextmanager, contextmanager, suppress
from contextvars import ContextVar
from dataclasses import dataclass, field
from threading import Lock

from vector2.data import batch

_MAX_SUMMARIES = 32
_MAX_SCOPES = 16
_CONTROL = frozenset({"BEGIN", "START", "COMMIT", "ROLLBACK", "SET", "SAVEPOINT", "RELEASE", "PRAGMA"})
_SQL = _CONTROL | {"SELECT", "INSERT", "UPDATE", "DELETE", "WITH", "REPLACE", "EXPLAIN", "MERGE", "VALUES"}
_CYPHER = frozenset({"MATCH", "OPTIONAL", "UNWIND", "CALL", "RETURN", "CREATE", "MERGE", "WITH"})
_MONGO = frozenset({
    "find", "aggregate", "getMore", "insert", "update", "delete",
    "findAndModify", "count", "distinct", "bulkWrite",
})
_LEADING = re.compile(r"\s*(?:(?:--|//|\#)[^\n]*(?:\n|$)|/\*.*?\*/)", re.DOTALL)
_WORD = re.compile(r"\s*([A-Za-z]{1,16})(?![A-Za-z0-9_])")
_KEYWORDS = _SQL | _CYPHER | set(
    "ALL AND ANY AS ASC BY CASE COALESCE COUNT DESC DISTINCT ELSE END EXISTS FROM GROUP HAVING "
    "IN INNER IS JOIN LEFT LIKE LIMIT NOT OFFSET ON OR ORDER OUTER OVER RIGHT SET THEN UNION USING "
    "WHEN WHERE WINDOW YIELD DELETE DETACH REMOVE UNWIND COLLECT FOREACH SKIP UNBOUNDED".split()
)
_TOKEN = re.compile(
    r"\s+|(?P<literal>'(?:''|\\.|[^'\\])*')"
    r'|(?P<identifier>"(?:""|[^"])*"|`(?:``|[^`])*`)'
    r"|(?P<parameter>\$[0-9]+|\$[A-Za-z_][A-Za-z0-9_]*|\x00[0-9]+\x00|[0-9]+(?:\.[0-9]+)?|\?)"
    r"|(?P<word>[A-Za-z_][A-Za-z0-9_]*)|(?P<punct>[(),.=<>!+*/:%\[\]{}|\-])",
    re.DOTALL,
)
_MONGO_PARTS = ("filter", "projection", "sort", "limit", "skip", "pipeline", "updates", "deletes")
_MONGO_STAGES = frozenset({
    "$match", "$group", "$sort", "$limit", "$skip", "$project", "$lookup",
    "$unwind", "$count", "$addFields", "$set", "$unset", "$facet", "$replaceRoot",
})
_ROUTE = re.compile(r"[^A-Za-z0-9_.]")
_current = ContextVar("vector2_query_observer", default=None)


def _operation(statement: str, allowed: frozenset[str]) -> str:
    # Recognize a known verb even when a handwritten statement starts with comments.
    prefix = statement[:4096]
    offset = 0
    while comment := _LEADING.match(prefix, offset):
        offset = comment.end()
    word = _WORD.match(prefix, offset)
    label = word[1].upper() if word else ""
    return label if label in allowed else "statement"


def _template(statement: str, *, raw: bool, cypher: bool = False) -> str | None:
    operation = _operation(statement, _CYPHER if cypher else _SQL)
    if operation in _CONTROL:
        return None
    if raw or operation == "statement" or len(statement) > 4096:
        return operation
    # The generated languages use bound parameters and quoted names. Emit punctuation and
    # reserved words from a fixed list, with no text from a name, literal, or parameter.
    if any(mark in statement for mark in ("--", "/*", "//", "#")):
        return operation
    preview = []
    offset = 0
    while offset < len(statement):
        token = _TOKEN.match(statement, offset)
        if token is None:
            return operation
        offset = token.end()
        kind = token.lastgroup
        if kind is None:
            continue
        if kind == "word":
            word = token[0].upper()
            preview.append(word if word in _KEYWORDS else "?" if word in {"NULL", "TRUE", "FALSE"} else "<id>")
        elif kind == "punct":
            preview.append(token[0])
        else:
            preview.append("<id>" if kind == "identifier" else "?")
        if len(preview) == 64 and offset < len(statement):
            preview.append("…")
            break
    return " ".join(preview)


def _mongo_template(operation: str, command) -> str | None:
    if operation not in _MONGO:
        return None
    parts = [operation, *(name for name in _MONGO_PARTS if name in command)]
    pipeline = command.get("pipeline")
    if isinstance(pipeline, list):
        for stage in pipeline[:8]:
            name = next(iter(stage), "") if isinstance(stage, dict) else ""
            parts.append(name if name in _MONGO_STAGES else "<stage>")
        if len(pipeline) > 8:
            parts.append("…")
    return " ".join(parts)


@dataclass(slots=True)
class QueryCount:
    """The count and a bounded sample of safe summaries for one test context."""

    count: int = 0
    _summaries: list[str] = field(default_factory=list, repr=False)

    @property
    def statements(self) -> tuple[str, ...]:
        """Up to 32 summaries in execution order."""
        return tuple(self._summaries)


class Observer:
    """One app listener's query observer, shared by its driver threads."""

    def __init__(self, *, log: bool = False):
        self._log = log
        self._lock = Lock()
        self._captures: list[QueryCount] = []

    @contextmanager
    def queries(self, at_most: int) -> Iterator[QueryCount]:
        if type(at_most) is not int or at_most < 0:
            raise ValueError("Set at_most to a nonnegative integer.")
        capture = QueryCount()
        with self._lock:
            if len(self._captures) >= _MAX_SCOPES:
                raise RuntimeError("Use at most 16 query assertions at once.")
            self._captures.append(capture)
        try:
            yield capture
        finally:
            with self._lock:
                self._captures = [scope for scope in self._captures if scope is not capture]
        if capture.count > at_most:
            omitted = capture.count - len(capture.statements)
            lines = [f"Expected at most {at_most} database queries, ran {capture.count}."]
            lines.extend(f"{count}x {summary}" for summary, count in Counter(capture.statements).items())
            if omitted:
                lines.append(f"{omitted} more queries")
            raise AssertionError("\n".join(lines))

    def _record(self, route: str, backend: str, operation: str) -> None:
        if not self._log and not self._captures:
            return
        label = f"{_ROUTE.sub('_', route[:128])} {backend} {operation}"
        with self._lock:
            for capture in self._captures:
                capture.count += 1
                if len(capture._summaries) < _MAX_SUMMARIES:
                    capture._summaries.append(label)
        if self._log:
            with suppress(OSError):
                print(f"sql  {label}", flush=True)

    def native_postgres(self, route: str, statement: str) -> None:
        """Receive an observed native statement on its database thread."""
        if (label := _template(statement, raw=False)) is not None:
            self._record(route, "postgres", label)


@asynccontextmanager
async def observing(observer: Observer | None):
    """Set the observer inherited by this server's event loop callbacks."""
    token = _current.set(observer)
    try:
        yield
    finally:
        _current.reset(token)


def observe(backend: str, statement: str, *, raw: bool = False) -> None:
    """Record a database statement for an active Python request."""
    observer = _current.get()
    if observer is None or (request := batch.request()) is None:
        return
    if (label := _template(statement, raw=raw, cypher=backend == "neo4j")) is not None:
        observer._record(request.where, backend, label)


def observe_mongo(operation: str, command) -> None:
    """Record only the names of approved MongoDB commands, fields, and pipeline stages."""
    observer = _current.get()
    if observer is None or (request := batch.request()) is None:
        return
    if (label := _mongo_template(operation, command)) is not None:
        observer._record(request.where, "mongodb", label)


def active() -> bool:
    """Whether driver monitoring is needed during database startup."""
    return _current.get() is not None
