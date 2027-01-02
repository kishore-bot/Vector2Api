# Sagas

Work in several steps, where a later failure takes back the earlier steps. A
saga is a unit or a service marked `@saga`. Sagas are part of the module `jobs`.

```python
from vector2.jobs import saga, step

@saga
@unit
class Checkout:
    @step(undo="release")
    async def reserve(self, order: str) -> Reservation: ...

    async def release(self, order: str, reserve: Reservation) -> None: ...

    @step(undo="refund", retries=5, deadline="1m")
    async def charge(self, order: str, reserve: Reservation) -> Payment: ...

    async def refund(self, charge: Payment) -> None: ...

    @step(undo=None)
    async def mail(self, order: str, charge: Payment) -> None: ...

    @command
    async def buy(self, order: str) -> str:
        return await self.reserve.start(order)
```

## Steps

- The steps run in the order in which they stand in the class, one at a time.
- `start` is called on the first step. Its parameters are the input of the saga.
- A later step or an undo gets, by name, an input of the saga or the answer of an
  earlier step. An undo may also take the answer of its own step. Other names are
  refused when the app starts.
- `undo` must be written. `undo=None` says that the step cannot be undone. An
  undo belongs to one step and has no mark of its own.
- A step runs at least once. `job_id()` is the same over all its tries: give it
  to the other system, so that a second try does nothing.
- The answers together are at most 64 KiB; return ids. A step whose answer does
  not fit is undone, and the saga is taken back.
- `allow` of every step and undo is checked at `start`. The steps run for the
  tenant and user who started it, with the rights of today.
- `options(key=order).start(order)`: while a saga with this key runs, its id is
  given.

## When a step fails

A step that is dead (no try left) starts the undos of the steps before it, the
latest first. Each undo runs at least once, with `undo_retries` of its step (10 by
default). The dead step itself is not undone: make a step do all of its work or
none. A step that passed its `deadline` may have done its work in the other system
all the same. When that matters, such as for a charge, ask the other system for
`job_id()` at the start of each try, or split the step: one that prepares and can
be undone, and one that confirms.

An undo that is dead stops the saga. It is never passed over:

```sh
vector2 jobs sagas                       # running, undoing and stopped
vector2 jobs sagas retry ID              # the same job again, with the same id
```

Outside dev add `--confirm ID`. `jobs retry` and `jobs drop` refuse the job of a
saga that has not ended.

An erase of a person (module `userdata`) keeps a saga of that person that has not
ended. A stopped undo runs again each time the erase comes back. While it cannot
end, the erase is not done; a saga stopped for another reason needs
`vector2 jobs sagas retry`.

## Changed classes

A saga keeps the names of its steps and undos. If they are renamed, moved, added
or removed while it runs, its jobs do not run: a warning in the log says which
saga waits. Put the steps back until it has ended. During a deploy, a worker with
the old code leaves the sagas of the new one waiting.

## Stored

`v2_job_sagas` has one row for each saga: its input, the step it is at and the
answers. The end of a job and the next step are written in one transaction, so a
saga goes on after a crash. Run `vector2 migrate` once after an update. An ended
saga is removed after `[jobs] keep`; a stopped one stays.
