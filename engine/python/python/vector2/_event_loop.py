"""Which event loop runs the app, and the face of our own one, vector2Loop.

`Vector2Loop` is asyncio's selector loop with the queues, the timers and the watched
files in Rust (`event_loop/` of the engine). What it does not name here or
there stays asyncio's own code: signals, subprocesses, DNS, TLS, UDP, servers."""

import asyncio
import functools
import os
import selectors
import socket
import sys
import warnings
import weakref

from vector2.errors import StartupError

# Our transport gives the data of a plain `StreamReader` to it by itself. False
# makes it call the protocol, as for any other one.
FAST_STREAMS = True


class _Ready:
    """Where asyncio's own code puts a handle of asyncio."""

    __slots__ = ("_core",)

    def __init__(self, core):
        self._core = weakref.ref(core)

    def append(self, handle):
        core = self._core()
        if core is not None:
            core._push(handle)

    def clear(self):
        """Closing drops the whole core."""

    def __len__(self):
        core = self._core()
        return 0 if core is None else core._ready_count()


class _Selector:
    """What asyncio's own code asks a selector: the transports, in their repr."""

    __slots__ = ("_core",)

    def __init__(self, core):
        self._core = weakref.ref(core)

    def get_key(self, fd):
        core = self._core()
        events = 0 if core is None else core._interest(fd)
        if not events:
            raise KeyError(fd)
        return selectors.SelectorKey(fd, fd, events, None)

    def get_map(self):
        return None

    def close(self):
        core = self._core()
        if core is not None:
            core._close_core()


def _stream_originals():
    """What asyncio's own streams are made of, or None when one is replaced
    already: then the short way is not taken at all."""
    from asyncio import streams

    from vector2._engine import fast_read, fast_readexactly, fast_readline, fast_readuntil

    protocol, reader = streams.StreamReaderProtocol, streams.StreamReader
    functions = (protocol.data_received, reader.feed_data, reader._wakeup_waiter)
    for function, name in zip(functions, ("data_received", "feed_data", "_wakeup_waiter")):
        code = getattr(function, "__code__", None)
        if code is None or code.co_name != name or code.co_filename != streams.__file__:
            return None

    class _FastStreamReader(reader):
        __slots__ = ()

        def readline(self):
            return fast_readline(self)

        def readuntil(self, separator=b"\n"):
            return fast_readuntil(self, separator)

        def read(self, n=-1):
            return fast_read(self, n)

        def readexactly(self, n):
            return fast_readexactly(self, n)

    return (protocol, functions[0], reader, functions[1], functions[2], _FastStreamReader)


def _extra_value(sock, name, trsock):
    if name == "socket":
        return trsock.TransportSocket(sock)
    if name == "sockname":
        try:
            return sock.getsockname()
        except OSError:
            return None
    if name == "peername":
        try:
            return sock.getpeername()
        except OSError:
            return None
    return _MISSING


_MISSING = object()


def _preserve_close_extra(transport, sock):
    extra = transport._extra
    if extra is None or "sockname" not in extra:
        transport.get_extra_info("sockname")
        extra = transport._extra
    if extra is None or "peername" not in extra:
        transport.get_extra_info("peername")
        extra = transport._extra
    sock.close()
    if extra is not None:
        extra.pop("socket", None)


def _transport_class():
    from asyncio import base_events, constants, futures, log, protocols, trsock

    from vector2._engine import TcpTransport

    originals = _stream_originals()

    class _Transport(TcpTransport):
        """The start, the end and the errors, as asyncio's socket transport."""

        __slots__ = ("_extra", "_server", "__weakref__")
        _start_tls_compatible = True
        _sendfile_compatible = constants._SendfileMode.TRY_NATIVE

        def __init__(self, loop, sock, context, protocol, waiter, extra, server):
            self._extra = dict(extra) if extra else None
            self._server = server
            self.set_protocol(protocol)
            if server is not None:
                server._attach(self)
            loop._transports[self._sock_fd] = self
            try:
                base_events._set_nodelay(sock)
            except OSError:
                pass  # reset already: the next read or write says it
            loop.call_soon(protocol.connection_made, self, context=context)
            # Reading starts only when `connection_made` was called.
            loop.call_soon(self._start_reading, context=context)
            if waiter is not None:
                loop.call_soon(futures._set_result_unless_cancelled, waiter, None, context=context)

        def set_protocol(self, protocol):
            buffered = isinstance(protocol, protocols.BufferedProtocol)
            stream = originals if FAST_STREAMS and originals and type(protocol) is originals[0] else None
            if stream is not None:
                weak = getattr(protocol, "_stream_reader_wr", None)
                if weak is not None:
                    stream_reader = weak()
                    if stream_reader is not None and type(stream_reader) is originals[2]:
                        stream_reader.__class__ = originals[5]
            self._set_protocol(protocol, buffered, stream)

        def _make_empty_waiter(self):
            # For `loop.sendfile`: done once nothing waits to be written.
            if self._empty_waiter is not None:
                raise RuntimeError("Empty waiter is already set")
            waiter = self._loop.create_future()
            self._set_empty_waiter(waiter)
            if not self.get_write_buffer_size():
                waiter.set_result(None)
            return waiter

        def _reset_empty_waiter(self):
            self._set_empty_waiter(None)

        def get_extra_info(self, name, default=None):
            extra = self._extra
            if extra is not None and name in extra:
                return extra[name]
            sock = self._sock
            if sock is None:
                return default
            value = _extra_value(sock, name, trsock)
            if value is _MISSING:
                return default
            if extra is None:
                extra = {}
                self._extra = extra
            extra[name] = value
            return value

        def set_write_buffer_limits(self, high=None, low=None):
            if high is None:
                high = 64 * 1024 if low is None else 4 * low
            if low is None:
                low = high // 4
            if not high >= low >= 0:
                raise ValueError(f"high ({high!r}) must be >= low ({low!r}) must be >= 0")
            self._set_limits(high, low)

        def _flow(self, name):
            protocol = self.get_protocol()
            try:
                getattr(protocol, name)()
            except (SystemExit, KeyboardInterrupt):
                raise
            except BaseException as exc:
                self._loop.call_exception_handler(
                    {"message": f"protocol.{name}() failed", "exception": exc, "transport": self, "protocol": protocol}
                )

        def _fatal_error(self, exc, message="Fatal error on transport"):
            if isinstance(exc, OSError):
                if self._loop.get_debug():
                    log.logger.debug("%r: %s", self, message, exc_info=True)
            else:
                self._loop.call_exception_handler(
                    {"message": message, "exception": exc, "transport": self, "protocol": self.get_protocol()}
                )
            self._force_close(exc)

        def _call_connection_lost(self, exc):
            sock, protocol, server = self._sock, self.get_protocol(), self._server
            try:
                if protocol is not None:
                    protocol.connection_lost(exc)
            finally:
                if sock is not None:
                    _preserve_close_extra(self, sock)
                if self._empty_waiter is not None and not self._empty_waiter.done():
                    self._empty_waiter.set_exception(ConnectionError("Connection is closed by peer"))
                self._release()
                if server is not None:
                    self._server = None
                    server._detach(self)

        def __repr__(self):
            info = ["TcpTransport"]
            if self._sock is None:
                info.append("closed")
            elif self.is_closing():
                info.append("closing")
            info.append(f"fd={self._sock_fd} bufsize={self.get_write_buffer_size()}")
            return "<{}>".format(" ".join(info))

        def __del__(self, _warn=warnings.warn):
            sock = self._sock
            if sock is not None:
                _warn(f"unclosed transport {self!r}", ResourceWarning, source=self)
                sock.close()
                self._release()
                server = self._server
                if server is not None:
                    self._server = None
                    server._detach(self)

    return _Transport


@functools.cache
def _build():
    from asyncio import base_events

    from vector2._engine import LoopCore

    transport = _transport_class()

    class Vector2Loop(LoopCore, asyncio.SelectorEventLoop):
        def __init__(self):
            super().__init__(_Selector(self))
            self._ready = _Ready(self)

        def _make_self_pipe(self):
            self._ssock = None
            self._csock = None

        def _close_self_pipe(self):
            if getattr(self, "_ssock", None) is not None:
                super()._close_self_pipe()

        if sys.platform != "win32":
            def add_signal_handler(self, sig, callback, *args):
                self._check_closed()
                if self._ssock is None:
                    super()._make_self_pipe()
                return super().add_signal_handler(sig, callback, *args)

        def _make_socket_transport(self, sock, protocol, waiter=None, *, extra=None, server=None, context=None):
            # TLS builds asyncio's own transport and does not come here.
            if sock.family not in (socket.AF_INET, socket.AF_INET6):
                given = {} if context is None else {"context": context}
                return super()._make_socket_transport(sock, protocol, waiter, extra=extra, server=server, **given)
            self._ensure_fd_no_transport(sock)
            return transport(self, sock, context, protocol, waiter, extra, server)

        async def _sendfile_fallback(self, transp, file, offset=0, count=None):
            # asyncio's own wants a subclass of its flow control. A file that
            # `sendfile` cannot take is read and written here.
            if not isinstance(transp, transport):
                return await super()._sendfile_fallback(transp, file, offset, count)
            if offset:
                file.seek(offset)
            total = 0
            try:
                while True:
                    size = 256 * 1024 if count is None else min(count - total, 256 * 1024)
                    if size <= 0:
                        return total
                    data = await self.run_in_executor(None, file.read, size)
                    if not data:
                        return total
                    if transp.is_closing():
                        raise ConnectionError("Connection is closed by peer")
                    transp.write(data)
                    drained = transp._make_empty_waiter()
                    try:
                        await drained
                    finally:
                        transp._reset_empty_waiter()
                    total += len(data)
            finally:
                if total > 0 and hasattr(file, "seek"):
                    file.seek(offset + total)

        def set_debug(self, enabled):
            self._set_debug_flag(bool(enabled))
            super().set_debug(enabled)

        def _call_at_debug(self, when, callback, args, context):
            # asyncio checks and makes its own handle, then it moves to our heap.
            timer = base_events.BaseEventLoop.call_at(self, when, callback, *args, context=context)
            self._scheduled.clear()
            self._push_timer(when, timer)
            return timer

        def _slow(self, handle, took):
            base_events.logger.warning("Executing %s took %.3f seconds", base_events._format_handle(handle), took)

    Vector2Loop.__module__ = __name__
    Vector2Loop.__qualname__ = "Vector2Loop"
    return Vector2Loop


def __getattr__(name):
    # Made when first asked for: available on Linux, macOS, and Windows.
    if name == "Vector2Loop" and sys.platform in ("linux", "darwin", "win32"):
        return _build()
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def fitting_loop():
    """The loop that runs now. The usual one of Windows cannot wait for the engine."""
    loop = asyncio.get_running_loop()
    if sys.platform == "win32" and not isinstance(loop, asyncio.SelectorEventLoop):
        raise StartupError("On Windows, use asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop).")
    return loop


def chosen(named, uvloop):
    """The factory for `asyncio.run`: what VECTOR_LOOP says, else `named`, which is
    what `[server] loop` says. `uvloop` gives the factory of uvloop."""
    wanted = os.environ.get("VECTOR_LOOP") or named
    # Its name is written vector2Loop: any case chooses it.
    if wanted.lower() == "vector2loop":
        if sys.platform not in ("linux", "darwin", "win32"):
            raise StartupError('vector2loop does not run on this system. Set loop = "asyncio" in [server].')
        return _build()
    if wanted not in ("uvloop", "asyncio"):
        raise StartupError(f"Set VECTOR_LOOP to vector2loop, uvloop or asyncio, not {wanted!r}.")
    if sys.platform == "win32":
        return asyncio.SelectorEventLoop
    return None if wanted == "asyncio" else uvloop()
