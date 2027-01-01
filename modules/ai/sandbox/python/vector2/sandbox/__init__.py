"""Runs Python text that nobody has checked, in an isolated process: the module
`sandbox`.

    @command(allow="code:run")
    async def calculate(self, code: str, sandbox: Inject[Sandbox]) -> str:
        done = await sandbox.run(code)
        return done.stdout.decode(errors="replace")

The code has no network, no files of the app, no environment and no other
process, and it has limits of time, memory and output. Where Linux cannot give
this, `run` raises and nothing of the text runs.

Declarations only; the isolation is in Rust.
"""

from dataclasses import dataclass

from vector2 import _engine, _loop

__all__ = ["Outcome", "Sandbox"]


@dataclass(frozen=True, slots=True)
class Outcome:
    """How a run ended. `returncode` is minus the number of the signal that
    ended the process."""

    returncode: int
    stdout: bytes
    stderr: bytes
    timed_out: bool
    truncated: bool

    @property
    def ok(self) -> bool:
        return self.returncode == 0 and not self.timed_out and not self.truncated


class Sandbox:
    """Injected by the app as a typed attribute or parameter. Who may make it run
    code is what the route that uses it says."""

    async def run(self, code: str, *, seconds: int | None = None) -> Outcome:
        """Runs `code` under the limits of `[sandbox]`; `seconds` may be shorter."""
        return Outcome(*await _engine.module_ask("sandbox.run/1", (code, seconds, _loop.asker.get()), None, ""))
