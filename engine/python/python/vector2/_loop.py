"""The part of the engine that has to be Python, because only Python can wait:
`await`, `async with` and `async for`. What is made, called and answered is
decided in Rust."""

import asyncio
import contextlib
import contextvars
import logging
import os
import signal
import sys

from vector2 import _logs, _rights
from vector2._engine import Flow, FlowReading, ModuleFlow
from vector2._flows import scope as sending
from vector2._scopes import allowed, gathering, plain, surrounded
from vector2.errors import DeadlineExceeded, StartupError, VectorError
from vector2.hooks import Call

log = logging.getLogger("vector2")

# How long cancelled handlers may clean up.
_CLEANUP = 5
# How long a module has to answer its `prepare` or `ready` service.
_MODULE_START = 30
# The least time the modules get at a stop to end their own work.
_STOP_LEAST = 2
# A stream without an item for so long starts its answer, so the client knows.
_OPEN_AFTER = 1
_WINDOWS = sys.platform == "win32"

# A module adds itself to these when it is imported; the engine imports no module.
# Each `on_open(units)` runs at every start, when the modules are open.
on_open = []
# `@command(once=True)`: the database module says how. `once_prepare(commands)` runs
# before `on_open`, and `once_claim(once)` inside the transaction of the command.
once_prepare = []
once_claim = []
# `@command(lock=)`: `lock_check(commands, refusal)` at every start and in
# `vector2 check`, and `lock_scope(name)` in the scope of such a command.
lock_check = []
lock_scope = []
# Each `on_serve()` runs when an app is served, after the modules said `ready`;
# not for a command that only opens the modules.
on_serve = []
# Each `on_end()` runs when a served app stops, before the modules close.
on_end = []
# Each `around(tenant, writes, rights)` is an async context manager; `writes` is True
# for a command, False for a query (it only reads) and None for a stream. `rights` are
# the `vector2._rights.Rights` of what runs, None in an app without rules with `only`.
# It is entered around the handlers of units that call a module (see `Steps.wraps`).
around = []
# The asker of the request that runs here: the verified caller, for the modules that
# say `caller = true`. None outside such a request, and in every app without one.
asker = contextvars.ContextVar("vector2_asker", default=None)
# A list with the tenant of the running request, for the contracts that it calls.
# It is emptied when the request ends, so a task left behind has no tenant.
running = contextvars.ContextVar("vector2_running", default=(None,))
# In a service of a split app: a list with what a call to another service says,
# `(tag, tenant, user, permissions, until, depth, traceparent)`, emptied when the request ends.
carried = contextvars.ContextVar("vector2_carried", default=None)
# What the module calls the work that runs here, the same over all its tries.
work_id = contextvars.ContextVar("vector2_work_id", default=None)


async def _make(steps, stack):
    """Waits for the values that need it, and opens those that are closed later."""
    while (waits := steps.advance()) is not None:
        how, made = waits
        if how == 1:
            made = await made
        elif how == 2:
            made = stack.enter_context(contextlib.contextmanager(lambda made=made: made)())
        else:
            made = await stack.enter_async_context(contextlib.asynccontextmanager(lambda made=made: made)())
        steps.keep(made)


def open_app(app):
    """What modules prepare when the app starts, for the server and for a command."""
    commands = app._once()
    if commands and not once_prepare:
        raise StartupError(f"{commands[0][1]} has once=True, which needs a database module. Remove once=True.")
    for hook in once_prepare:
        hook(commands, app._once_hours)
    check_locks(app)
    for hook in on_open:
        hook(app._units())


def check_locks(app):
    """Refuses a `lock=` that no database would hold. `vector2 check` asks it too."""
    commands = app._locked()
    if commands and not lock_check:
        raise StartupError(f"{commands[0][1]} has lock=, which needs a database module. Remove lock=.")
    for hook in lock_check:
        hook(commands, app._lock_refusal)


async def scoped(steps, sink):
    """Makes the values of one request, runs its handler and closes them."""
    holder = steps.asker
    token = None if holder is None else asker.set(holder)
    # For the whole request: the providers, guards and contracts too.
    rights = steps.rights
    box_of_rights = None if rights is None else [rights]
    ruled = None if rights is None else _rights.current.set(box_of_rights)
    ended = False
    # The error of a commit, for the case that a provider keeps it to itself.
    lost = []
    tenant = [steps.tenant] if steps.calls else None
    before = None if tenant is None else running.set(tenant)
    onward = None
    if tenant is not None and (carry := steps.carry) is not None:
        tag, its_tenant, user, permissions, left, depth, trace = carry
        # Negative: the time of each call, for a stream or a session.
        until = left if left < 0 else asyncio.get_running_loop().time() + left
        onward = [(tag, its_tenant, user, permissions, until, depth, trace)]
        carried.set(onward)
    # The events: their tenant, and what a command holds until it has committed.
    box = steps.sending
    outer = None if box is None else sending.set(box)
    try:
        hooks = steps.hooks
        if hooks is not None:
            call = Call(hooks.handler, hooks.method, hooks.path, steps.caller, *steps.sent)
            # Before anything is made for the request.
            await allowed(hooks.guards, call, around if steps.wraps else (), steps.tenant, rights)
        if sink is None and steps.plain and len(around) == 1:
            return await plain(steps, around[0](steps.tenant, steps.writes, rights))
        async with contextlib.AsyncExitStack() as stack:
            if steps.early:
                # A query writes nothing, also not in one of its providers.
                await _enter(stack, steps.tenant, False, rights)
            await _make(steps, stack)
            if box is not None:
                # Before the modules, so it ends after them and sees their commit.
                stack.push(box)
            kept = keep = entry = None
            if steps.wraps:
                # Ends right after the modules. It only looks: None never stops an error.
                stack.push(lambda kind, error, trace: None if error is None else lost.append(error))
                # Entered last, so it ends before the values of the request are closed.
                await _enter(stack, steps.tenant, steps.writes, rights)
                if (lock := steps.lock) is not None:
                    # Before anything opens the transaction of the command.
                    lock_scope[0](lock)
                if (once := steps.once) is not None:
                    # First in the transaction: a second request with the key waits here.
                    kept, keep, entry = await once_claim[0](once)
                # The rules of the route, in the scope and transaction of the handler. A
                # request that ran before is not asked: its row may be gone by now.
                if kept is None and (check := steps.rules()) is not None:
                    await check
            passes = False
            if kept is not None:
                result = steps.replay(kept, entry)
            else:
                if hooks is not None:
                    for method in hooks.arounds:
                        await stack.enter_async_context(surrounded(method, call))
                result = steps.run()
                passes = sink is not None and steps.passes
                if sink is not None and not passes:
                    result = await pump(result, sink)
                else:
                    if steps.is_async:
                        result = await result
                    # A flow of another service: its items are built here, one by one.
                    if passes and getattr(result, "remote", False):
                        passes = False
                        result = await pump(result, sink)
                if keep is not None:
                    # Encoded and stored before the commit; the same bytes go out.
                    result = steps.stored(result, entry)
                    await keep(result.body)
            if box is not None:
                box.returned()
            ended = True
        # Only reached when a provider caught the error, of the handler or of the
        # commit, and stayed silent. Without this a client would hear "done".
        if not ended or lost:
            text = f"a provider or an @around of {steps.name} swallowed an error. It must raise it again."
            raise RuntimeError(text) from (lost[0] if lost else None)
        if passes:
            # After the commit, so a failed one is still an ordinary answer.
            sink.hand(result, holder)
            return None
        return result
    finally:
        if box is not None:
            box.end()
            sending.reset(outer)
        # The handle ends with the request, also when it is cancelled.
        if token is not None:
            asker.reset(token)
            steps.close_asker()
        if tenant is not None:
            release(tenant)
            running.reset(before)
        if onward is not None:
            onward[0] = None
        if ruled is not None:
            box_of_rights[0] = None
            _rights.current.reset(ruled)


async def _enter(stack, tenant, writes, rights):
    """Enters what the modules put around a handler."""
    for enter in around:
        await stack.enter_async_context(enter(tenant, writes, rights))


def release(held):
    """Ends what a list of `running` holds: the tenant, and the flows that
    contracts answered. A flow passed on to a client has given up its reader."""
    for flow in held[1:]:
        flow.close()
    del held[1:]
    held[0] = None


async def working(steps, name, seconds):
    """One run of work, with its id and its time limit, in the scope of a command."""
    token = work_id.set(name)
    limit = asyncio.timeout(seconds)
    try:
        async with limit:
            return await scoped(steps, None)
    except TimeoutError as error:
        # A time limit of the method's own is not this one.
        if not limit.expired():
            raise
        raise DeadlineExceeded(f"the work took longer than {seconds}s") from error
    finally:
        work_id.reset(token)


# An `@on_error` method that runs: a task that nothing else holds.
_catching = set()


async def caught(steps, done, seconds):
    """Runs one `@on_error` method, in a scope of its own, and hands on what it
    gave back or what broke."""
    task = asyncio.current_task()
    _catching.add(task)
    try:
        async with asyncio.timeout(seconds):
            result = await scoped(steps, None)
    except BaseException as error:
        done.broke(error)
        if not isinstance(error, Exception):
            raise
    else:
        done.answer(result)
    finally:
        _catching.discard(task)


async def nested(call, enter, writes, check, flows=False):
    """A call of a contract. With `enter`, what `call` does has a scope of its own
    for the tenant of the request. `check` copies the answer, in dev. With `flows`
    the answer is a flow: the scope is that of a stream (`writes` is None), and
    the flow ends with the caller."""
    if writes and gathering.get():
        call.close()
        raise VectorError(
            "together() takes reads: a @command of a contract has a transaction of its own, which would "
            "stay when another call fails. Await the command alone."
        )
    # A command of a contract commits for itself, so its events leave with it.
    held = sending.get()
    box = None
    if held is not None and writes is not None and (enter or not writes):
        box = held.inner(writes)
    outer = None if box is None else sending.set(box)
    try:
        async with contextlib.AsyncExitStack() as stack:
            if box is not None:
                stack.push(box)
            if enter:
                tenant = running.get()[0]
                # A contract runs for the caller of the request: nothing is added.
                rights = _rights.held()
                for one in around:
                    await stack.enter_async_context(one(tenant, writes, rights))
            result = await call
            if flows:
                result = _reading(result)
            if box is not None:
                box.returned()
    finally:
        # A scope that could not be entered leaves the call unstarted.
        call.close()
        if box is not None:
            box.end()
            sending.reset(outer)
    return result if check is None else check(result)


def _reading(flow):
    """One reader of what a method of a contract answered, kept by the caller."""
    if not isinstance(flow, (Flow, FlowReading, ModuleFlow)):
        raise VectorError(f"a method of a contract that answers Flow[T] must return a flow, not {type(flow).__name__}")
    reading = aiter(flow)
    held = running.get()
    if type(held) is list:
        held.append(reading)
    return reading


# The `@on_success` methods that run now.
_after = set()
_MOST_AFTER = 1000


def after(steps, name, seconds):
    """Starts one `@on_success` method. Its request is over, so nothing of it is
    carried along, and its errors are only logged."""
    if len(_after) >= _MOST_AFTER:
        log.error("%s was not run: %d @on_success methods run already", name, len(_after))
        return
    loop = asyncio.get_running_loop()
    # Its lines name the request that it follows; nothing else of it is carried.
    context = contextvars.Context()
    if (tag := _logs.request.get()) is not None:
        context.run(_logs.request.set, tag)
    task = loop.create_task(_follow(steps, name, seconds), context=context)
    _after.add(task)
    task.add_done_callback(_after.discard)


async def _follow(steps, name, seconds):
    try:
        async with asyncio.timeout(seconds):
            await scoped(steps, None)
    except asyncio.CancelledError:
        log.error("%s was cut off by the stop", name)
        raise
    except Exception as error:
        failed(name, error)


async def pump(items, sink):
    """Sends each item. The sink waits when the client is slow."""
    opening = asyncio.get_running_loop().call_later(_OPEN_AFTER, sink.open)
    try:
        async for item in items:
            if (room := sink.send(item)) is not None:
                await room
    finally:
        opening.cancel()
        await items.aclose()


def failed(handler, error, request=None):
    """`request` is the id that the client got with its 500."""
    if request is None:
        log.error("%s failed", handler, exc_info=error)
    else:
        log.error("%s failed, request %s", handler, request, exc_info=error)


@contextlib.asynccontextmanager
async def serving(app, host=None, port=None, shared=None, listen=True):
    """Starts everything in order, serves while the block runs, and closes
    everything in reverse. `shared` is the seat of a worker, or None. With
    `listen` False no port is opened: modules still run work and call routes."""
    loop = asyncio.get_running_loop()
    if _WINDOWS and not isinstance(loop, asyncio.SelectorEventLoop):
        raise StartupError("On Windows, use asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop).")
    async with contextlib.AsyncExitStack() as stack:
        # Modules open first, so providers and start hooks can use them, and close last.
        app._open_modules()
        stack.callback(app._close_modules)
        await _started(app, "prepare")
        app._use_rules()
        open_app(app)
        steps = app._steps()
        # The providers of the app are the app's own work, when they are made and
        # when they are closed. The first pushed runs last.
        own = _rights.Owner()
        stack.callback(own.end)
        try:
            with _rights.owned():
                await _make(steps, stack)
        except BaseException as error:
            own.begin()
            error.add_note(steps.note())
            raise
        stack.callback(own.begin)
        await stack.enter_async_context(_hooks(app._hooks(steps)))
        # Before the server takes the values of the app.
        part = app._part(steps) if listen else None
        server = app._server(steps, loop, loop.create_future(), host, port, shared, listen)
        remote = None
        try:
            # Before `ready`, so a module can run work and call routes from there.
            loop.add_reader(server.fileno(), server.drain)
            await _started(app, "ready")
            for begin in on_serve:
                begin()
            if listen:
                # First, so no public port opens when a service cannot start.
                if part is not None:
                    from vector2 import _remote

                    remote = await _remote.start(app, part)
                server.start()
                if shared is not None:
                    shared.announce()
            yield server
        finally:
            for end in on_end:
                end()
            try:
                await _end(app, server, loop)
            finally:
                if remote is not None:
                    remote.cancel()


async def _started(app, kind):
    """Calls the services that modules name as `prepare` or `ready`, one after the
    other, in the order in which the modules were opened."""
    for module, service in app._module_starts(kind):
        try:
            async with asyncio.timeout(_MODULE_START):
                await app._module_start(module, service)
        except TimeoutError as error:
            raise StartupError(f"the module {module} did not answer {service} within {_MODULE_START}s") from error
        except Exception as error:
            raise StartupError(f"the module {module} cannot start: {error}") from error


async def _end(app, server, loop):
    # Imported here: `_state` uses what this file holds.
    from vector2 import _state

    left = None
    try:
        server.stop(True)
        await server.finished()
        await _drain_work(server)
        if tasks := _unended(server, loop):
            await asyncio.wait(tasks, timeout=_CLEANUP)
        left = _unended(server, loop)
    finally:
        cut = _unended(server, loop) if left is None else []
        for task in cut:
            task.cancel()
        try:
            if cut:
                # Providers are still open, so the handlers can end well.
                _, left = await asyncio.wait(cut, timeout=_CLEANUP)
            # Before the providers and modules that a computation may use close.
            await _state.stop()
            # The answers of cancelled work are with the modules now.
            await _modules_end(app, server)
        finally:
            loop.remove_reader(server.fileno())
            server.close()
        if left:
            log.error("%d handlers ignored their cancellation", len(left))


def _unended(server, loop):
    """The handlers and the `@on_error` methods that still run: a method may hold
    what closes after this."""
    return server.tasks() + [task for task in _catching if task.get_loop() is loop and not task.done()]


async def _modules_end(app, server):
    """Waits until every module has ended its own work, such as storing how a job
    ended: what is left of `[limits] drain`, and 2 s at least."""
    loop = asyncio.get_running_loop()
    until = loop.time() + max(server.work_left(), _STOP_LEAST)
    while not app._modules_stopped():
        if loop.time() >= until:
            app._modules_late()
            return
        await asyncio.sleep(0.01)


async def _drain_work(server):
    """Running work gets what is left of `[limits] drain`, then it is cancelled."""
    if running_work := server.work_tasks():
        await asyncio.wait(running_work, timeout=server.work_left())
    for task in server.work_tasks():
        task.cancel()
    loop = asyncio.get_running_loop()
    if followers := [task for task in _after if task.get_loop() is loop]:
        _, late = await asyncio.wait(followers, timeout=server.work_left())
        for task in late:
            task.cancel()
        if late:
            await asyncio.wait(late, timeout=_CLEANUP)


@contextlib.asynccontextmanager
async def _hooks(hooks):
    """Runs the start hooks in order, and the stop hooks in reverse. When a start
    hook fails, only what was made before it gets its stop hooks."""
    ready = float("inf")
    try:
        for step, name, starts, timeout, call in hooks:
            if not starts:
                continue
            try:
                async with asyncio.timeout(timeout):
                    with _rights.owned():
                        await call()
            except TimeoutError as error:
                ready = step
                raise StartupError(f"{name} did not finish starting within {timeout:g}s. "
                                   "Make it faster or raise its timeout in @on_start.") from error
            except Exception as error:
                ready = step
                raise StartupError(f"{name} failed while starting: {error}") from error
        yield
    finally:
        for step, name, starts, timeout, call in reversed(hooks):
            if starts or step >= ready:
                continue
            try:
                async with asyncio.timeout(timeout):
                    with _rights.owned():
                        await call()
            except TimeoutError:
                log.error("%s did not finish stopping within %gs and was cut off", name, timeout)
            except Exception:
                log.error("%s failed while stopping", name, exc_info=True)


def run(app, host=None, port=None, ready=None, shared=None):
    """Serves until a signal. `ready` gets the server when its port is open.
    `shared` is the seat of a worker: the supervisor prints the address then."""
    for warning in app._enforce():
        log.warning(warning)

    async def main():
        async with serving(app, host, port, shared) as server:
            _on_signals(asyncio.get_running_loop(), server.stop, worker=shared is not None)
            if ready is None and shared is None:
                print(f"listening on {server.url}", flush=True)
            elif ready is not None:
                ready(server)
            cut_off = await server.finished()
        if server.tasks():
            # They ignore their cancellation. asyncio would wait for them for ever.
            print(f"stopped, {cut_off} requests cut off", flush=True)
            logging.shutdown()
            os._exit(1)
        return cut_off

    cut_off = asyncio.run(main(), loop_factory=loop_factory(app))
    # A child of `vector2 dev` gets `ready`; its parent decides what a stop means.
    if ready is None:
        if shared is None or cut_off:
            print(f"stopped, {cut_off} requests cut off", flush=True)
        if cut_off:
            sys.exit(1)


def run_once(app, send):
    """Serves the app on a free port of this computer for one request, as
    `vector2 call` does: `send` gets the address and runs beside the loop."""
    for warning in app._enforce():
        log.warning(warning)

    async def main():
        async with serving(app, "127.0.0.1", 0) as server:
            await asyncio.to_thread(send, server.url)

    asyncio.run(main(), loop_factory=loop_factory(app))


def run_command(app, jobs, folder, flavor):
    """Runs the commands of modules that `jobs` gives, as `vector2 NAME` does. The
    modules open once, as the server opens them (settings, secrets, `on_open`), but
    nothing is served: no port, no providers, no start hooks. They close again at
    the end, also after an error. `jobs` decides what runs next and prints."""
    asyncio.run(_command(app, jobs, folder, flavor), loop_factory=loop_factory(app))


async def _command(app, jobs, folder, flavor):
    async with contextlib.AsyncExitStack() as stack:
        app._open_modules()
        stack.callback(app._close_modules)
        # An error here stops the command: to go on would look like success.
        await _started(app, "prepare")
        app._use_rules()
        open_app(app)
        await _ask(jobs, folder, flavor)


def run_routes(app, jobs, folder, flavor, modules):
    """Runs the commands that `jobs` gives with only `modules` open (`serve =
    "routes"`): they see the routes of the app, and no database is opened, no
    provider made and no start hook run."""
    asyncio.run(_routes(app, jobs, folder, flavor, modules), loop_factory=loop_factory(app))


async def _routes(app, jobs, folder, flavor, modules):
    async with contextlib.AsyncExitStack() as stack:
        app._open_only(modules)
        stack.callback(app._close_modules)
        await _started(app, "prepare")
        await _ask(jobs, folder, flavor)


async def _ask(jobs, folder, flavor):
    """Runs the commands of `jobs`, one after the other, with the open modules."""
    from vector2._engine import module_ask

    while (job := jobs.next()) is not None:
        service, entry, words = job
        try:
            code, text = await module_ask(service, (entry, folder, words, flavor), None, entry)
        except Exception as error:
            code, text = 1, f"error: {error}\n"
        jobs.done(code, text)


def run_served(app, jobs, folder, flavor):
    """Runs the commands that `jobs` gives in the whole app without a web port:
    providers, start hooks, `prepare`, `ready` and work, until the command answers
    or a signal comes."""
    for warning in app._enforce():
        log.warning(warning)
    asyncio.run(_served(app, jobs, folder, flavor), loop_factory=loop_factory(app))


async def _served(app, jobs, folder, flavor):
    from vector2._engine import module_ask

    async with serving(app, listen=False) as server:
        signalled = asyncio.Event()

        def stop():
            server.stop()
            signalled.set()

        _on_signals(asyncio.get_running_loop(), stop)
        while (job := jobs.next()) is not None:
            service, entry, words = job
            try:
                command = asyncio.ensure_future(module_ask(service, (entry, folder, words, flavor), None, entry))
            except Exception as error:
                jobs.done(1, f"error: {error}\n")
                continue
            signal_came = asyncio.ensure_future(signalled.wait())
            await asyncio.wait({command, signal_came}, return_when=asyncio.FIRST_COMPLETED)
            signal_came.cancel()
            if not command.done():
                # No new work by now. Cancelling the command first would cancel what
                # runs, so that ends first, and the module gets time to store it.
                await _drain_work(server)
                # The module gets the time of a stop to store how its work ended.
                await asyncio.wait([command], timeout=max(server.work_left(), _STOP_LEAST))
                if not command.done():
                    command.cancel()
                    jobs.done(0, "")
                    break
            try:
                code, text = command.result()
            except Exception as error:
                code, text = 1, f"error: {error}\n"
            jobs.done(code, text)
            if signalled.is_set():
                break


def _on_signals(loop, stop, worker=False):
    """SIGTERM and SIGINT drain; a second one cuts off. A worker is different:
    Ctrl+C reaches it and its supervisor sends SIGTERM as well, so a repeat must
    not cut off. Only SIGQUIT does, and the supervisor sends it after its own
    second stop."""
    if not _WINDOWS:
        drains = 0

        def drain():
            nonlocal drains
            drains += 1
            if drains == 1 or not worker:
                stop()

        for sig in (signal.SIGTERM, signal.SIGINT):
            loop.add_signal_handler(sig, drain)
        loop.add_signal_handler(signal.SIGQUIT, lambda: (stop(), stop()))
        return
    for sig in (signal.SIGINT, signal.SIGBREAK):
        signal.signal(sig, lambda *_: loop.call_soon_threadsafe(stop))

    def wake():
        # This loop sleeps through Ctrl+C. A short timer lets the handler run.
        loop.call_later(0.2, wake)

    wake()


def loop_factory(app):
    """uvloop where it runs, unless `[server] loop` or VECTOR_LOOP says asyncio."""
    wanted = os.environ.get("VECTOR_LOOP") or ("uvloop" if app._wants_uvloop else "asyncio")
    if wanted not in ("uvloop", "asyncio"):
        raise StartupError(f"Set VECTOR_LOOP to uvloop or asyncio, not {wanted!r}.")
    if _WINDOWS:
        return asyncio.SelectorEventLoop
    if wanted == "asyncio":
        return None
    try:
        import uvloop
    except ImportError as error:
        print(f"vector2: uvloop cannot be imported ({error}); using the asyncio event loop.", file=sys.stderr)
        return None
    return uvloop.new_event_loop
