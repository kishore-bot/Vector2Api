"""Replace emails, phone numbers and literal strings before text leaves the process, and restore them.

`Privacy` is the app's typed choice: which fixed kinds (`"email"`, `"phone"`) to find, and an
optional hook that returns literal strings for one request. `Redaction` is one request's state.
The gateway creates one per call and never shares it.

Placeholders are `[EMAIL_<16 hex>]`, `[PHONE_<16 hex>]` or `[TEXT_<16 hex>]`. The hex is a hash of
the tenant, the kind and the value, so the same value gives the same placeholder on every call.
That keeps a cached document prefix byte-identical (provider caches stay valid), and a value gets
a different placeholder in each tenant. Anyone who knows a value and its tenant can still compute
its placeholder; that is the limit of this design.

Text that already looks like a placeholder (typed by a user or pasted from an answer) is itself
redacted as `TEXT`, so restoring gives back exactly what was typed. Restoring is one pass over the
reply, and it only restores placeholders made for this request. It is never applied to tool
arguments: those reach app code and other systems, and an email inserted into JSON can break it.

Not detected: names, street addresses, account numbers, and anything the app does not list.
Phone numbers are matched by digit count, so some formats are missed and some long numbers that
are not phones are replaced.
"""

import re
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from hashlib import sha256
from json import dumps

from vector2.core.errors import Invalid

KINDS = ("email", "phone")
MAX_LITERALS = 32
MAX_LITERAL = 200
MAX_MAPPED = 4096
_LABEL = {"email": "EMAIL", "phone": "PHONE"}
_EMAIL = r"[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(?:\.[A-Za-z0-9-]{1,63}){1,4}"
_PHONE = r"\+?[0-9](?:[ .()-]?[0-9]){6,14}"
_PLACEHOLDER = r"\[(?:EMAIL|PHONE|TEXT)_[0-9a-f]{16}\]"
_PLACEHOLDER_RE = re.compile(_PLACEHOLDER)
# Longest a placeholder can be. A stream holds back at most this much while a placeholder may still complete.
_MAX_PLACEHOLDER = 24


@dataclass(frozen=True, slots=True)
class Privacy:
    """Redaction choices. The default does nothing. `literals` is called once per request and
    returns strings to hide. If it raises, the call is refused rather than sent unredacted."""

    kinds: tuple[str, ...] = ()
    literals: Callable[[], Sequence[str]] | None = None

    def __post_init__(self) -> None:
        if type(self.kinds) is not tuple or any(kind not in KINDS for kind in self.kinds):
            raise ValueError("Redact only the kinds \"email\" and \"phone\".")

    @property
    def active(self) -> bool:
        return bool(self.kinds) or self.literals is not None


def _pattern(kinds: tuple[str, ...], literals: tuple[str, ...]) -> re.Pattern:
    # One alternation, so each position is matched once and a literal cannot cut into a placeholder.
    parts = []
    if literals:
        parts.append("(?P<text>" + "|".join(re.escape(literal) for literal in literals) + ")")
    parts.append("(?P<placeholder>" + _PLACEHOLDER + ")")
    if "email" in kinds:
        parts.append("(?P<email>" + _EMAIL + ")")
    if "phone" in kinds:
        parts.append("(?P<phone>" + _PHONE + ")")
    return re.compile("|".join(parts))


class Redaction:
    """The placeholders of one request. Create one per call."""

    def __init__(self, tenant: str, privacy: Privacy, literals: Sequence[str] = ()):
        literals = tuple(literals)
        if len(literals) > MAX_LITERALS or any(
            type(value) is not str or not value or len(value) > MAX_LITERAL for value in literals
        ):
            raise Invalid("Give up to 32 literal strings of 1 to 200 characters.")
        # Longest first, so a literal that contains another one is matched whole.
        self._literals = tuple(sorted(set(literals), key=len, reverse=True))
        self._tenant = tenant
        self._pattern = _pattern(privacy.kinds, self._literals)
        self._original: dict[str, str] = {}

    def redact(self, text: str) -> str:
        """Replace every match with its placeholder. Matches are found left to right in one pass."""
        def swap(match: re.Match) -> str:
            group = match.lastgroup
            if group in ("placeholder", "text"):
                return self._placeholder("TEXT", match.group(0))
            return self._placeholder(_LABEL[group], match.group(0))

        return self._pattern.sub(swap, text)

    def restore(self, text: str, *, json_text: bool = False) -> str:
        """Put the originals back, in one pass. With `json_text`, originals are escaped for a JSON string."""
        def back(match: re.Match) -> str:
            value = self._original.get(match.group(0))
            if value is None:
                return match.group(0)
            return dumps(value, ensure_ascii=False)[1:-1] if json_text else value

        return _PLACEHOLDER_RE.sub(back, text)

    def stream(self) -> "StreamRestorer":
        return StreamRestorer(self)

    def _placeholder(self, label: str, value: str) -> str:
        digest = sha256(f"{self._tenant}\0{label}\0{value}".encode("utf-8")).hexdigest()[:16]
        placeholder = f"[{label}_{digest}]"
        known = self._original.get(placeholder)
        if known is None:
            if len(self._original) >= MAX_MAPPED:
                raise Invalid("Too many values to redact in one request.")
            self._original[placeholder] = value
        elif known != value:
            raise Invalid("Two redacted values share one placeholder. Use a different value.")
        return placeholder


class StreamRestorer:
    """Restores placeholders in streamed text. A placeholder cut by a chunk border is held until it completes."""

    def __init__(self, redaction: Redaction):
        self._redaction = redaction
        self._held = ""

    def push(self, chunk: str) -> str:
        text = self._held + chunk
        cut = text.rfind("[")
        if cut != -1 and "]" not in text[cut:] and len(text) - cut < _MAX_PLACEHOLDER:
            self._held = text[cut:]
            text = text[:cut]
        else:
            self._held = ""
        return self._redaction.restore(text)

    def end(self) -> str:
        held, self._held = self._held, ""
        return self._redaction.restore(held)
