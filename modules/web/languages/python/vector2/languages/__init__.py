"""Typed translations for the language of a request."""

from dataclasses import dataclass

from vector2 import _engine

__all__ = ["Language"]


@dataclass(frozen=True, slots=True)
class Language:
    """The negotiated language of a handler, supplied by the engine."""

    tag: str

    def text(self, key: str, **values: object) -> str:
        """Look up a message and insert the given values as text."""
        args = self.tag, key, [(name, str(value)) for name, value in values.items()]
        return _engine.module_call("languages.text/1", args, str, "")
