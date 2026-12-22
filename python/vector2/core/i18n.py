"""Message catalogs: one `<tag>.toml` file per language, in the app's `locales/` folder.

    # locales/en.toml
    [error]
    not_found = "There is no such {what}."

    [mail]
    welcome = "Hello {name}, your account is ready."

    # code
    catalog = Catalog.load(project / "locales")
    catalog.text("error.not_found", "de-CH", what="Bestellung")

Keys are dotted (`error.not_found`). A locale is looked up in this order: the
exact tag (`pt-BR`), its language (`pt`), then the default locale (`en`). A key
that the default locale lacks is a startup error. Placeholders are `{name}`
and only plain names are allowed, so a translator cannot run code.
"""

import re
import tomllib
from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import Any

from vector2.core.errors import Invalid, StartupError

DEFAULT = "en"
MAX_HEADER = 512
MAX_ENTRIES = 16
_TAG = re.compile(r"[a-z]{2,3}(?:-[A-Za-z0-9]{1,8})*")
_PLACEHOLDER = re.compile(r"\{([a-z_][a-z0-9_]{0,63})\}")
_MAX_TEXT = 4096


def negotiate(accept_language: str | None, available: Iterable[str], default: str = DEFAULT) -> str:
    """The locale for an `Accept-Language` header. Takes the best quality
    first, then an exact tag, then the language alone. Unknown or broken
    input gives the default."""
    choices = {tag.lower(): tag for tag in available}
    if not accept_language or len(accept_language) > MAX_HEADER:
        return default
    ranked = []
    for part in accept_language.split(",")[:MAX_ENTRIES]:
        tag, _, rest = part.strip().partition(";")
        tag = tag.strip().lower()
        quality = 1.0
        rest = rest.strip()
        if rest.startswith("q="):
            try:
                quality = float(rest[2:])
            except ValueError:
                continue
        if tag and 0 < quality <= 1.0:
            ranked.append((quality, tag))
    for _, tag in sorted(ranked, key=lambda item: -item[0]):
        if tag == "*":
            break
        if tag in choices:
            return choices[tag]
        base = tag.split("-", 1)[0]
        if base in choices:
            return choices[base]
    return default


def _flatten(table: Mapping[str, Any], prefix: str = "") -> dict[str, str]:
    found: dict[str, str] = {}
    for name, value in table.items():
        full = f"{prefix}{name}"
        if isinstance(value, Mapping):
            found.update(_flatten(value, full + "."))
        elif isinstance(value, str):
            found[full] = value
        else:
            raise StartupError(f"locales: {full} must be text")
    return found


def _checked_text(key: str, text: str) -> None:
    if len(text.encode("utf-8")) > _MAX_TEXT:
        raise StartupError(f"locales: {key} is longer than {_MAX_TEXT} bytes")
    count = len(_PLACEHOLDER.findall(text))
    if "\0" in text or text.count("{") != count or text.count("}") != count:
        raise StartupError(f"locales: {key} has a brace that is not a plain {{name}} placeholder")


class Catalog:
    def __init__(self, tables: Mapping[str, Mapping[str, str]], *, default: str = DEFAULT) -> None:
        if default not in tables:
            raise StartupError(f"locales: there is no {default}.toml, the default locale")
        self._tables: dict[str, dict[str, str]] = {}
        for tag, table in tables.items():
            if not _TAG.fullmatch(tag):
                raise StartupError(f"locales: {tag!r} is not a language tag, such as en or pt-BR")
            for key, text in table.items():
                _checked_text(f"{tag}:{key}", text)
            self._tables[tag] = dict(table)
        self.default = default
        known = set(self._tables[default])
        for tag, table in self._tables.items():
            extra = sorted(set(table) - known)
            if tag != default and extra:
                raise StartupError(f"locales/{tag}.toml has keys that {default}.toml does not: {', '.join(extra)}")

    @classmethod
    def load(cls, folder: str | Path, *, default: str = DEFAULT) -> "Catalog":
        """Reads every `*.toml` file in the folder. The file name is the language tag."""
        root = Path(folder)
        if not root.is_dir():
            raise StartupError(f"there is no locales folder at {root}")
        tables = {}
        for path in sorted(root.glob("*.toml")):
            try:
                data = tomllib.loads(path.read_text(encoding="utf-8"))
            except (tomllib.TOMLDecodeError, UnicodeDecodeError) as error:
                raise StartupError(f"{path.name} is not valid TOML: {error}") from error
            tables[path.stem] = _flatten(data)
        return cls(tables, default=default)

    @property
    def locales(self) -> tuple[str, ...]:
        return tuple(self._tables)

    def _exact(self, tag: str) -> str | None:
        for known in self._tables:
            if known.lower() == tag.lower():
                return known
        return None

    def choose(self, locale: str | None) -> str:
        """The catalog that answers for `locale`: exact tag, then its language, then the default."""
        if locale:
            for tag in (locale, locale.split("-", 1)[0]):
                found = self._exact(tag)
                if found is not None:
                    return found
        return self.default

    def text(self, key: str, locale: str | None = None, **values: Any) -> str:
        """The message for `key` in `locale`, with the placeholders filled in."""
        chain: list[str] = []
        if locale:
            for tag in (locale, locale.split("-", 1)[0]):
                found = self._exact(tag)
                if found is not None:
                    chain.append(found)
        chain.append(self.default)
        for tag in dict.fromkeys(chain):
            table = self._tables[tag]
            if key in table:
                return self._fill(key, table[key], values)
        raise Invalid(f"there is no message {key!r}")

    def missing(self) -> dict[str, list[str]]:
        """For each locale other than the default, the keys it has not translated yet."""
        wanted = set(self._tables[self.default])
        return {tag: sorted(wanted - set(table)) for tag, table in self._tables.items() if tag != self.default}

    @staticmethod
    def _fill(key: str, text: str, values: Mapping[str, Any]) -> str:
        names = set(_PLACEHOLDER.findall(text))
        absent = sorted(names - set(values))
        if absent:
            raise Invalid(f"message {key!r} needs {', '.join(absent)}")

        def replace(match: re.Match[str]) -> str:
            return str(values[match.group(1)])

        return _PLACEHOLDER.sub(replace, text)
