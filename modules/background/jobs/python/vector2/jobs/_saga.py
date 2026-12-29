"""`@saga` and `@step`: the marks, and `.start(...)`. Python only declares; the
module runs the steps and the undos."""

import functools
import inspect

from vector2 import _loop
from vector2._engine import module_ask
from vector2.jobs._mark import JobOptions

_ASKED = object()


def step(fn=None, /, *, undo=_ASKED, retries=3, deadline="30s", concurrency=1, priority=0, allow=None,
         undo_retries=10):
    """Marks an `async def` method as a step of a `@saga` class."""
    if fn is not None or undo is _ASKED:
        raise TypeError(
            '@step needs undo=: the name of the method that undoes it, such as @step(undo="refund"), '
            "or undo=None when it cannot be undone"
        )
    if undo is not None and (not isinstance(undo, str) or not undo):
        raise TypeError("undo= is the name of a method of the class, or None")

    def leave(function):
        options = JobOptions(
            retries=retries, deadline=deadline, concurrency=concurrency, priority=priority, allow=allow,
            part="step", undo=undo or "",
        )
        function.__vector2_step__ = (options, undo_retries)
        return function

    return leave


def saga(cls):
    """Marks a unit or a service whose `@step` methods run one after the other, in
    the order in which they stand in the class."""
    steps = [member for member in vars(cls).values() if hasattr(member, "__vector2_step__")]
    if not steps:
        raise TypeError(f"@saga {cls.__name__} has no @step")
    for place, function in enumerate(steps):
        options, undo_retries = function.__vector2_step__
        function.__vector_work__ = ("jobs", _placed(options, place))
        if options.undo:
            undo = vars(cls).get(options.undo)
            if not inspect.iscoroutinefunction(undo):
                raise TypeError(f"{cls.__name__}: undo={options.undo!r} is no async method of the class")
            if hasattr(undo, "__vector_work__") or hasattr(undo, "__vector2_step__"):
                raise TypeError(
                    f"{cls.__name__}.{options.undo} is a step, a job or the undo of another step. "
                    "Write one undo for each step, with no mark of its own"
                )
            undone = JobOptions(
                retries=undo_retries, deadline=options.deadline, concurrency=options.concurrency,
                priority=options.priority, allow=options.allow, part="undo",
            )
            undo.__vector_work__ = ("jobs", undone)
    return cls


def _placed(options: JobOptions, place: int) -> JobOptions:
    fields = {name: getattr(options, name) for name in options.__dataclass_fields__}
    fields["step"] = place
    return JobOptions(**fields)


class _BoundStep:
    """A step of one object."""

    def __init__(self, function, instance, name: str, key: str | None = None):
        self._function = function
        self._instance = instance
        self._name = name
        self._key = key
        functools.update_wrapper(self, function)
        inspect.markcoroutinefunction(self)

    def __call__(self, *args, **kwargs):
        return self._function(self._instance, *args, **kwargs)

    def options(self, *, key: str | None = None) -> "_BoundStep":
        return _BoundStep(self._function, self._instance, self._name, key)

    async def start(self, *args, **kwargs) -> str:
        from vector2.jobs._later import payload, writing

        given = payload(self._function, self._instance, args, kwargs)
        transaction = await writing(f"{self._name}.start")
        values = (self._name, given, self._key, _loop.asker.get(), transaction)
        return await module_ask("jobs.saga_start/1", values, None, "")


class StepMethod:
    """Stands in the class for a step, so that an object's method knows its name."""

    # As for a job method: the engine then runs the handler that starts a saga in
    # the scope of the modules, so `start` joins the transaction.
    __vector_direct__ = None

    def __init__(self, function, attribute: str):
        self._function = function
        self._attribute = attribute
        functools.update_wrapper(self, function)
        inspect.markcoroutinefunction(self)

    def __get__(self, instance, owner):
        if instance is None:
            return self._function
        return _BoundStep(self._function, instance, f"{owner.__name__}.{self._attribute}")
