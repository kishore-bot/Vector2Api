"""Bind public event contracts to the durable queue and local streams."""

import asyncio
import inspect
from collections import defaultdict, deque
from collections.abc import Callable
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Annotated
from uuid import UUID, uuid4

from vector2 import _native
from vector2.config.settings import EventSettings
from vector2.core.errors import Overloaded, StartupError
from vector2.core.types import FieldShape, Shape, hints, shape_of
from vector2.core.unit import JOB_MARK, OPERATION_MARK, Range
from vector2.data import batch
from vector2.data.tx import register_after_commit
from vector2.events.api import EVENT_MARK, LISTEN_MARK, MAX_DEPTH, EventError, _active
from vector2.jobs.api import BoundJob, JobArguments, JobMark, _arguments_json, _fingerprint
from vector2.jobs.store import JobStore
from vector2.runtime.flow import Flow
from vector2.runtime.pulse import _during

_Depth = Annotated[int, Range(0, MAX_DEPTH)]
_MAX_DECLARATIONS = 256
_MAX_BUFFER = 32
_MAX_RECEIPTS = 1024
_MAX_ROOM_NAME = 64
_MAX_ROOM_READERS = 8
type _ReaderKey = tuple[type, str | None] | tuple[type, str, str]


@dataclass(frozen=True)
class RelaySettings:
    """Retry budget, per-attempt deadline and concurrency of a broker relay."""

    retries: Annotated[int, Range(0, 20)] = 20
    deadline_seconds: Annotated[float, Range(0.01, 86400)] = 30
    concurrency: Annotated[int, Range(1, 64)] = 1


@dataclass(slots=True)
class _Context:
    bus: "EventBus"
    owner: str
    identifier: str | None
    depth: int
    can_publish: bool
    handler: "_Context | None" = None
    closed: bool = False
    readers: dict[asyncio.Queue, _ReaderKey] | None = None


@dataclass(frozen=True, slots=True)
class _Event:
    owner: str
    shape: Shape

    def decode(self, payload):
        try:
            checked, problems = _native.check(self.shape, payload)
            if not problems:
                return checked
        except Exception:
            pass
        raise EventError("Publish values matching the declared event type within 64 KiB without Secret.")


@dataclass(frozen=True, slots=True)
class _Listener:
    name: str
    owner: type | None
    event_type: type
    method: Callable
    options: JobMark


def _caller():
    request = batch.request()
    return request.caller if request is not None and not request.public else None


def _room_key(event_type: type, tenant: str | None, room: str) -> tuple[type, str, str]:
    if not tenant:
        raise EventError("Use named event rooms from an authenticated tenant handler.")
    if (type(room) is not str or not 1 <= len(room) <= _MAX_ROOM_NAME or not room.isascii()
            or not all(ch.isalnum() or ch in "_-" for ch in room)):
        raise EventError("Use a room name of 1 to 64 ASCII letters, digits, underscores or hyphens.")
    return event_type, tenant, room


def _listeners(cls):
    for name in dir(cls):
        member = inspect.getattr_static(cls, name)
        method = getattr(member, "__func__", member)
        mark = getattr(method, LISTEN_MARK, None)
        if mark is None:
            continue
        where = f"{cls.__name__}.{name}"
        parameters = tuple(inspect.signature(method).parameters.values())
        positional = (inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD)
        if (member is not method or not inspect.iscoroutinefunction(method)
                or hasattr(method, JOB_MARK) or hasattr(method, OPERATION_MARK)
                or len(parameters) != 2 or any(p.kind not in positional for p in parameters)
                or parameters[1].default is not inspect.Parameter.empty):
            raise StartupError(f"{where}: use a separate async listener with one required event argument.")
        types = hints(method, where)
        if types.get("return") is not type(None) or types.get(parameters[1].name) is not mark.event:
            raise StartupError(f"{where}: annotate the event argument with its declared type and return -> None.")
        yield _Listener(f"Event.{where}", cls, mark.event, method, mark.options)


class EventBus:
    """One application's compiled event contracts and worker-local subscriptions."""

    def __init__(self, events, declarations, settings: EventSettings):
        self._events = events
        self._declarations = tuple(declarations)
        self._owners = {item.name: item.owner.__name__ if item.owner else "" for item in declarations}
        self.listeners = {item.name: item.event_type.__name__ for item in declarations}
        publishers = defaultdict(list)
        for event_type, definition in events.items():
            publishers[definition.owner].append(event_type.__name__)
        self.publishers = {owner: tuple(names) for owner, names in publishers.items()}
        self.needs_db = bool(declarations)
        self._queue = None
        self._jobs = defaultdict(list)
        self._readers = defaultdict(set)
        self._reader_count = 0
        self._tenant_readers: dict[str | None, int] = {}
        self._room_readers: dict[tuple[str, str], int] | None = None
        self._settings = settings
        self._receipts = None

    @classmethod
    def build(cls, units, relay=None, *, settings: EventSettings = EventSettings(),
              relay_settings: RelaySettings = RelaySettings()) -> "EventBus | None":
        """Validate each published type and resolve listeners against the app contract."""
        units = tuple(units)
        events = {}
        names = set()
        declarations = []
        for unit in units:
            owner = unit.__name__
            publishes = getattr(unit, "publishes", ())
            if inspect.isroutine(publishes):
                publishes = ()
            if not isinstance(publishes, tuple):
                raise StartupError(f"{owner}.publishes must be a tuple of @event classes.")
            for event_type in publishes:
                if not isinstance(event_type, type) or not vars(event_type).get(EVENT_MARK):
                    raise StartupError(f"{owner}.publishes requires classes declared with @event.")
                name = event_type.__name__
                if name in names:
                    raise StartupError(f"Event {name} is declared more than once. Give each event a single owner and name.")
                names.add(name)
                if len(names) > _MAX_DECLARATIONS:
                    raise StartupError("Declare up to 256 event types per app.")
                shape = shape_of(event_type, name)
                try:
                    _fingerprint(shape, name)
                except StartupError:
                    raise StartupError(f"{name}: event payloads cannot use Secret. Read secrets in the listener.") from None
                envelope = Shape("object", build=dict, fields=(
                    FieldShape("event", shape, True),
                    FieldShape("event_id", shape_of(UUID, name), True),
                    FieldShape("depth", shape_of(_Depth, name), True),
                ))
                events[event_type] = _Event(owner, envelope)
            declarations.extend(_listeners(unit))
            if len(declarations) > _MAX_DECLARATIONS:
                raise StartupError("Declare up to 256 event listeners per app.")
        if events and len({unit.__name__ for unit in units}) != len(units):
            raise StartupError("Give each unit a distinct name when the app declares events.")
        for item in declarations:
            if item.event_type not in events:
                raise StartupError(f"{item.name}: add {item.event_type.__name__} to its owning unit's publishes tuple.")
        if relay is not None:
            send = getattr(relay, "send", None)
            if not inspect.iscoroutinefunction(send):
                raise StartupError("Provide an EventRelay with async send(event_id, event).")
            options = JobMark(relay_settings.retries, relay_settings.deadline_seconds,
                              relay_settings.concurrency, 0, None, None, relay=True)
            declarations.extend(
                _Listener(f"Event.Relay.{event_type.__name__}", None, event_type, send, options)
                for event_type in events
            )
        if len(declarations) > _MAX_DECLARATIONS:
            raise StartupError("Declare up to 256 listeners per app including broker relays.")
        if len({item.name for item in declarations}) != len(declarations):
            raise StartupError("Event listener names must be unique including broker relays.")
        return cls(events, declarations, settings) if events else None

    def bind(self, queue, units: dict[type, object]) -> dict[str, BoundJob]:
        """Compile runnable listener jobs using the same store and runner as ordinary jobs."""
        self._queue = queue
        jobs = {}
        for item in self._declarations:
            job = BoundJob(item.name, self._adapter(item), item.options, units.get(item.owner), queue)
            self._jobs[item.event_type].append(job)
            jobs[item.name] = job
        return jobs

    def _adapter(self, item):
        async def deliver(unit, event, event_id, depth):
            identifier = str(event_id)
            with self._scope(self._owners[item.name], identifier, depth), _during("event"):
                if item.owner is None:
                    await item.method(identifier, event)
                else:
                    await item.method(unit, event)

        deliver.__annotations__ = {"event": item.event_type, "event_id": UUID, "depth": _Depth, "return": None}
        return deliver

    def context(self, where, *, can_publish=True):
        """Install the owning unit while invoking one operation or job."""
        owner = where.__name__ if isinstance(where, type) else self._owners.get(where, where.split(".", 1)[0])
        active = _active.get()
        if active is not None and active.bus is self:
            handler = active if active.closed else active.handler or active
            return self._scope(owner, active.identifier, active.depth,
                               can_publish=can_publish and active.can_publish, handler=handler)
        return self._scope(owner, can_publish=can_publish)

    @contextmanager
    def _scope(self, owner, identifier=None, depth=-1, *, can_publish=True, handler=None):
        frame = _Context(self, owner, identifier, depth, can_publish, handler)
        token = _active.set(frame)
        try:
            yield
        finally:
            frame.closed = True
            if frame.readers:
                for reader, key in frame.readers.items():
                    reader.shutdown(immediate=True)
                    self._detach(key, reader)
                frame.readers.clear()
            _active.reset(token)

    async def publish(self, frame, value, room):
        if not frame.can_publish:
            raise EventError("Publish events from a command, job, or event listener.")
        event_type = type(value)
        definition = self._events.get(event_type)
        if definition is None or definition.owner != frame.owner:
            raise EventError("Publish an @event type declared in this unit's publishes tuple.")
        depth = frame.depth + 1
        if depth > MAX_DEPTH:
            raise EventError(f"Event chains can reach depth {MAX_DEPTH}. Break the listener publish cycle.")
        caller = _caller()
        tenant = caller.tenant if caller else None
        key = (event_type, tenant) if room is None else _room_key(event_type, tenant, room)
        identifier = str(uuid4())
        try:
            payload = _arguments_json({"event": value, "event_id": identifier, "depth": depth})
        except JobArguments:
            raise EventError("Publish values matching the declared event type within 64 KiB without Secret.") from None
        definition.decode(payload)
        if jobs := self._jobs.get(event_type):
            db, offset = self._queue()
            await JobStore(db).enqueue_listeners(
                jobs, payload, tenant=tenant, user_id=caller.user_id if caller else None, offset=offset,
                limited=caller is not None and caller._limited,
            )
        register_after_commit(lambda: self._delivered(key, identifier, payload))
        return identifier

    def _delivered(self, key, identifier, payload):
        if self._receipts is not None:
            self._receipts.append((identifier, key[0].__name__))
        for reader in self._readers.get(key, ()):
            try:
                reader.put_nowait(payload)
            except (asyncio.QueueFull, asyncio.QueueShutDown):
                pass

    def live(self, frame, event_type, buffer, room):
        if not isinstance(event_type, type) or event_type not in self._events:
            raise EventError("Choose a published @event type for live_events().")
        if type(buffer) is not int or not 1 <= buffer <= _MAX_BUFFER:
            raise EventError(f"Set live_events buffer to an integer from 1 to {_MAX_BUFFER}.")
        caller = _caller()
        tenant = caller.tenant if caller else None
        key = (event_type, tenant) if room is None else _room_key(event_type, tenant, room)
        room_key = key[1:] if len(key) == 3 else None
        handler = frame.handler or frame

        async def read():
            if handler.closed:
                raise EventError("Read live_events() inside the active unit handler.")
            if self._reader_count >= self._settings.live_readers:
                raise Overloaded("This worker has too many live event readers. Retry later.")
            tenant_count = self._tenant_readers.get(tenant, 0)
            if tenant_count >= self._settings.live_readers_per_tenant:
                raise Overloaded("This tenant has too many live event readers. Retry later.")
            if room_key is not None:
                rooms = self._room_readers
                count = rooms.get(room_key, 0) if rooms is not None else 0
                cap = max(1, min(_MAX_ROOM_READERS, self._settings.live_readers_per_tenant // 2))
                if count >= cap:
                    raise Overloaded("This room has too many live event readers. Retry later.")
                if rooms is None:
                    rooms = self._room_readers = {}
                rooms[room_key] = count + 1
            reader = asyncio.Queue(buffer)
            self._readers[key].add(reader)
            if handler.readers is None:
                handler.readers = {}
            attached = handler.readers
            attached[reader] = key
            self._reader_count += 1
            self._tenant_readers[tenant] = tenant_count + 1
            try:
                while not handler.closed:
                    payload = await reader.get()
                    if not handler.closed:
                        yield self._events[event_type].decode(payload)["event"]
            except asyncio.QueueShutDown:
                return
            finally:
                if attached.pop(reader, None) is not None:
                    self._detach(key, reader)

        return Flow(read)

    def _detach(self, key, reader):
        self._reader_count -= 1
        tenant = key[1]
        if self._tenant_readers[tenant] == 1:
            del self._tenant_readers[tenant]
        else:
            self._tenant_readers[tenant] -= 1
        if len(key) == 3:
            room = key[1:]
            rooms = self._room_readers
            assert rooms is not None
            if rooms[room] == 1:
                del rooms[room]
                if not rooms:
                    self._room_readers = None
            else:
                rooms[room] -= 1
        self._readers[key].remove(reader)
        if not self._readers[key]:
            del self._readers[key]

    def enable_receipts(self):
        """Capture up to 1,024 committed event IDs for TestApp."""
        self._receipts = deque(maxlen=_MAX_RECEIPTS)

    def disable_receipts(self):
        """Release TestApp publication records when the test app closes."""
        self._receipts = None

    @property
    def receipts(self) -> tuple[dict[str, str], ...]:
        """Snapshot the committed event IDs and names without payloads."""
        return tuple({"id": identifier, "event": name} for identifier, name in self._receipts or ())
