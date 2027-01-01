"""Our own event loop (vector2Loop, `VECTOR_LOOP=vector2loop`) does what asyncio's loop does.

Each check returns what happened and runs on asyncio's loop, on uvloop and on
ours. Ours must give what asyncio gives. uvloop runs the same checks, so that a
difference that also uvloop has is seen."""

import asyncio
import contextvars
import gc
import inspect
import os
import signal
import socket
import ssl
import subprocess
import sys
import threading
import time
import weakref

import pytest

# What a system without fork, SIGUSR1 and pthread_kill cannot run.
unix_only = pytest.mark.skipif(os.name == "nt", reason="needs fork or the signals of Unix")
UNIX_CHECKS = {"signals", "udp_and_unix_sockets_and_programs"}


def _open_files():
    """How many files, sockets and other handles this process holds."""
    if os.name != "nt":
        return len(os.listdir("/proc/self/fd" if sys.platform == "linux" else "/dev/fd"))
    import ctypes

    count = ctypes.c_ulong()
    assert ctypes.windll.kernel32.GetProcessHandleCount(ctypes.c_void_p(-1), ctypes.byref(count))
    return count.value


def _factory(name):
    if name == "asyncio":
        return asyncio.SelectorEventLoop
    if name == "uvloop":
        return pytest.importorskip("uvloop").new_event_loop
    from vector2._event_loop import Vector2Loop

    return Vector2Loop


def _run(name, check, debug=False):
    errors = []

    async def main():
        loop = asyncio.get_running_loop()
        loop.set_exception_handler(lambda _, context: errors.append(context["message"].split(" <")[0]))
        return await asyncio.wait_for(check(), 30)

    with asyncio.Runner(loop_factory=_factory(name), debug=debug) as runner:
        result = runner.run(main())
    return result, errors


CHECKS = {}


def check(function):
    CHECKS[function.__name__] = function
    return function


def test_the_loop_is_ours():
    async def kind():
        return type(asyncio.get_running_loop()).__name__

    assert _run("vector2loop", kind)[0] == "Vector2Loop"


async def test_the_tests_run_on_the_chosen_loop():
    # The tests of tests/python run on the loop that apps have, unless VECTOR_LOOP says another.
    ours = type(asyncio.get_running_loop()).__module__ == "vector2._event_loop"
    assert ours == (os.environ.get("VECTOR_LOOP", "vector2loop").lower() == "vector2loop")


# -- callbacks and timers


@check
async def callbacks_run_in_the_order_of_the_calls():
    loop, seen = asyncio.get_running_loop(), []
    loop.call_soon(seen.append, 1)
    loop.call_soon(lambda: seen.append(2))
    loop.call_soon(lambda a, b, c: seen.extend((a, b, c)), 3, 4, 5)
    cancelled = loop.call_soon(seen.append, "no")
    cancelled.cancel()

    def again():
        seen.append("first turn")
        loop.call_soon(seen.append, "next turn")

    loop.call_soon(again)
    loop.call_soon(seen.append, "same turn")
    await asyncio.sleep(0.01)
    return seen, cancelled.cancelled()


@check
async def timers_fire_in_the_order_of_their_time():
    loop, seen = asyncio.get_running_loop(), []
    start = loop.time()
    for delay in (0.05, 0.01, 0.03, 0.02, 0.04):
        loop.call_later(delay, seen.append, delay)
    loop.call_at(start + 0.015, seen.append, "at")
    gone = loop.call_later(0.025, seen.append, "no")
    gone.cancel()
    gone.cancel()
    far = loop.call_later(3600, seen.append, "far")
    when = far.when() - start
    far.cancel()
    await asyncio.sleep(0.08)
    return seen, gone.cancelled(), 3599 < when < 3601, loop.time() - start >= 0.08


@check
async def many_cancelled_timers_do_not_disturb_the_others():
    loop, seen = asyncio.get_running_loop(), []
    handles = [loop.call_later(0.02 + (at % 7) / 1000, seen.append, at % 7) for at in range(2000)]
    for at, handle in enumerate(handles):
        if at % 10:
            handle.cancel()
    for _ in range(3):
        await asyncio.sleep(0)
    await asyncio.sleep(0.05)
    return len(seen), seen == sorted(seen)


@check
async def wrong_times_are_refused():
    loop, seen = asyncio.get_running_loop(), []
    for call in (lambda: loop.call_later(None, print), lambda: loop.call_at(None, print)):
        try:
            call()
        except TypeError:
            seen.append("TypeError")
    return seen


@check
async def stop_runs_what_was_ready():
    return await asyncio.to_thread(_stop_runs_what_was_ready, type(asyncio.get_running_loop()))


def _stop_runs_what_was_ready(kind):
    loop, seen = _new(kind), []

    def first():
        loop.stop()
        loop.call_soon(seen.append, "after the stop")
        seen.append("first")

    loop.call_soon(first)
    loop.call_soon(seen.append, "second")
    loop.run_forever()
    before = list(seen)
    loop.stop()
    loop.run_forever()
    running = loop.is_running()
    loop.close()
    try:
        loop.call_soon(print)
    except RuntimeError as error:
        seen.append(str(error))
    return before, seen, running, loop.is_closed()


def _new(kind):
    if kind.__module__.startswith("uvloop"):
        return _factory("uvloop")()
    return kind()


# -- threads


async def _wake_ups(threads, rounds):
    """Thousands of wake-ups of a loop that only sleeps: no timer runs that would
    rescue a lost one before the thread gives up."""
    loop, seen = asyncio.get_running_loop(), []
    all_done = loop.create_future()

    def finish(said):
        seen.append(said)
        if len(seen) == threads:
            all_done.set_result(None)

    def work():
        said = "ok"
        for _ in range(rounds):
            event = threading.Event()
            loop.call_soon_threadsafe(event.set)
            if not event.wait(5):
                said = "lost"
                break
        loop.call_soon_threadsafe(finish, said)

    workers = [threading.Thread(target=work, daemon=True) for _ in range(threads)]
    for worker in workers:
        worker.start()
    await all_done
    return sorted(seen)


@check
async def one_thread_wakes_the_loop():
    return await _wake_ups(1, 2000)


@check
async def many_threads_wake_the_loop():
    return await _wake_ups(8, 500)


@check
async def a_busy_loop_takes_calls_of_other_threads():
    loop, got = asyncio.get_running_loop(), []

    def spin():
        if len(got) < 100:
            loop.call_soon(spin)

    loop.call_soon(spin)

    def work():
        for at in range(100):
            loop.call_soon_threadsafe(got.append, at)

    await asyncio.to_thread(work)
    await asyncio.sleep(0.01)
    return got == list(range(100))


@check
async def a_cancel_of_a_threadsafe_call_from_the_same_thread():
    loop, seen = asyncio.get_running_loop(), []
    loop.call_soon_threadsafe(seen.append, "no").cancel()
    loop.call_soon_threadsafe(seen.append, "yes")
    await asyncio.sleep(0.01)
    return seen


@check
async def work_in_threads_and_their_answers():
    loop = asyncio.get_running_loop()
    got = await asyncio.gather(*(asyncio.to_thread(pow, 2, at) for at in range(40)))
    other = await loop.run_in_executor(None, threading.get_ident)
    names = await loop.getaddrinfo("127.0.0.1", 80, type=socket.SOCK_STREAM)
    return got == [2**at for at in range(40)], other != threading.get_ident(), names[0][4]


@check
async def a_coroutine_from_another_thread():
    loop = asyncio.get_running_loop()

    async def double(value):
        await asyncio.sleep(0.01)
        return value * 2

    return await asyncio.to_thread(lambda: asyncio.run_coroutine_threadsafe(double(21), loop).result(5))


# -- readers and writers


@check
async def readers_and_writers():
    loop, seen = asyncio.get_running_loop(), []
    left, right = socket.socketpair()
    left.setblocking(False)

    def read(tag):
        seen.append((tag, left.recv(100)))

    loop.add_reader(left, read, "first")
    loop.add_reader(left.fileno(), read, "second")
    right.send(b"a")
    await asyncio.sleep(0.02)
    seen.append(loop.remove_reader(left))
    seen.append(loop.remove_reader(left))
    right.send(b"b")
    await asyncio.sleep(0.02)

    def write():
        seen.append("can write")
        loop.remove_writer(left)

    loop.add_reader(left, read, "third")
    loop.add_writer(left, write)
    await asyncio.sleep(0.02)
    seen.append(loop.remove_writer(left))
    loop.remove_reader(left)
    left.close()
    right.close()
    return seen


@check
async def a_closed_and_reused_fd_gets_no_old_events():
    loop, seen = asyncio.get_running_loop(), []
    pairs = []
    for at in range(50):
        left, right = socket.socketpair()
        left.setblocking(False)
        right.send(b"old")
        loop.add_reader(left.fileno(), seen.append, f"old {at}")
        pairs.append((left, right))

    def swap():
        for left, right in pairs:
            loop.remove_reader(left.fileno())
            left.close()
            right.close()
        pairs.clear()
        for _ in range(50):
            left, right = socket.socketpair()
            left.setblocking(False)
            loop.add_reader(left.fileno(), seen.append, "new without data")
            pairs.append((left, right))

    loop.call_soon(swap)
    await asyncio.sleep(0.05)
    for left, right in pairs:
        loop.remove_reader(left.fileno())
        left.close()
        right.close()
    return [entry for entry in seen if entry.startswith("new")]


@check
async def a_reader_that_removes_the_other_one():
    loop, seen = asyncio.get_running_loop(), []
    pairs = [socket.socketpair() for _ in range(2)]

    def read(at):
        seen.append("read")
        for left, _ in pairs:
            loop.remove_reader(left)

    for at, (left, right) in enumerate(pairs):
        right.send(b"x")
        loop.add_reader(left, read, at)
    await asyncio.sleep(0.02)
    for left, right in pairs:
        left.close()
        right.close()
    return seen


@check
async def a_file_cannot_be_watched():
    loop = asyncio.get_running_loop()
    with open(__file__, "rb") as file:
        try:
            loop.add_reader(file.fileno(), print)
        except PermissionError:
            return "PermissionError"
        except OSError:
            # Windows, ours: said at once. asyncio takes it there, and the loop fails later.
            assert os.name == "nt"
        else:
            loop.remove_reader(file.fileno())
            # kqueue watches a file, and so does select() of Windows until it runs.
            assert sys.platform != "linux"
    return "refused"


@check
async def the_socket_calls_of_the_loop():
    loop = asyncio.get_running_loop()
    with socket.create_server(("127.0.0.1", 0)) as server:
        server.setblocking(False)
        client = socket.socket()
        client.setblocking(False)
        accepting = loop.create_task(loop.sock_accept(server))
        await loop.sock_connect(client, server.getsockname())
        other, _ = await accepting
        reading = loop.create_task(loop.sock_recv(other, 100))
        await asyncio.sleep(0.01)
        await loop.sock_sendall(client, b"hello")
        got = await reading
        late = loop.create_task(loop.sock_recv(other, 100))
        await asyncio.sleep(0.01)
        late.cancel()
        await asyncio.sleep(0.01)
        big = loop.create_task(loop.sock_sendall(client, b"z" * 4_000_000))
        total = 0
        while total < 4_000_000:
            total += len(await loop.sock_recv(other, 1 << 20))
        await big
        client.close()
        other.close()
    return got, late.cancelled(), total


@check
async def signals():
    loop, seen = asyncio.get_running_loop(), []
    loop.add_signal_handler(signal.SIGUSR1, seen.append, "usr1")
    loop.call_later(0.02, os.kill, os.getpid(), signal.SIGUSR1)
    await asyncio.sleep(0.1)
    await asyncio.to_thread(os.kill, os.getpid(), signal.SIGUSR1)
    await asyncio.sleep(0.05)
    seen.append(loop.remove_signal_handler(signal.SIGUSR1))
    return seen


# -- contexts, errors, cancel

_VALUE = contextvars.ContextVar("_VALUE", default="none")


@check
async def each_callback_has_its_context():
    loop, seen = asyncio.get_running_loop(), []
    note = lambda: seen.append(_VALUE.get())
    _VALUE.set("at the call")
    loop.call_soon(note)
    loop.call_later(0.01, note)
    other = contextvars.copy_context()
    other.run(_VALUE.set, "given")
    loop.call_soon(note, context=other)
    loop.call_later(0.01, note, context=other)
    loop.call_soon_threadsafe(note, context=other)

    def change():
        _VALUE.set("changed in a callback")
        loop.call_soon(note)

    loop.call_soon(change)
    left, right = socket.socketpair()

    def read():
        left.recv(10)
        note()

    loop.add_reader(left, read)
    _VALUE.set("later")
    note()
    right.send(b"x")
    await asyncio.sleep(0)
    await asyncio.sleep(0.001)
    loop.remove_reader(left)
    left.close()
    right.close()
    await asyncio.sleep(0.05)
    return sorted(seen)


@check
async def an_error_of_a_callback_goes_to_the_handler():
    loop, seen = asyncio.get_running_loop(), []

    def fail():
        raise ValueError("no")

    loop.call_soon(fail)
    loop.call_later(0.01, fail)
    loop.call_soon_threadsafe(fail)
    loop.call_soon(seen.append, "went on")
    await asyncio.sleep(0.05)
    return seen


@check
async def a_task_and_its_cancel():
    seen = []

    async def work():
        try:
            await asyncio.sleep(10)
        except asyncio.CancelledError:
            seen.append("cancelled")
            raise

    task = asyncio.create_task(work())
    await asyncio.sleep(0)
    seen.append(len(asyncio.all_tasks()))
    task.cancel()
    try:
        await task
    except asyncio.CancelledError:
        seen.append("seen")
    return seen


@check
async def timeouts_and_task_groups():
    seen = []
    try:
        async with asyncio.timeout(0.02):
            await asyncio.sleep(10)
    except TimeoutError:
        seen.append("timed out")
    async with asyncio.timeout(10):
        await asyncio.sleep(0.01)

    async def fail():
        await asyncio.sleep(0.01)
        raise ValueError("one")

    try:
        async with asyncio.TaskGroup() as group:
            group.create_task(fail())
            group.create_task(asyncio.sleep(10))
    except* ValueError:
        seen.append("group")
    done, waiting = await asyncio.wait({asyncio.create_task(asyncio.sleep(0)), asyncio.create_task(asyncio.sleep(10))}, timeout=0.05)
    for task in waiting:
        task.cancel()
    seen.append((len(done), len(waiting)))
    return seen


# -- streams and servers


async def _serve(handle, **kwargs):
    server = await asyncio.start_server(handle, "127.0.0.1", 0, **kwargs)
    return server, server.sockets[0].getsockname()[1]


async def _echo(reader, writer):
    try:
        while data := await reader.read(1 << 16):
            writer.write(data)
            await writer.drain()
    except ConnectionError:
        pass
    writer.close()


@check
async def big_data_both_ways():
    server, port = await _serve(_echo)
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    data = os.urandom(8_000_000)

    async def send():
        writer.write(data[:1_000_000])
        writer.writelines([data[1_000_000:2_000_000], b"", memoryview(data)[2_000_000:]])
        await writer.drain()

    sending = asyncio.create_task(send())
    got = await reader.readexactly(len(data))
    await sending
    writer.close()
    await writer.wait_closed()
    server.close()
    await server.wait_closed()
    return got == data


@check
async def lines_limits_and_the_end():
    async def handle(reader, writer):
        writer.write(b"one\ntwo\n" + b"x" * 100 + b"\nrest")
        writer.close()

    server, port = await _serve(handle)
    reader, writer = await asyncio.open_connection("127.0.0.1", port, limit=16)
    seen = [await reader.readline(), await reader.readuntil(b"\n")]
    try:
        await reader.readline()
    except ValueError:
        seen.append("too long")
    seen.append(await reader.read())
    seen.append(reader.at_eof())
    try:
        await reader.readexactly(5)
    except asyncio.IncompleteReadError as error:
        seen.append(("incomplete", error.partial))
    writer.close()
    server.close()
    await server.wait_closed()
    return seen


@check
async def a_half_closed_connection_still_answers():
    seen = []

    async def handle(reader, writer):
        got = await reader.read()
        writer.write(b"got " + got)
        seen.append((writer.can_write_eof(), writer.transport.is_closing()))
        writer.close()

    server, port = await _serve(handle)
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(b"all of it")
    writer.write_eof()
    seen.append(await reader.read())
    try:
        writer.write(b"more")
    except RuntimeError:
        seen.append("no write after the end")
    writer.close()
    await writer.wait_closed()
    server.close()
    await server.wait_closed()
    return seen


class _Counted(socket.socket):
    """Counts how often the writing side is ended."""

    ends = 0

    def shutdown(self, how):
        self.ends += 1
        super().shutdown(how)


@check
async def the_writing_side_is_ended_once():
    server = socket.create_server(("127.0.0.1", 0))
    sock = _Counted()
    sock.connect(server.getsockname())
    sock.setblocking(False)
    peer, _ = server.accept()
    reader, writer = await asyncio.open_connection(sock=sock)
    writer.write(b"all of it")
    writer.write_eof()
    await asyncio.sleep(0.02)
    got = peer.recv(100), peer.recv(100)
    # A second end after the other side is gone is an error on macOS, and it stopped the loop.
    peer.close()
    await asyncio.sleep(0.02)
    ends = sock.ends
    writer.close()
    await writer.wait_closed()
    server.close()
    return got, ends, await reader.read()


@check
async def a_slow_reader_holds_the_writer():
    release, seen = asyncio.Event(), []

    async def handle(reader, writer):
        await release.wait()
        seen.append(len(await reader.read()))
        writer.close()

    server, port = await _serve(handle)
    _, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.transport.set_write_buffer_limits(high=1000, low=100)
    seen.append(writer.transport.get_write_buffer_limits())
    writer.write(b"x" * 20_000_000)
    seen.append(writer.transport.get_write_buffer_size() > 1000)
    draining = asyncio.create_task(writer.drain())
    await asyncio.sleep(0.05)
    seen.append(draining.done())
    release.set()
    await draining
    writer.close()
    await writer.wait_closed()
    server.close()
    await server.wait_closed()
    await asyncio.sleep(0.05)
    return seen


@check
async def a_reset_connection():
    async def handle(reader, writer):
        await reader.read(1)
        sock = writer.get_extra_info("socket")
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, b"\x01\0\0\0\0\0\0\0")
        writer.transport.abort()

    server, port = await _serve(handle)
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(b"x")
    seen = []
    try:
        seen.append(await reader.read())
    except ConnectionError as error:
        seen.append(type(error).__name__)
    for _ in range(10):
        writer.write(b"y")
        await asyncio.sleep(0.001)
    seen.append(writer.is_closing())
    writer.close()
    try:
        await writer.wait_closed()
    except ConnectionError:
        pass
    server.close()
    await server.wait_closed()
    return seen


class _Records(asyncio.Protocol):
    def __init__(self):
        self.seen = []
        self.lost = asyncio.get_running_loop().create_future()

    def connection_made(self, transport):
        self.transport = transport
        self.seen.append("made")

    def data_received(self, data):
        self.seen.append(data)

    def eof_received(self):
        self.seen.append("eof")

    def connection_lost(self, exc):
        self.seen.append(("lost", exc))
        self.lost.set_result(None)


@check
async def the_calls_of_a_protocol():
    loop = asyncio.get_running_loop()
    theirs = []

    def make():
        theirs.append(_Records())
        return theirs[-1]

    server = await loop.create_server(make, "127.0.0.1", 0)
    address = server.sockets[0].getsockname()
    transport, mine = await loop.create_connection(_Records, *address)
    info = (
        transport.get_extra_info("peername") == address,
        transport.get_extra_info("sockname")[0],
        transport.get_extra_info("socket").fileno() > 0,
        transport.get_extra_info("nothing", "default"),
        transport.get_protocol() is mine,
        transport.is_reading(),
    )
    transport.write(b"ping")
    transport.write(bytearray())
    await asyncio.sleep(0.02)
    transport.pause_reading()
    reading = transport.is_reading()
    theirs[0].transport.write(b"pong")
    await asyncio.sleep(0.02)
    held = list(mine.seen)
    transport.resume_reading()
    await asyncio.sleep(0.02)
    try:
        transport.write("text")
    except TypeError:
        mine.seen.append("TypeError")
    transport.close()
    transport.close()
    now = (transport.is_closing(), list(mine.seen))
    await mine.lost
    await theirs[0].lost
    server.close()
    await server.wait_closed()
    return info, reading, held, now, mine.seen, theirs[0].seen


class _Buffered(asyncio.BufferedProtocol):
    def __init__(self):
        self.got, self.buffer = bytearray(), bytearray(7)
        self.lost = asyncio.get_running_loop().create_future()

    def get_buffer(self, size):
        return self.buffer

    def buffer_updated(self, count):
        self.got += self.buffer[:count]

    def connection_lost(self, exc):
        self.lost.set_result(None)


@check
async def a_protocol_with_its_own_buffer():
    loop = asyncio.get_running_loop()

    async def handle(reader, writer):
        writer.write(b"0123456789" * 1000)
        writer.close()

    server, port = await _serve(handle)
    _, protocol = await loop.create_connection(_Buffered, "127.0.0.1", port)
    await protocol.lost
    server.close()
    await server.wait_closed()
    return bytes(protocol.got) == b"0123456789" * 1000


@check
async def an_error_in_a_protocol_closes_the_connection():
    loop = asyncio.get_running_loop()

    class Fails(_Records):
        def data_received(self, data):
            raise ValueError("no")

    async def handle(reader, writer):
        writer.write(b"x")
        await reader.read()
        writer.close()

    server, port = await _serve(handle)
    _, protocol = await loop.create_connection(Fails, "127.0.0.1", port)
    await protocol.lost
    server.close()
    await server.wait_closed()
    return [entry if isinstance(entry, str) else (entry[0], type(entry[1]).__name__) for entry in protocol.seen]


@check
async def a_stream_protocol_of_a_subclass():
    """A subclass takes the ordinary way and sees every piece."""
    loop, seen = asyncio.get_running_loop(), []

    class Mine(asyncio.StreamReaderProtocol):
        def data_received(self, data):
            seen.append(data)
            super().data_received(data)

    async def handle(reader, writer):
        writer.write(b"abc")
        writer.close()

    server, port = await _serve(handle)
    reader = asyncio.StreamReader()
    await loop.create_connection(lambda: Mine(reader), "127.0.0.1", port)
    got = await reader.read()
    server.close()
    await server.wait_closed()
    return got, b"".join(seen)


@check
async def a_replaced_method_of_the_reader_is_called():
    seen = []

    async def handle(reader, writer):
        writer.write(b"abc")
        writer.close()

    server, port = await _serve(handle)
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    own = reader.feed_data

    def feed(data):
        seen.append(bytes(data))
        own(data)

    reader.feed_data = feed
    got = await reader.read()
    writer.close()
    server.close()
    await server.wait_closed()
    return got, b"".join(seen)


@check
async def the_reader_pauses_at_its_limit():
    async def handle(reader, writer):
        writer.write(b"x" * 1_000_000)
        await writer.drain()
        writer.close()

    server, port = await _serve(handle)
    reader, writer = await asyncio.open_connection("127.0.0.1", port, limit=1000)
    await asyncio.sleep(0.05)
    paused = (writer.transport.is_reading(), len(reader._buffer) < 1_000_000)
    got = len(await reader.readexactly(1_000_000))
    writer.close()
    server.close()
    await server.wait_closed()
    return paused, got


@check
async def two_readers_at_once_are_refused():
    async def handle(reader, writer):
        await reader.read()
        writer.close()

    server, port = await _serve(handle)
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    first = asyncio.create_task(reader.read(1))
    await asyncio.sleep(0)
    try:
        await reader.read(1)
    except RuntimeError:
        refused = True
    first.cancel()
    await asyncio.sleep(0)
    writer.close()
    server.close()
    await server.wait_closed()
    return refused


@check
async def a_fd_of_a_transport_cannot_be_watched():
    loop = asyncio.get_running_loop()
    server, port = await _serve(_echo)
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    fd = writer.get_extra_info("socket").fileno()
    try:
        loop.add_reader(fd, print)
        seen = "watched"
    except (RuntimeError, ValueError):
        seen = "refused"
    writer.close()
    await writer.wait_closed()
    server.close()
    await server.wait_closed()
    return seen


@check
async def a_connection_that_is_accepted_elsewhere():
    loop = asyncio.get_running_loop()
    with socket.create_server(("127.0.0.1", 0)) as listening:
        client = socket.create_connection(listening.getsockname())
        accepted, _ = listening.accept()
    accepted.setblocking(False)
    transport, protocol = await loop.connect_accepted_socket(_Records, accepted)
    client.sendall(b"in")
    client.close()
    await protocol.lost
    return protocol.seen


@check
async def a_server_closes_its_connections():
    loop = asyncio.get_running_loop()
    theirs = []

    def make():
        theirs.append(_Records())
        return theirs[-1]

    server = await loop.create_server(make, "127.0.0.1", 0)
    _, mine = await loop.create_connection(_Records, *server.sockets[0].getsockname())
    await asyncio.sleep(0.02)
    server.close()
    server.close_clients()
    await server.wait_closed()
    await mine.lost
    return mine.seen, theirs[0].seen


def _certificate(folder):
    key, cert = os.path.join(folder, "key.pem"), os.path.join(folder, "cert.pem")
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", cert, "-days", "1", "-subj", "/CN=localhost"],
        check=True,
        capture_output=True,
    )
    server = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
    server.load_cert_chain(cert, key)
    client = ssl.create_default_context(cafile=cert)
    client.check_hostname = False
    return server, client


@check
async def tls_and_start_tls():
    import tempfile

    with tempfile.TemporaryDirectory() as folder:
        for_server, for_client = _certificate(folder)
    server, port = await _serve(_echo, ssl=for_server)
    reader, writer = await asyncio.open_connection("127.0.0.1", port, ssl=for_client)
    writer.write(b"sealed" * 10_000)
    seen = [len(await reader.readexactly(60_000))]
    writer.close()
    await writer.wait_closed()
    server.close()
    await server.wait_closed()

    async def upgrade(reader, writer):
        await reader.readline()
        writer.write(b"ready\n")
        await writer.start_tls(for_server)
        writer.write((await reader.readline()).upper())
        writer.close()

    server, port = await _serve(upgrade)
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(b"starttls\n")
    seen.append(await reader.readline())
    await writer.start_tls(for_client, server_hostname="localhost")
    writer.write(b"after\n")
    seen.append(await reader.read())
    writer.close()
    server.close()
    await server.wait_closed()
    return seen


@check
async def send_a_file():
    loop, got = asyncio.get_running_loop(), []
    done = asyncio.Event()

    async def handle(reader, writer):
        got.append(await reader.read())
        writer.close()
        done.set()

    server, port = await _serve(handle)
    _, writer = await asyncio.open_connection("127.0.0.1", port)
    with open(__file__, "rb") as file:
        sent = await loop.sendfile(writer.transport, file)
    writer.write(b"end")
    writer.close()
    await done.wait()
    server.close()
    await server.wait_closed()
    return sent == os.path.getsize(__file__), got[0].endswith(b"end"), len(got[0]) == sent + 3


@check
async def send_what_is_not_a_file():
    import io

    loop, got = asyncio.get_running_loop(), []
    done = asyncio.Event()

    async def handle(reader, writer):
        got.append(await reader.read())
        writer.close()
        done.set()

    server, port = await _serve(handle)
    _, writer = await asyncio.open_connection("127.0.0.1", port)
    data = io.BytesIO(b"0123456789" * 200_000)
    sent = await loop.sendfile(writer.transport, data, 10, 1_500_000)
    writer.close()
    await done.wait()
    server.close()
    await server.wait_closed()
    return sent, data.tell(), len(got[0]), got[0][:10]


@check
async def udp_and_unix_sockets_and_programs():
    loop = asyncio.get_running_loop()
    import tempfile

    class Answers(asyncio.DatagramProtocol):
        def __init__(self):
            self.got = loop.create_future()

        def datagram_received(self, data, address):
            self.got.set_result(data)

    one, first = await loop.create_datagram_endpoint(Answers, local_addr=("127.0.0.1", 0))
    two, _ = await loop.create_datagram_endpoint(Answers, remote_addr=one.get_extra_info("sockname"))
    two.sendto(b"datagram")
    seen = [await first.got]
    one.close()
    two.close()
    with tempfile.TemporaryDirectory() as folder:
        path = os.path.join(folder, "socket")
        server = await asyncio.start_unix_server(_echo, path)
        reader, writer = await asyncio.open_unix_connection(path)
        writer.write(b"unix")
        seen.append(await reader.readexactly(4))
        writer.close()
        server.close()
        await server.wait_closed()
    program = await asyncio.create_subprocess_exec(
        sys.executable, "-I", "-c", "print(input())", stdin=subprocess.PIPE, stdout=subprocess.PIPE
    )
    out, _ = await program.communicate(b"a program\n")
    seen += [out, program.returncode]
    return seen


@check
async def nothing_stays_behind():
    server, port = await _serve(_echo)

    async def one():
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b"x")
        await reader.readexactly(1)
        writer.close()
        await writer.wait_closed()
        return weakref.ref(writer.transport)

    async def many(count):
        refs = []
        for _ in range(count // 20):
            refs += await asyncio.gather(*(one() for _ in range(20)))
        await asyncio.sleep(0.1)
        gc.collect()
        return refs

    await many(100)
    files, objects = _open_files(), len(gc.get_objects())
    refs = await many(600)
    files_after, objects_after = _open_files(), len(gc.get_objects())
    server.close()
    await server.wait_closed()
    return files_after - files, objects_after - objects < 300, sum(ref() is not None for ref in refs)


@check
async def the_context_of_a_connection():
    seen = []

    class Marks(_Records):
        def connection_made(self, transport):
            seen.append(("made", _VALUE.get()))
            _VALUE.set("set in connection_made")
            super().connection_made(transport)

        def data_received(self, data):
            seen.append(("data", _VALUE.get()))

        def connection_lost(self, exc):
            seen.append(("lost", _VALUE.get()))
            super().connection_lost(exc)

    async def handle(reader, writer):
        writer.write(b"x")
        writer.close()

    server, port = await _serve(handle)
    _VALUE.set("at the connect")
    _, protocol = await asyncio.get_running_loop().create_connection(Marks, "127.0.0.1", port)
    await protocol.lost
    server.close()
    await server.wait_closed()
    return seen


@check
async def a_float_limit_still_pauses():
    async def handle(reader, writer):
        writer.write(b"x" * 1_000_000)
        await writer.drain()
        writer.close()

    server, port = await _serve(handle)
    reader, writer = await asyncio.open_connection("127.0.0.1", port, limit=1000.0)
    await asyncio.sleep(0.05)
    paused = writer.transport.is_reading(), len(reader._buffer) < 1_000_000
    got = len(await reader.readexactly(1_000_000))
    writer.close()
    server.close()
    await server.wait_closed()
    return paused, got


RUN_HERE = sorted(name for name in CHECKS if os.name != "nt" or name not in UNIX_CHECKS)


@pytest.mark.parametrize("name", RUN_HERE)
@pytest.mark.parametrize("loop", ["uvloop", "vector2loop"])
def test_as_asyncio(name, loop):
    if loop == "uvloop":
        pytest.importorskip("uvloop")
    expected = _run("asyncio", CHECKS[name])
    try:
        got = _run(loop, CHECKS[name])
    except Exception as error:
        if loop == "uvloop":
            pytest.skip(f"uvloop differs from asyncio here: {error!r}")
        raise
    if loop == "uvloop" and got != expected:
        pytest.skip(f"uvloop differs from asyncio here: {got!r} != {expected!r}")
    assert got == expected


@pytest.mark.parametrize("name", RUN_HERE)
def test_as_asyncio_in_debug_mode(name):
    assert _run("vector2loop", CHECKS[name], debug=True) == _run("asyncio", CHECKS[name], debug=True)


def test_a_plain_stream_takes_the_short_way():
    async def look():
        async def handle(reader, writer):
            writer.write(b"abc\n")
            writer.close()

        server, port = await _serve(handle)
        calls = []
        sys.setprofile(lambda frame, event, _: calls.append(frame.f_code.co_name) if event == "call" else None)
        try:
            reader, writer = await asyncio.open_connection("127.0.0.1", port)
            got = await reader.readline()
        finally:
            sys.setprofile(None)
        writer.close()
        server.close()
        await server.wait_closed()
        return got, "data_received" in calls, "feed_data" in calls

    assert _run("vector2loop", look)[0] == (b"abc\n", False, False)
    assert _run("asyncio", look)[0] == (b"abc\n", True, True)


@pytest.mark.parametrize("debug", [False, True])
def test_cancelled_timers_leave_the_heap(debug):
    async def look():
        loop = asyncio.get_running_loop()
        for handle in [loop.call_later(3600, print) for _ in range(1000)]:
            handle.cancel()
        await asyncio.sleep(0.01)
        return loop._timer_count()

    assert _run("vector2loop", look, debug=debug)[0] < 200


def test_debug_mode_refuses_what_asyncio_refuses():
    async def wrong():
        loop, seen = asyncio.get_running_loop(), []

        async def coroutine():
            pass

        for call in (lambda: loop.call_soon(coroutine), lambda: loop.call_soon(1)):
            try:
                call()
            except TypeError as error:
                seen.append(str(error).split(",")[0])

        def elsewhere():
            try:
                loop.call_soon(print)
            except RuntimeError as error:
                seen.append(str(error))

        await asyncio.to_thread(elsewhere)
        loop.slow_callback_duration = 0.01
        loop.call_soon(time.sleep, 0.03)
        await asyncio.sleep(0.05)
        return seen

    assert _run("vector2loop", wrong, debug=True) == _run("asyncio", wrong, debug=True)


def test_a_slow_callback_is_logged_in_debug_mode(caplog):
    async def slow():
        asyncio.get_running_loop().slow_callback_duration = 0.01
        asyncio.get_running_loop().call_soon(time.sleep, 0.03)
        await asyncio.sleep(0.05)

    _run("vector2loop", slow, debug=True)
    assert any("took" in record.message and "sleep" in record.message for record in caplog.records)


@pytest.mark.parametrize("error", [KeyboardInterrupt, SystemExit])
@pytest.mark.parametrize("loop", ["asyncio", "vector2loop"])
def test_an_interrupt_leaves_the_loop(loop, error):
    loop, seen = _factory(loop)(), []

    def fail():
        raise error

    loop.call_soon(fail)
    loop.call_soon(seen.append, "kept for the next run")
    with pytest.raises(error):
        loop.run_forever()
    assert seen == [] and not loop.is_running()
    loop.call_soon(loop.stop)
    loop.run_forever()
    assert seen == ["kept for the next run"]
    loop.close()


@pytest.fixture
def ctrl_c():
    # A test run in the background of a shell is started with SIGINT ignored.
    old = signal.signal(signal.SIGINT, signal.default_int_handler)
    yield
    signal.signal(signal.SIGINT, old)


@unix_only
def test_ctrl_c_reaches_a_sleeping_loop(ctrl_c):
    loop = _factory("vector2loop")()
    timer = threading.Timer(0.1, signal.pthread_kill, (threading.get_ident(), signal.SIGINT))
    timer.start()
    loop.call_later(10, loop.stop)
    started = time.monotonic()
    with pytest.raises(KeyboardInterrupt):
        loop.run_forever()
    assert time.monotonic() - started < 5
    loop.close()


def test_async_generators_are_closed_at_the_end():
    def ran(name):
        closed = []

        async def numbers():
            try:
                while True:
                    yield 1
            finally:
                await asyncio.sleep(0)
                closed.append("closed")

        kept = []

        async def main():
            kept.append(numbers())
            await anext(kept[0])

        with asyncio.Runner(loop_factory=_factory(name)) as runner:
            runner.run(main())
        return closed

    assert ran("vector2loop") == ran("asyncio") == ["closed"]


def test_loops_one_after_the_other_leave_nothing():
    async def work():
        await asyncio.sleep(0.001)
        await asyncio.to_thread(int)
        return weakref.ref(asyncio.get_running_loop())

    def once():
        with asyncio.Runner(loop_factory=_factory("vector2loop")) as runner:
            return runner.run(work())

    once()
    gc.collect()
    files = _open_files()
    refs = [once() for _ in range(20)]
    gc.collect()
    assert _open_files() == files
    assert not [ref for ref in refs if ref() is not None]


def test_a_loop_that_is_not_closed_is_collected_and_says_so():
    loop = _factory("vector2loop")()
    loop.call_later(10, print, loop)
    left, right = socket.socketpair()
    loop.add_reader(left, print, loop)
    ref = weakref.ref(loop)
    with pytest.warns(ResourceWarning):
        del loop
        gc.collect()
    # The warning held it until here.
    gc.collect()
    assert ref() is None
    left.close()
    right.close()


# In a process of its own: the test run has threads by now, and Python calls a fork
# of such a process deprecated. Here a warning says that our loop left a thread.
FORKED = """
import asyncio, os
from vector2._event_loop import Vector2Loop

async def work():
    await asyncio.sleep(0.01)
    return 7

loop = Vector2Loop()
assert loop.run_until_complete(work()) == 7
child = os.fork()
if child == 0:
    code = 1
    try:
        with asyncio.Runner(loop_factory=Vector2Loop) as runner:
            code = 0 if runner.run(work()) == 7 else 1
    finally:
        os._exit(code)
assert os.waitpid(child, 0)[1] == 0
assert loop.run_until_complete(work()) == 7
loop.close()
"""


@unix_only
def test_a_forked_child_has_a_loop_of_its_own():
    command = [sys.executable, "-W", "error::DeprecationWarning", "-c", FORKED]
    ran = subprocess.run(command, capture_output=True, text=True, timeout=30)
    assert ran.returncode == 0 and "DeprecationWarning" not in ran.stderr, ran.stderr


def test_the_variable_chooses_the_loop(monkeypatch):
    from vector2._event_loop import Vector2Loop
    from vector2._loop import loop_factory

    class App:
        _loop_name = "uvloop"

    for said in ("vector2loop", "vector2Loop", "VECTOR2LOOP"):
        monkeypatch.setenv("VECTOR_LOOP", said)
        assert loop_factory(App()) is Vector2Loop
    assert Vector2Loop.__qualname__ == "Vector2Loop"
    monkeypatch.setenv("VECTOR_LOOP", "other")
    from vector2.errors import StartupError

    with pytest.raises(StartupError, match="vector2loop, uvloop or asyncio"):
        loop_factory(App())
    # The name it had before it was released is not known.
    monkeypatch.setenv("VECTOR_LOOP", "vector2")
    with pytest.raises(StartupError, match="vector2loop"):
        loop_factory(App())
    monkeypatch.delenv("VECTOR_LOOP")
    App._loop_name = "vector2loop"
    assert loop_factory(App()) is Vector2Loop
    App._loop_name = "asyncio"
    assert loop_factory(App()) is (asyncio.SelectorEventLoop if os.name == "nt" else None)


def test_vector_toml_chooses_the_loop_and_says_which_names_there_are(monkeypatch):
    from vector2 import App
    from vector2.errors import StartupError

    assert App(config="")._loop_name == "vector2loop"
    for name in ("vector2loop", "uvloop", "asyncio"):
        assert App(config=f'[server]\nloop = "{name}"\n')._loop_name == name
    with pytest.raises(StartupError, match="loop: must be one of.*vector2loop"):
        App(config='[server]\nloop = "fast"\n')


@check
async def multiple_writes_in_one_turn_coalesce():
    received = []

    async def handle(reader, writer):
        received.append(await reader.readexactly(15))
        writer.write(b"ok-")
        writer.write(b"done")
        writer.write_eof()
        writer.close()
        await writer.wait_closed()

    server, port = await _serve(handle)
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(b"head:")
    writer.writelines([b"body-", b"12345"])
    got = await reader.read()
    writer.close()
    await writer.wait_closed()
    server.close()
    await server.wait_closed()
    return received, got


STREAMS = sorted(name for name, function in CHECKS.items() if "_serve(" in inspect.getsource(function))


@pytest.mark.parametrize("name", STREAMS)
def test_as_asyncio_without_the_short_way_for_streams(monkeypatch, name):
    from vector2 import _event_loop

    monkeypatch.setattr(_event_loop, "FAST_STREAMS", False)
    assert _run("vector2loop", CHECKS[name]) == _run("asyncio", CHECKS[name])


def test_pooled_handles_do_not_leak_and_keep_contexts():
    ctx = contextvars.ContextVar("pool_ctx", default=0)

    async def work():
        loop = asyncio.get_running_loop()
        seen = 0

        def bump(val):
            nonlocal seen
            seen += val + ctx.get()

        for i in range(2000):
            ctx.set(i % 5)
            loop.call_soon(bump, 1)
        await asyncio.sleep(0)
        return seen

    assert _run("vector2loop", work) == _run("asyncio", work)


def test_interrupt_in_one_connection_does_not_stop_the_others():
    def run_case(name):
        loop = _factory(name)()
        loop.set_exception_handler(lambda _l, _c: None)

        class InterruptProto(asyncio.Protocol):
            def resume_writing(self):
                raise KeyboardInterrupt("stop")

        async def setup():
            peers = []
            for cls in (InterruptProto, asyncio.Protocol, asyncio.Protocol, asyncio.Protocol):
                srv = socket.create_server(("127.0.0.1", 0))
                a = socket.create_connection(srv.getsockname())
                b, _ = srv.accept()
                srv.close()
                for s in (a, b):
                    s.setblocking(False)
                t, _ = await loop.create_connection(cls, sock=a)
                peers.append((t, b))
            return peers

        conns = loop.run_until_complete(setup())
        try:
            def go():
                conns[0][0].write(b"z" * 200_000)
                for t, _ in conns[1:]:
                    t.write(b"hello")

            loop.call_soon(go)

            async def rest():
                await asyncio.sleep(0.05)

            for second in (False, True):
                if second:
                    for t, _ in conns[1:]:
                        t.write(b" again")
                try:
                    try:
                        conns[0][1].recv(1 << 20)
                    except BlockingIOError:
                        pass
                    loop.run_until_complete(rest())
                except KeyboardInterrupt:
                    pass
                try:
                    loop.run_until_complete(rest())
                except KeyboardInterrupt:
                    pass

            got = []
            for _, b in conns[1:]:
                chunks = []
                while True:
                    try:
                        d = b.recv(1024)
                    except BlockingIOError:
                        break
                    if not d:
                        break
                    chunks.append(d)
                got.append(b"".join(chunks))
            return got
        finally:
            for t, b in conns:
                t.close()
                b.close()
            loop.run_until_complete(asyncio.sleep(0.01))
            loop.close()

    assert run_case("asyncio") == [b"hello again"] * 3
    assert run_case("vector2loop") == [b"hello again"] * 3


def test_connection_lost_runs_after_close_returns():
    async def after_close():
        log = []

        class LogProto(asyncio.Protocol):
            def connection_lost(self, exc):
                log.append(("lost", type(exc).__name__))

        srv = socket.create_server(("127.0.0.1", 0))
        a = socket.create_connection(srv.getsockname())
        b, _ = srv.accept()
        srv.close()
        a.setblocking(False)
        b.setblocking(False)
        t, _ = await asyncio.get_running_loop().create_connection(LogProto, sock=a)
        t.write(b"hello")
        t.close()
        log.append("close returned")
        data = await asyncio.wait_for(asyncio.get_running_loop().sock_recv(b, 64), 2)
        await asyncio.sleep(0.02)
        b.close()
        return log, data

    assert _run("vector2loop", after_close) == _run("asyncio", after_close)


def test_abort_right_after_small_write_still_sends():
    async def abort_after_write():
        log = []

        class LogProto(asyncio.Protocol):
            def connection_lost(self, exc):
                log.append(("lost", type(exc).__name__))

        srv = socket.create_server(("127.0.0.1", 0))
        a = socket.create_connection(srv.getsockname())
        b, _ = srv.accept()
        srv.close()
        a.setblocking(False)
        b.setblocking(False)
        t, _ = await asyncio.get_running_loop().create_connection(LogProto, sock=a)
        t.write(b"hello")
        t.abort()
        log.append("abort returned")
        data = await asyncio.wait_for(asyncio.get_running_loop().sock_recv(b, 64), 2)
        await asyncio.sleep(0.02)
        b.close()
        return log, data

    assert _run("vector2loop", abort_after_write) == _run("asyncio", abort_after_write)


def test_two_loops_in_two_threads_do_not_crash():
    deterministic = """
import asyncio, gc, socket, sys, threading, time
name = sys.argv[1]
make = (lambda: __import__("vector2._event_loop", fromlist=["Vector2Loop"]).Vector2Loop()) if name == "vector2loop" else asyncio.SelectorEventLoop

t1_in_wait = threading.Event()
t1_freed = threading.Event()

def thread1():
    loop_a = make()
    async def wait_a():
        loop_a.call_later(0.01, t1_in_wait.set)
        await asyncio.sleep(0.06)
    loop_a.run_until_complete(wait_a())
    loop_a.close()
    del loop_a
    gc.collect()
    # Overwrite freed PyObject heap memory with new objects
    _junk = [[i] * 16 for i in range(500)]
    del _junk
    gc.collect()
    t1_freed.set()

t = threading.Thread(target=thread1)
t.start()
assert t1_in_wait.wait(5)
time.sleep(0.02)  # Ensure thread1 is inside epoll_wait with ACTIVE_CORE_PTR == loop_a

loop_b = make()
# While thread1 is sleeping in wait(), thread2 enters run_once_inner (saves prev = loop_a)
# Wait for 0.12s so thread1 finishes, closes & frees loop_a BEFORE loop_b finishes its turn.
loop_b.run_until_complete(asyncio.sleep(0.12))
assert t1_freed.wait(5)

# After loop_b.run_until_complete exits, ActiveCoreGuard restored prev == freed loop_a!
# Driving a StreamReadOp coroutine step touches the active-core pointer directly.
async def make_reader():
    srv = await asyncio.start_server(lambda r, w: None, "127.0.0.1", 0)
    r, w = await asyncio.open_connection("127.0.0.1", srv.sockets[0].getsockname()[1])
    w.close()
    srv.close()
    return r

r = loop_b.run_until_complete(make_reader())
op = r.readline()
try:
    op.send(None)
except StopIteration:
    pass
finally:
    op.close()
loop_b.close()
t.join(5)
"""
    stress = """
import asyncio, faulthandler, sys, threading, time
name = sys.argv[1]
faulthandler.enable()
sys.setswitchinterval(1e-4)
if name == "vector2loop":
    from vector2._event_loop import Vector2Loop as make
else:
    make = asyncio.SelectorEventLoop
LINE = b"y" * 900 + b"\\n"
BIG = LINE * 200
end = time.monotonic() + 1.5
errors = []

async def serve(r, w):
    try:
        while line := await r.readline():
            w.write(line)
        await w.drain()
    except ConnectionError:
        pass
    finally:
        w.close()

async def talk(port):
    r, w = await asyncio.open_connection("127.0.0.1", port, limit=4096)
    w.write(BIG)
    n = 0
    await asyncio.sleep(0)
    for _ in range(200):
        n += len(await r.readline())
    w.close()
    assert n == len(BIG)

async def main(seconds):
    server = await asyncio.start_server(serve, "127.0.0.1", 0, limit=4096)
    port = server.sockets[0].getsockname()[1]
    until = time.monotonic() + seconds
    while time.monotonic() < min(until, end):
        await asyncio.wait_for(asyncio.gather(*(talk(port) for _ in range(4))), 10)
    server.close()

def worker(who):
    try:
        while time.monotonic() < end:
            with asyncio.Runner(loop_factory=make) as runner:
                runner.run(main(0.01 if who else 99))
    except BaseException as exc:
        errors.append(f"{who}: {type(exc).__name__}: {exc}")

threads = [threading.Thread(target=worker, args=(n,), daemon=True) for n in range(2)]
for t in threads:
    t.start()
for t in threads:
    t.join(15)
assert not any(t.is_alive() for t in threads), "thread hung"
assert not errors, errors
"""
    for script in (deterministic, stress):
        for name in ("asyncio", "vector2loop"):
            res = subprocess.run([sys.executable, "-c", script, name], capture_output=True, text=True, timeout=20)
            assert res.returncode == 0, f"{name} failed (rc={res.returncode}): {res.stderr}"


def test_works_without_free_dict_watcher():
    script = """
import asyncio, ctypes, sys
name = sys.argv[1]
if name == "vector2loop":
    from vector2._event_loop import Vector2Loop as make
else:
    make = asyncio.SelectorEventLoop
CB = ctypes.PYFUNCTYPE(ctypes.c_int, ctypes.c_int, ctypes.py_object, ctypes.c_void_p, ctypes.c_void_p)
keep = CB(lambda *a: 0)
ctypes.pythonapi.PyDict_AddWatcher.argtypes = [CB]
try:
    while ctypes.pythonapi.PyDict_AddWatcher(keep) >= 0:
        pass
except RuntimeError:
    pass

async def serve(r, w):
    w.write(b"one\\n")
    await r.readline()
    w.write(b"two\\nrest")
    w.close()

async def main():
    server = await asyncio.start_server(serve, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    r, w = await asyncio.open_connection("127.0.0.1", port)
    said = [await r.readline()]
    w.write(b"x\\n")
    said.append(await r.readline())
    said.append(await asyncio.wait_for(r.read(), 3))
    r2, w2 = await asyncio.open_connection("127.0.0.1", port)
    said.append(await r2.readline())
    waiting = asyncio.create_task(r2.readline())
    await asyncio.sleep(0.05)
    r2.feed_eof()
    said.append(await asyncio.wait_for(waiting, 3))
    r2.set_exception(ValueError("set"))
    try:
        await asyncio.wait_for(r2.readline(), 3)
        said.append("NO ERROR")
    except ValueError:
        said.append("error seen")
    w.close()
    w2.close()
    server.close()
    return said

with asyncio.Runner(loop_factory=make) as runner:
    print(repr(runner.run(asyncio.wait_for(main(), 5))))
"""
    outputs = {}
    for name in ("asyncio", "vector2loop"):
        res = subprocess.run([sys.executable, "-c", script, name], capture_output=True, text=True, timeout=15)
        assert res.returncode == 0, f"{name} failed (rc={res.returncode}): {res.stderr}"
        assert res.stderr == "", f"{name} wrote to stderr: {res.stderr}"
        outputs[name] = res.stdout.strip()
    assert outputs["vector2loop"] == outputs["asyncio"]


def test_pooled_handle_weakref_does_not_alias():
    async def check():
        loop = asyncio.get_running_loop()
        seen = []
        h1 = loop.call_soon(seen.append, "first")
        ref = weakref.ref(h1)
        del h1
        await asyncio.sleep(0)
        h2 = loop.call_soon(seen.append, "second")
        await asyncio.sleep(0)
        return ref() is None, seen, h2.cancelled()

    assert _run("vector2loop", check)[0] == (True, ["first", "second"], False)
    assert _run("asyncio", check)[0] == (True, ["first", "second"], False)


def test_non_native_handle_reentrant_cancelled():
    async def check():
        loop = asyncio.get_running_loop()
        seen = []

        class CustomHandle:
            def __init__(self, target):
                self._target = target
                self._ran = False

            @property
            def _cancelled(self):
                if not self._ran:
                    self._ran = True
                    loop.call_soon(seen.append, "reentered")
                return True

            def _run(self):
                seen.append("bad")

            def cancel(self):
                pass

        for _ in range(120):
            loop.call_later(0.01, seen.append, "timer").cancel()
        loop._push_timer(loop.time() - 1.0, CustomHandle(seen))
        loop._push(CustomHandle(seen))
        await asyncio.sleep(0.02)
        return "bad" not in seen and "reentered" in seen

    assert _run("vector2loop", check)[0] is True


def test_nan_timer_does_not_busy_spin():
    async def check():
        loop = asyncio.get_running_loop()
        fired = []
        loop.call_later(float("nan"), fired.append, "nan")
        start = time.monotonic()
        await asyncio.sleep(0.05)
        elapsed = time.monotonic() - start
        return fired, elapsed >= 0.04

    fired, waited = _run("vector2loop", check)[0]
    assert fired == []
    assert waited


def test_cancelled_expired_timers_and_compact():
    async def check():
        loop = asyncio.get_running_loop()
        seen = []
        handles = [loop.call_later(0.005, seen.append, i) for i in range(150)]
        for h in handles[::2]:
            h.cancel()
        await asyncio.sleep(0.03)
        more = [loop.call_later(0.005, seen.append, f"b{i}") for i in range(40)]
        for h in more[:25]:
            h.cancel()
        await asyncio.sleep(0.03)
        return len(seen)

    assert _run("vector2loop", check)[0] == _run("asyncio", check)[0] == 90


def test_stream_read_all_large_and_take_bytes():
    payload = b"x" * (300 * 1024) + b"\n"

    async def check():
        async def serve(r, w):
            w.write(payload)
            await w.drain()
            w.close()

        server = await asyncio.start_server(serve, "127.0.0.1", 0, limit=4096)
        port = server.sockets[0].getsockname()[1]
        r, w = await asyncio.open_connection("127.0.0.1", port, limit=4096)
        got = await r.read()
        w.close()
        server.close()
        return got

    assert _run("vector2loop", check)[0] == payload
    assert _run("asyncio", check)[0] == payload


def test_transport_large_write_direct_and_writelines():
    payload = bytes(range(256)) * 1024  # 256 KiB

    async def check():
        async def serve(r, w):
            data = await r.readexactly(len(payload) + 10)
            w.write(data[:10])
            w.writelines([b"", data[10:], b""])
            await w.drain()
            w.close()

        server = await asyncio.start_server(serve, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        r, w = await asyncio.open_connection("127.0.0.1", port)
        w.write(b"0123456789")
        w.write(payload)
        await w.drain()
        got = await r.readexactly(len(payload) + 10)
        w.close()
        server.close()
        return len(got), got == b"0123456789" + payload

    assert _run("vector2loop", check)[0] == _run("asyncio", check)[0] == (len(payload) + 10, True)


def test_closed_transport_keeps_sockname_and_drops_socket():
    async def check():
        loop = asyncio.get_running_loop()
        done = loop.create_future()

        class P(asyncio.Protocol):
            def connection_made(self, t):
                self.t = t
                loop.call_later(0.02, t.close)

            def connection_lost(self, exc):
                now = self.t.get_extra_info("peername")
                loop.call_later(
                    0.02,
                    lambda: done.set_result((
                        now is not None,
                        self.t.get_extra_info("peername") == now,
                        self.t.get_extra_info("sockname") is not None,
                        self.t.get_extra_info("socket") is None,
                    )),
                )

        server = await loop.create_server(P, "127.0.0.1", 0)
        c = socket.create_connection(server.sockets[0].getsockname())
        res = await asyncio.wait_for(done, 3)
        c.close()
        server.close()
        return res

    assert _run("vector2loop", check)[0] == (True, True, True, True)


def test_set_watched_item_del_reentrancy():
    async def check():
        async def serve(r, w):
            await asyncio.sleep(0.05)
            w.close()

        server = await asyncio.start_server(serve, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        r, w = await asyncio.open_connection("127.0.0.1", port, limit=64)

        class FlipEof:
            def __bool__(self):
                return True

            def __del__(self):
                r._eof = True

        r._paused = FlipEof()
        r._buffer.extend(b"hi\n")
        data = await r.readline()
        after = await asyncio.wait_for(r.readline(), 1)
        w.close()
        server.close()
        return data, after

    assert _run("vector2loop", check)[0] == (b"hi\n", b"")


@unix_only
def test_lazy_self_pipe_works_with_signals():
    async def check():
        loop = asyncio.get_running_loop()
        got = []
        loop.add_signal_handler(signal.SIGUSR1, got.append, "sig")
        os.kill(os.getpid(), signal.SIGUSR1)
        await asyncio.sleep(0.02)
        loop.remove_signal_handler(signal.SIGUSR1)
        return got

    assert _run("vector2loop", check)[0] == ["sig"]
    assert _run("asyncio", check)[0] == ["sig"]



def test_a_time_that_is_no_number_stops_no_other_timer():
    """`inf - inf` has a sign that would put it before every other time."""
    async def look():
        loop = asyncio.get_running_loop()
        for when in (float("nan"), -float("nan"), float("inf") - float("inf")):
            loop.call_later(when, print)
            loop.call_at(when, print)
        await asyncio.wait_for(asyncio.sleep(0.01), 2)
        return True

    assert _run("vector2loop", look)[0]
