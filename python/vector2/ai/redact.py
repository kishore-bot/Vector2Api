"""Replace emails, phone numbers and literal strings before text leaves the process, and restore them.

`Privacy` is the app's typed choice: which fixed kinds (`"email"`, `"phone"`) to find, and an
optional hook that returns literal strings for one request. `Redaction` is one request's state.
The gateway creates one per call and never shares it.

Two placeholder forms exist:

- With a tenant (the gateway always passes one): `[EMAIL_<16 hex>]`. The hex is an HMAC-SHA256,
  keyed with the app's secret `ai.redact_key`, over the tenant, the kind and the value. The same value
  gives the same placeholder on every call, so a cached document prefix stays byte-identical and
  provider caches stay valid. Without the key, a provider cannot compute the placeholder of a
  phone number and test guesses. The key is never the provider's key.
- Without a tenant (`Redaction(literals=...)` directly): numbered, `[EMAIL_1]`, in order of first
  appearance in the request. This form is for one-off use. It is not stable across calls.

Text that already looks like a placeholder (typed by a user or pasted from an answer) is itself
redacted as `TEXT`, so restoring gives back exactly what was typed. Restoring is one pass over the
reply, and it only restores placeholders made for this request. It is never applied to tool
arguments: those reach app code and other systems, and an email inserted into JSON can break it.

Not detected: names, street addresses, account numbers, and anything the app does not list.
Phone numbers are matched by digit count, so some formats are missed and some long numbers that
are not phones are replaced. Literal strings are matched exactly, case-sensitive.
"""

import hmac
import re
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from hashlib import sha256
from json import dumps

from vector2.config.secret import Secret
from vector2.core.errors import Invalid

KINDS = ("email", "phone")
MAX_TEXT = 65536
MAX_LITERALS = 32
MAX_LITERAL = 200
MAX_MAPPED = 4096
MIN_KEY_CHARS = 32
_LABEL = {"email": "EMAIL", "phone": "PHONE"}
_EMAIL = r"[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(?:\.[A-Za-z0-9-]{1,63}){1,4}"
_PHONE = r"\+?[0-9](?:[ .()-]?[0-9]){6,14}"
_PLACEHOLDER = r"\[(?:EMAIL|PHONE|TEXT)_(?:[0-9]{1,6}|[0-9a-f]{16})\]"
_PLACEHOLDER_RE = re.compile(_PLACEHOLDER)
# Longest a placeholder can be. A stream holds back at most this much while a placeholder may still complete.
_MAX_PLACEHOLDER = 24


@dataclass(frozen=True, slots=True)
class Privacy:
    """Redaction choices. The default does nothing. `literals` is called once per request and
    returns strings to hide. If it raises, the call is refused rather than sent unredacted."""

    kinds: tuple[str, ...] = ()
    literals: Callable[[], Sequence[str]] | None = None
    # The HMAC key for placeholders. It is hidden from repr and from logs.
    key: Secret | None = field(default=None, repr=False)

    def __post_init__(self) -> None:
        if type(self.kinds) is not tuple or any(kind not in KINDS for kind in self.kinds):
            raise ValueError("Redact only the kinds \"email\" and \"phone\".")
        if self.key is not None and (type(self.key) is not Secret or len(self.key.reveal()) < MIN_KEY_CHARS):
            raise ValueError(f"The redaction key needs at least {MIN_KEY_CHARS} characters.")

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
    """The placeholders of one request. Create one per call and do not share it.

    `Redaction(literals=...)` is the numbered form, for one-off use. The gateway passes `tenant=`,
    `privacy=` and a `limit` in bytes, and gets the stable form."""

    def __init__(self, literals=(), *, tenant: str | None = None, privacy: Privacy | None = None,
                 limit: int = MAX_TEXT):
        literals = tuple(literals)
        if len(literals) > MAX_LITERALS or any(
            type(value) is not str or not value or len(value) > MAX_LITERAL for value in literals
        ):
            raise Invalid("Give up to 32 literal strings of 1 to 200 characters.")
        if type(limit) is not int or not 1 <= limit <= 262144:
            raise Invalid("Redact text of at most 256 KiB.")
        kinds = (KINDS if privacy is None else privacy.kinds)
        # Longest first, so a literal that contains another one is matched whole.
        self._literals = tuple(sorted(set(literals), key=len, reverse=True))
        self._tenant, self._limit = tenant, limit
        self._key = None if privacy is None or privacy.key is None else privacy.key.reveal().encode("utf-8")
        if tenant is not None and self._key is None:
            raise Invalid("Redaction with a tenant needs the app's redaction key.")
        self._pattern = _pattern(kinds, self._literals)
        self._original: dict[str, str] = {}
        self._issued: dict[tuple[str, str], str] = {}
        self._count: dict[str, int] = {}

    def redact(self, text: str) -> str:
        """Replace every match with its placeholder. Matches are found left to right in one pass."""
        if type(text) is not str or len(text) > self._limit:
            raise Invalid("Redact text within the configured size.")

        def swap(match: re.Match) -> str:
            group = match.lastgroup
            if group in ("placeholder", "text"):
                return self._placeholder("TEXT", match.group(0))
            return self._placeholder(_LABEL[group], match.group(0))

        return self._pattern.sub(swap, text)

    def restore(self, text: str, *, json_text: bool = False) -> str:
        """Put the originals back, in one pass. With `json_text`, originals are escaped for a JSON string."""
        if type(text) is not str or len(text) > self._limit:
            raise Invalid("Restore text within the configured size.")

        def back(match: re.Match) -> str:
            value = self._original.get(match.group(0))
            if value is None:
                return match.group(0)
            return dumps(value, ensure_ascii=False)[1:-1] if json_text else value

        return _PLACEHOLDER_RE.sub(back, text)

    def stream(self) -> StreamRestorer:
        return StreamRestorer(self)

    def _placeholder(self, label: str, value: str) -> str:
        if self._tenant is None:
            known = self._issued.get((label, value))
            if known is None:
                if len(self._original) >= MAX_MAPPED:
                    raise Invalid("Too many values to redact in one request.")
                self._count[label] = self._count.get(label, 0) + 1
                known = f"[{label}_{self._count[label]}]"
                self._issued[(label, value)] = known
                self._original[known] = value
            return known
        digest = hmac.new(self._key, f"{self._tenant}\0{label}\0{value}".encode(), sha256).hexdigest()[:16]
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
