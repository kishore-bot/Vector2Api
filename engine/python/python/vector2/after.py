"""`@on_success(route)`: a method that hears of an answer once it is out.

    @service
    class Audit:
        @on_success(Tasks.add)
        async def added(self, task: Task, caller: Caller, log: Inject[Log]) -> None: ...

It runs after the commit and after the answer was handed to the network, so it
cannot change the answer or keep the client waiting. It may be lost when the
process dies; work that must happen belongs in a `@job` or a durable event."""

__all__ = ["on_success"]

# Every marked method: the engine says at the start which one is in no app.
_marked = []


def on_success(route):
    """Marks an `async def` method of a unit or a service. It takes the answer of
    `route`, and by type `call: Call`, `caller: Caller` or `Caller | None`, and
    values as `Inject[...]`. An error in it is only logged."""

    def mark(method):
        # Two of them on one method: the engine refuses it at the start.
        setattr(method, "__vector_twice__", hasattr(method, "__vector_on_success__"))
        setattr(method, "__vector_on_success__", route)
        _marked.append(method)
        return method

    return mark
