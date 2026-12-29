"""Ask another agent over A2A 1.0: the module `a2a`.

    [billing]                              # or [a2a.billing]
    kind = "a2a"
    url = "https://billing.example"
    permission = "billing"

    @unit
    class Help:
        billing: Annotated[Remote, Named("billing")]

        @command(allow="billing")
        async def ask(self, question: str) -> str:
            answer = await self.billing.send(question)
            return answer.untrusted_text

The address and the token stand in the settings only. What comes back is data of
somebody else: give a model `quoted_text`, never `untrusted_text`, and never act
on it without your own checks.

Declarations only. The calls and the checks are in Rust.
"""

from dataclasses import dataclass

from vector2 import _engine, _loop

__all__ = ["Remote", "RemoteAnswer"]


@dataclass(frozen=True, slots=True)
class RemoteAnswer:
    """What another agent said. `state` is `message`, `completed`, `failed`,
    `input_required`, `working`, `submitted`, `canceled`, `rejected` or `auth_required`."""

    state: str
    untrusted_text: str
    quoted_text: str


class Remote:
    """One remote agent of the settings. Ask for it by type. With several in the
    settings, say which: `Annotated[Remote, Named("billing")]`."""

    def __init__(self, entry: str = ""):
        self._entry = entry

    async def send(self, text: str) -> RemoteAnswer:
        """Sends one message with the rights of the caller, and waits for the answer."""
        args = (_loop.asker.get(), self._entry, text)
        return RemoteAnswer(*await _engine.module_ask("a2a.send/1", args, None, ""))
