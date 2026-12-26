"""Request-local identity, reference prefetch and coalescing of primary-key reads."""

import asyncio
import contextlib
import contextvars
import functools
import logging
import uuid
from collections import OrderedDict

_LIMIT = 1000
_CAP = 4096
_TYPES = {"bigint": int, "text": str, "uuid": uuid.UUID}
_request = contextvars.ContextVar("vector2_reads", default=None)
log = logging.getLogger("vector2")


class _Request:
    def __init__(self, where, caller, public, warned):
        self.where = where
        self.caller = caller
        self.public = public
        self.warned = warned
        self.state = None
        self.closed = False
        self.streaming = False
        # Model to condition: the rows that the rules of the route let the caller see. See `only.py`.
        self.only = None


def handler(call, where, caller_at, public, extra, replica=False, streaming=False):
    """Wrap database routes inside the retry loop so each attempt starts clean."""
    warned = set()

    @functools.wraps(call)
    async def invoke(*args):
        caller = None if caller_at is None else args[caller_at]
        request = _Request(where, caller, public, warned)
        request.replica = replica
        request.streaming = streaming
        token = _request.set(request)
        try:
            if extra:
                # A stream sink always follows the final injected argument.
                args = (*args[:-2], args[-1]) if streaming else args[:-1]
            return await call(*args)
        finally:
            request.closed = True
            request.state = None
            _request.reset(token)
    return invoke


@contextlib.contextmanager
def caller_request(caller):
    """A request of `caller` for code that is not a database route, such as a raw
    file route. `Storage` takes the tenant from it. Nothing else is set up."""
    req = _Request("caller", caller, caller is None, set())
    token = _request.set(req)
    try:
        yield
    finally:
        req.closed = True
        _request.reset(token)


@contextlib.contextmanager
def _again(old):
    made = _Request(old.where, old.caller, old.public, old.warned)
    made.replica, made.only, made.streaming = getattr(old, "replica", False), old.only, True
    token = _request.set(made)
    try:
        yield
    finally:
        made.closed = True
        _request.reset(token)


def later():
    """Keeps the running request for code that runs after it, such as a streamed
    body. `with resume():` puts its caller, tenant and `only` rules back."""
    old = request()
    return contextlib.nullcontext if old is None else functools.partial(_again, old)


def request():
    """The current database route, while it is still active."""
    req = _request.get()
    return req if req and not req.closed else None


def state():
    """Allocate the bounded maps only on the first ORM read."""
    from vector2.data.tenant import is_unscoped

    req = request()
    if req is None or req.streaming or is_unscoped():
        return None
    if req.state is None:
        req.state = _State(req)
    return req.state


def clear():
    """Detach in-flight reads from subsequent loads, including after rollback."""
    req = request()
    if req and req.state:
        req.state.generation += 1
        req.state.rows.clear()
        req.state.refs.clear()
        req.state.pending.clear()
        req.state.unread.clear()
        req.state.unread_rows = 0


class _State:
    def __init__(self, req):
        self.req = req
        self.rows = OrderedDict()
        self.refs = OrderedDict()
        self.pending = {}
        self.unread = []
        self.unread_rows = 0
        self.generation = 0
        self.waiters = 0

    def remember(self, db, handle, meta, rows, generation, tenant=None):
        """Keep rows for a later `find`. Most requests never ask, so the maps wait until then."""
        if generation != self.generation or not rows:
            return
        self.unread.append((db, handle, meta, tuple(rows), tenant))
        self.unread_rows += len(rows)
        if self.unread_rows > _CAP:
            self._settle()

    def _settle(self):
        unread, self.unread, self.unread_rows = self.unread, [], 0
        for read in unread:
            self._index(*read)

    def _index(self, db, handle, meta, rows, tenant):
        for row in rows:
            key = getattr(row, meta.key.name)
            self._put(self.rows, (db, handle, meta.cls, tenant, key), row)
        for column in meta.columns.values():
            if not column.ref:
                continue
            target = meta.target(column)
            group = (db, handle, target.cls, tenant if target.tenant_name else None)
            keys = {}
            for row in rows:
                key = getattr(row, column.name)
                if key is not None:
                    keys[key] = None
                if len(keys) == _LIMIT:
                    self._group(group, meta.cls, keys)
                    keys = {}
            self._group(group, meta.cls, keys)

    def _group(self, group, source, keys):
        for key in keys:
            identity = (*group, key)
            previous = self.refs.pop(identity, None)
            if previous:
                previous[1].pop(key, None)
            self.refs[identity] = (source, keys)
            if len(self.refs) > _CAP:
                evicted, (_, group) = self.refs.popitem(last=False)
                group.pop(evicted[-1], None)

    @staticmethod
    def _put(mapping, key, value):
        mapping[key] = value
        mapping.move_to_end(key)
        if len(mapping) > _CAP:
            mapping.popitem(last=False)

    async def find(self, db, handle, meta, key, tenant):
        self._settle()
        group = (db, handle, meta.cls, tenant)
        identity = (*group, key)
        if identity in self.rows:
            return self.rows[identity]
        load = self.pending.get(group)
        if load is None or (key not in load.keys and len(load.keys) == _LIMIT):
            load = _Load(self, group, meta)
            self.pending[group] = load
        load.keys[key] = None
        if identity in self.refs:
            source, keys = self.refs[identity]
            for other in keys:
                if len(load.keys) == _LIMIT:
                    break
                if (*group, other) not in self.rows:
                    load.keys[other] = None
            if len(keys) > 1 and not self.req.warned:
                self.req.warned.add(True)
                log.warning("%s: N+1 from %s to %s. Load related keys together with scope()",
                            self.req.where, source.__name__, meta.cls.__name__)
        self.waiters += 1
        load.waiters += 1
        try:
            result = await asyncio.shield(load.task)
            return result.get(key)
        finally:
            self.waiters -= 1
            load.waiters -= 1
            if not load.waiters and not load.task.done():
                load.detach()
                load.task.cancel()


def eligible(meta, key):
    """Only coalesce exact key types. Let the normal binder reject invalid values."""
    return type(key) is _TYPES[meta.key.sql_type]


def numbered(meta):
    """Whether the database counts the keys, so that a later row has a higher one."""
    return meta.key.sql_type == "bigint"


class _Load:
    def __init__(self, state, group, meta):
        self.state = state
        self.group = group
        self.generation = state.generation
        self.keys = {}
        self.waiters = 0
        self.task = asyncio.create_task(self._fetch(meta), eager_start=False)

    def detach(self):
        if self.state.pending.get(self.group) is self:
            del self.state.pending[self.group]

    async def _fetch(self, meta):
        from vector2.data.database.conditions import _tenant_and
        from vector2.data.model import quoted

        self.detach()
        db, handle, _, tenant = self.group
        sql = f"SELECT {meta.names} FROM {quoted(meta.table)} WHERE {quoted(meta.key.name)} = ANY($1)"
        values = [tuple(self.keys)]
        sql += _tenant_and(meta, tenant, values)
        rows, _ = await db._read(sql, values, meta.reader)
        self.state.remember(db, handle, meta, rows, self.generation, tenant)
        return {getattr(row, meta.key.name): row for row in rows}
