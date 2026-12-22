"""Where slow plain functions run, so that they do not hold up requests."""

import asyncio
import contextvars
import functools
import importlib
import inspect
import os
import threading
from collections.abc import Callable, Coroutine
from concurrent.futures import BrokenExecutor
from typing import TYPE_CHECKING, Any

from vector2.core.errors import Overloaded
from vector2.runtime import pulse

if TYPE_CHECKING:
    from concurrent.futures import Executor


class Pool:
    """A fixed number of threads with a bounded queue. Starts on first use.

    Give work that may get stuck a pool of its own. Then it cannot take the
    threads of everything else: `reports = Pool("reports", size=2, queue=20)`.
    """

    def __init__(self, name: str, *, size: int, queue: int):
        if size < 1 or queue < 0:
            raise ValueError("a pool needs a size of 1 or more and a queue of 0 or more")
        self.name = name
        self.size = size
        self.queue = queue
        self._used = 0
        self._lock = threading.Lock()
        self._executor: "Executor | None" = None

    def _start(self) -> "Executor":
        # Loaded on first use, because most apps need no pool.
        from concurrent.futures import ThreadPoolExecutor

        return ThreadPoolExecutor(self.size, thread_name_prefix=f"vector2-{self.name}")

    def _call(self, function: Callable, args: tuple, kwargs: dict) -> tuple:
        # Context variables are visible in the thread, as with asyncio.to_thread.
        return (contextvars.copy_context().run, function, *args), kwargs

    async def run(self, function: Callable, /, *args: Any, **kwargs: Any) -> Any:
        """Runs a plain function here and waits for its result.

        Python cannot stop a running function. When the caller is cancelled, it
        goes on at once, and the function keeps its place until it returns.
        """
        call, named = self._call(function, args, kwargs)
        with self._lock:
            if self._used >= self.size + self.queue:
                raise Overloaded(f"too much work for the pool {self.name!r}")
            if self._executor is None:
                self._executor = self._start()
            executor = self._executor
            future = executor.submit(*call, **named)
            self._used += 1
        # Runs in another thread, or at once when the work is already done.
        future.add_done_callback(self._finished)
        try:
            with pulse._during("outside"):
                return await asyncio.wrap_future(future)
        except BrokenExecutor:
            # A worker process was killed. The next call gets new ones.
            with self._lock:
                if self._executor is executor:
                    self._executor = None
            raise

    def _finished(self, _future: object) -> None:
        with self._lock:
            self._used -= 1

    def _check(self, function: Callable) -> None:
        pass


class _Processes(Pool):
    def _start(self) -> "Executor":
        from concurrent.futures import ProcessPoolExecutor
        from multiprocessing import get_all_start_methods, get_context

        # Never a fork: this process has threads that would be missing in it.
        # Windows has no forkserver, so it starts fresh processes instead.
        method = "forkserver" if "forkserver" in get_all_start_methods() else "spawn"
        return ProcessPoolExecutor(self.size, mp_context=get_context(method))

    def _call(self, function: Callable, args: tuple, kwargs: dict) -> tuple:
        self._check(function)
        return (_in_worker, function.__module__, function.__qualname__, *args), kwargs

    def _check(self, function: Callable) -> None:
        names = list(inspect.signature(function).parameters)
        if "<" in function.__qualname__ or names[:1] == ["self"]:
            raise TypeError(
                f"{function.__qualname__} cannot run on cpu. It runs in another process, "
                "so it must be a function at the top of a module that gets all it needs as arguments."
            )


def _in_worker(module: str, qualname: str, /, *args: Any, **kwargs: Any) -> Any:
    function: Any = importlib.import_module(module)
    for name in qualname.split("."):
        function = getattr(function, name)
    return getattr(function, _PLAIN, function)(*args, **kwargs)


_PLAIN = "__vector_plain__"

blocking = Pool("blocking", size=4, queue=64)
"""Threads for libraries and files that make the caller wait."""

_CPUS = os.process_cpu_count() or 1
# Windows allows at most 61 processes in one pool.
cpu = _Processes("cpu", size=min(_CPUS, 61) if os.name == "nt" else _CPUS, queue=64)
"""Processes for calculations. Arguments and results are copied."""


def on[**P, T](pool: Pool) -> Callable[[Callable[P, T]], Callable[P, Coroutine[Any, Any, T]]]:
    """Moves a plain function into a pool. The caller awaits it.

        @on(blocking)
        def read_report(path: str) -> bytes: ...

        data = await read_report("q3.pdf")

    A full pool raises `Overloaded`, which a client sees as a 503.
    """

    def move(function: Callable[P, T]) -> Callable[P, Coroutine[Any, Any, T]]:
        if inspect.iscoroutinefunction(function) or inspect.isgeneratorfunction(function):
            raise TypeError(f"{function.__qualname__}: @on is for plain functions, without async or yield")
        pool._check(function)

        @functools.wraps(function)
        async def moved(*args: P.args, **kwargs: P.kwargs) -> T:
            return await pool.run(function, *args, **kwargs)

        setattr(moved, _PLAIN, function)
        return moved

    return move
