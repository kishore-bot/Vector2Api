"""Calls between the services of a split app (`vector2 run --service NAME`).
Only a service loads this. The module `remote` does the network, the
certificates and the checks; here is what only Python can do: run the method of
another service's call in its own scope, and wait for an answer."""

import asyncio
import contextlib
import contextvars
import inspect
import json
import logging

from vector2 import _rights, errors
from vector2._engine import (
    flow_with,
    module_ask,
    module_flow,
    remote_asker,
    remote_asker_end,
    remote_scope,
    remote_served,
)
from vector2._flows import scope as sending
from vector2._late import ready
from vector2._loop import asker, carried, release, running
from vector2._scopes import gathering

log = logging.getLogger("vector2")

# How long cancelled calls may clean up.
_CLEANUP = 5

# Only the classes that write a code of their own.
_ERRORS = {
    one.code: one
    for one in vars(errors).values()
    if isinstance(one, type) and issubclass(one, errors.VectorError) and "code" in vars(one)
}


def _kind(error):
    """`CODE module:Class`: the class of the app, and the code of the built-in
    class it comes from, for a caller that does not have the class."""
    cls = type(error)
    base = next(one for one in cls.__mro__ if one.__module__ == errors.__name__ and "code" in vars(one))
    name = f"{cls.__module__}:{cls.__qualname__}"
    return f"{base.code} {name}" if name.isascii() and name.isprintable() else base.code


def _raised(kind, message):
    """The same class as in the other service. It is looked for among the errors
    that are loaded here; nothing is imported because a peer said so."""
    code, _, name = kind.partition(" ")
    found, seen = [errors.VectorError], _ERRORS.get(code, errors.VectorError)
    while found:
        cls = found.pop()
        if f"{cls.__module__}:{cls.__qualname__}" == name:
            seen = cls
            break
        found.extend(cls.__subclasses__())
    # An app's class may have its own __init__; the message is all that travels.
    error = seen.__new__(seen)
    Exception.__init__(error, message)
    return error


def _asked(call, body):
    """What `remote.call/1` and `remote.flow/1` take for one call."""
    box = carried.get()
    held = None if box is None else box[0]
    rights = _rights.held()
    if held is None or (rights is not None and rights.refuse is not None):
        raise RuntimeError(
            f"{call.contract}.{call.method} is in the service {call.service}, and here there is no caller to "
            "send along. Call it from a route or from work, not from a @state or a start hook."
        )
    tag, tenant, user, permissions, until, depth, trace = held
    seconds = -until if until < 0 else until - asyncio.get_running_loop().time()
    left = max(0, int(seconds * 1000))
    return (call.service, call.contract, call.method, call.writes,
            tag, tenant, user, list(permissions), left, depth + 1, body, trace)


async def send(call, body):
    """One method of a contract of another service."""
    if call.writes and gathering.get():
        raise errors.VectorError(
            "together() and scope() take only reads: a @command of a contract has a transaction of its own. Await it alone."
        )
    asked = _asked(call, body)
    if call.flows:
        reading = RemoteFlow(call, module_flow("remote.flow/1", asked))
        # It ends with the request, like a flow of a contract in this process.
        if type(held := running.get()) is list:
            held.append(reading)
        return reading
    code, message, answer = await module_ask("remote.call/1", asked)
    if code:
        raise _raised(code, message)
    return call.answer(answer)


class RemoteFlow:
    """The flow that a method of another service answers. Only its end frame is
    an end: a flow that was cut raises."""

    remote = True

    def __init__(self, call, flow):
        self._call, self._flow, self._fault, self._ended = call, flow, None, False

    def __aiter__(self):
        return self

    async def __anext__(self):
        if self._flow is None:
            if self._ended:
                raise StopAsyncIteration
            raise self._fault or errors.Unavailable("this flow is closed")
        try:
            item = await anext(self._flow)
        except StopAsyncIteration:
            raise self._failed(errors.Unavailable(f"the flow of {self._call.service} was cut")) from None
        except Exception as error:
            raise self._failed(error) from None
        kind, text = item[:1], item[1:]
        if kind == "i":
            try:
                return self._call.item(text.encode())
            except Exception as error:
                raise self._failed(error) from None
        if kind == ".":
            self._ended = True
            self.close()
            raise StopAsyncIteration
        name, _, message = text.partition("\n")
        raise self._failed(_raised(name, message))

    def _failed(self, error):
        self._fault = error
        self.close()
        return error

    def map(self, function):
        return flow_with(self, "map", function)

    def filter(self, function):
        return flow_with(self, "filter", function)

    def debounce(self, seconds):
        return flow_with(self, "debounce", seconds)

    def close(self):
        """Ends the flow: the other service stops its method."""
        if (flow := self._flow) is not None:
            self._flow = None
            flow.close()

    async def aclose(self):
        self.close()


async def start(app, part):
    """Opens the listener for services, and runs what arrives on it."""
    name, services, objects, described, allowed, events = part
    access, ruled = app._access
    try:
        await module_ask("remote.start/1", (name, services, described, _access_text(access), allowed))
    except Exception as error:
        raise errors.StartupError(f"the service {name} cannot start: {error}") from error
    taking = asyncio.create_task(_take(objects, access, ruled, events))
    taking.add_done_callback(_ended)
    return taking


def _ended(taking):
    if not taking.cancelled() and (error := taking.exception()) is not None:
        log.error("this service takes no calls of other services any more", exc_info=error)


async def stop(taking):
    """At the stop, before the providers and modules close: waits for the calls it cancels."""
    taking.cancel()
    await asyncio.wait([taking])


async def _take(objects, access, ruled, events):
    tasks, flows = {}, set()
    try:
        while (item := await module_ask("remote.next/1", ())) is not None:
            if item[0] == "cancel":
                if (task := tasks.get(item[1])) is not None:
                    task.cancel()
                continue
            number = item[1]
            serve = _serve_flow if item[0] == "flow" else _serve
            # A context of its own: nothing of this loop belongs to the call.
            task = asyncio.create_task(serve(objects, access, ruled, events, *item[1:]),
                                       context=contextvars.Context())
            if item[0] == "flow":
                flows.add(task)
                task.add_done_callback(flows.discard)
            tasks[number] = task
            task.add_done_callback(lambda _, number=number: tasks.pop(number, None))
        # The stop: what runs ends by itself, within its deadline. A flow has
        # none, and the module has told its reader that the service stops.
        for task in list(flows):
            task.cancel()
        if tasks:
            await asyncio.wait(list(tasks.values()))
    finally:
        if cut := list(tasks.values()):
            for task in cut:
                task.cancel()
            await asyncio.wait(cut, timeout=_CLEANUP)


@contextlib.asynccontextmanager
async def _entered(objects, access, ruled, events, contract, method, tag, tenant, user, permissions,
                   left_ms, depth, body, served, flows):
    """One verified call of another service. It enters as a local call of a
    contract does, for the tenant, the rules and the caller that it names.
    `flows`: what it does later has the time of a stream."""
    permissions = tuple(permissions)
    seconds = left_ms / 1000
    until = asyncio.get_running_loop().time() + seconds
    held, box, sent = [tenant or None], [None], None
    # Without it, modules would take the call for the app's own work.
    who = None
    running.set(held)
    # What a call that goes on from here says: never more than what arrived.
    onward = [(tag, tenant, user, permissions, -seconds if flows else until, depth, served.trace)]
    carried.set(onward)
    try:
        if user or tenant:
            who = remote_asker(tenant, user, list(permissions), -1.0 if flows else seconds, depth)
            asker.set(who)
        if ruled:
            box[0] = _rights_of(access, tag, user, permissions, f"{contract}.{method}")
            _rights.current.set(box)
        elif _rights.audited[0]:
            # No rules here, but the audit log of this service needs the caller.
            box[0] = _rights.Rights((), user or None, permissions)
            _rights.current.set(box)
        target, late = objects[contract]
        if late is not None:
            async with asyncio.timeout(seconds):
                await ready(late)
        try:
            values = target._incoming(method, body)
        except TypeError as error:
            raise errors.Invalid(str(error)) from error
        sent = remote_scope(tenant, user) if events else None
        yield target, values, sent, until
    finally:
        if sent is not None:
            sent.end()
        if who is not None:
            remote_asker_end(who)
        release(held)
        box[0] = onward[0] = None


# What Pulse counts as a failure: a fault here, not a refusal. A record that is
# never finished, because who asked left, says cancelled.
_FAULTS = ("E_INTERNAL", "E_UNCERTAIN")


def _fault(error, contract, method, writes, ran):
    """The code and the message for the service that asked."""
    if isinstance(error, errors.VectorError):
        return _kind(error), str(error)
    if isinstance(error, TimeoutError):
        return ("E_UNCERTAIN" if writes else "E_DEADLINE"), "the call took longer than what was left of the deadline"
    log.error("%s.%s failed for another service", contract, method, exc_info=error)
    # After the method and its commit, a failure must not look like nothing happened.
    code = "E_UNCERTAIN" if writes and ran else "E_INTERNAL"
    return code, "the call failed; the traceback is in the log of that service"


async def _serve(objects, access, ruled, events, number, contract, method, tag, tenant, user, permissions,
                 left_ms, depth, body, writes, trace, _idle_ms):
    code, message, answer, ran = "", "", b"", False
    served = remote_served(trace, f"{contract}.{method}")
    try:
        async with _entered(objects, access, ruled, events, contract, method, tag, tenant, user, permissions,
                            left_ms, depth, body, served, False) as (target, values, sent, until):
            async with asyncio.timeout_at(until):
                async with contextlib.AsyncExitStack() as stack:
                    if sent is not None:
                        stack.push(sent)
                        sending.set(sent)
                    result = await getattr(target, method)(**values)
                    if sent is not None:
                        sent.returned()
            ran = True
            answer = target._outgoing(method, result)
    except Exception as error:
        code, message = _fault(error, contract, method, writes, ran)
    served.finish(code.partition(" ")[0] in _FAULTS)
    await module_ask("remote.done/1", (number, code, message, answer))


_END = object()


async def _serve_flow(objects, access, ruled, events, number, contract, method, tag, tenant, user, permissions,
                      left_ms, depth, body, writes, trace, idle_ms):
    """A method that answers a flow. The deadline holds until the first item;
    after it, only the time without an item counts. `remote.item/1` waits while
    the reader is behind, and says when nobody reads any more."""
    code = message = ""
    served = remote_served(trace, f"{contract}.{method}")
    try:
        async with _entered(objects, access, ruled, events, contract, method, tag, tenant, user, permissions,
                            left_ms, depth, body, served, True) as (target, values, sent, until):
            async with contextlib.AsyncExitStack() as stack:
                if sent is not None:
                    stack.push(sent)
                    sending.set(sent)
                async with asyncio.timeout_at(until):
                    reading = await getattr(target, method)(**values)
                    item = await anext(reading, _END)
                if sent is not None:
                    sent.returned()
                while item is not _END:
                    if not await module_ask("remote.item/1", (number, target._item(method, item))):
                        return
                    async with asyncio.timeout(idle_ms / 1000):
                        item = await anext(reading, _END)
    except TimeoutError:
        code, message = "E_DEADLINE", "the method gave no item for too long"
    except Exception as error:
        code, message = _fault(error, contract, method, writes, False)
    served.finish(code.partition(" ")[0] in _FAULTS)
    await module_ask("remote.end/1", (number, code, message))


def _rights_of(access, tag, user, permissions, method):
    """For whom the `@db` calls of this call run, in an app with rules. The sets
    are looked up here: their numbers belong to one process."""
    if tag == "own":
        sets = ()
    elif tag == "none":
        return _rights.no_caller(method)
    elif tag.startswith("route:"):
        from vector2.roles._plan import sets as sets_of

        sets = sets_of(access, tag.removeprefix("route:") or None)
    else:
        # Never every row because nobody said which rule counts.
        raise errors.Forbidden("the call does not say whose rules count")
    return _rights.Rights(sets, user or None, permissions)


def _access_text(access):
    """`Access(roles=..., rules=...)` as text. It must be the same everywhere."""
    if access is None:
        return ""
    roles = []
    for role in access.roles:
        can = set()
        for base in role.__mro__:
            own = vars(base).get("can", ())
            can.update((own,) if isinstance(own, str) else own)
        roles.append([role.name, sorted(map(str, can))])
    rules = [[rule.__name__, sorted(map(str, rule.__vector_rule__)), inspect.getsource(rule)]
             for rule in access.rules]
    return json.dumps([sorted(roles), sorted(rules)])
