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
from vector2._engine import module_ask, remote_asker, remote_asker_end, remote_scope
from vector2._flows import scope as sending
from vector2._loop import asker, carried, release, running
from vector2._scopes import gathering

log = logging.getLogger("vector2")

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


async def send(call, body):
    """One method of a contract of another service."""
    if call.writes and gathering.get():
        raise errors.VectorError(
            "together() takes reads: a @command of a contract has a transaction of its own. Await it alone."
        )
    box = carried.get()
    held = None if box is None else box[0]
    rights = _rights.held()
    if held is None or (rights is not None and rights.refuse is not None):
        raise RuntimeError(
            f"{call.contract}.{call.method} is in the service {call.service}, and here there is no caller to "
            "send along. Call it from a route or from work, not from a @state or a start hook."
        )
    tag, tenant, user, permissions, until, depth = held
    seconds = -until if until < 0 else until - asyncio.get_running_loop().time()
    left = max(0, int(seconds * 1000))
    code, message, answer = await module_ask("remote.call/1", (
        call.service, call.contract, call.method, call.writes,
        tag, tenant, user, list(permissions), left, depth + 1, body,
    ))
    if code:
        raise _raised(code, message)
    return call.answer(answer)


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


async def _take(objects, access, ruled, events):
    tasks = {}
    try:
        while (item := await module_ask("remote.next/1", ())) is not None:
            if item[0] == "cancel":
                if (task := tasks.get(item[1])) is not None:
                    task.cancel()
                continue
            number = item[1]
            # A context of its own: nothing of this loop belongs to the call.
            task = asyncio.create_task(_serve(objects, access, ruled, events, *item[1:]),
                                       context=contextvars.Context())
            tasks[number] = task
            task.add_done_callback(lambda _, number=number: tasks.pop(number, None))
        # The stop: what runs ends by itself, within its deadline.
        if tasks:
            await asyncio.wait(list(tasks.values()))
    finally:
        for task in list(tasks.values()):
            task.cancel()


async def _serve(objects, access, ruled, events, number, contract, method, tag, tenant, user, permissions,
                 left_ms, depth, body, writes):
    """One verified call of another service. It enters as a local call of a
    contract does, for the tenant, the rules and the caller that it names."""
    code, message, answer, ran = "", "", b"", False
    permissions = tuple(permissions)
    until = asyncio.get_running_loop().time() + left_ms / 1000
    held, box, sent = [tenant or None], [None], None
    # Without it, modules would take the call for the app's own work.
    who = None
    running.set(held)
    # What a call that goes on from here says: never more than what arrived.
    onward = [(tag, tenant, user, permissions, until, depth)]
    carried.set(onward)
    try:
        if user or tenant:
            who = remote_asker(tenant, user, list(permissions), left_ms / 1000, depth)
            asker.set(who)
        if ruled:
            box[0] = _rights_of(access, tag, user, permissions, f"{contract}.{method}")
            _rights.current.set(box)
        target = objects[contract]
        try:
            values = target._incoming(method, body)
        except TypeError as error:
            raise errors.Invalid(str(error)) from error
        sent = remote_scope(tenant, user) if events else None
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
    except errors.VectorError as error:
        code, message = _kind(error), str(error)
    except TimeoutError:
        code, message = "E_UNCERTAIN" if writes else "E_DEADLINE", "the call took longer than what was left of the deadline"
    except Exception:
        log.error("%s.%s failed for another service", contract, method, exc_info=True)
        # After the method and its commit, a failure must not look like nothing happened.
        code = "E_UNCERTAIN" if writes and ran else "E_INTERNAL"
        message = "the call failed; the traceback is in the log of that service"
    finally:
        if sent is not None:
            sent.end()
        if who is not None:
            remote_asker_end(who)
        release(held)
        box[0] = onward[0] = None
    await module_ask("remote.done/1", (number, code, message, answer))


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
