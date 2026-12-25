"""Settings from `vector.toml`, checked once, before the app starts.

A section is read only through a class, so every value has a type and limits.
A section or key that nothing uses is an error, because it is mostly a typo.
"""

import dataclasses
import datetime
import json
import os
import tomllib
import unicodedata
from collections.abc import Callable, Mapping
from contextvars import ContextVar
from pathlib import Path
from typing import Annotated, Any, Literal, dataclass_transform

from vector2 import _native
from vector2.core.errors import Invalid, StartupError
from vector2.config.levels import refused
from vector2.config.secret import REDACTED, Secret, hide
from vector2.core.types import Shape, shape_of
from vector2.core.unit import MaxLen, Range
from vector2.config.vault import Vault
from vector2.config.vault import FILE as SECRETS_FILE

FILE = "vector.toml"
FLAVORS = ("dev", "uat", "release")
# Sections that a module reads, or that an add-on owns, and that may appear in
# vector.toml without a class in the app. `refuse_unused` accepts them.
KNOWN_SECTIONS = frozenset({
    "cors", "session", "compression", "uploads", "http_client", "metrics", "mail", "storage",
    "mqtt", "flags", "otel", "ftp", "files", "geo", "brokers", "shape", "ai",
})
# Set by `vector dev` and `vector run`.
FLAVOR_VARIABLE = "VECTOR_FLAVOR"
_SECTION = "__vector_section__"

# Set by commands that do not start the app.
only_look = False

type Source = str | os.PathLike[str] | Mapping[str, Any]


@dataclass_transform(frozen_default=True)
def settings[T: type](section: str) -> Callable[[T], T]:
    """Fills a class from one section of `vector.toml`:

        @settings("shop")
        class Shop:
            currency: Literal["EUR", "USD"]
            page: Annotated[int, Range(1, 100)] = 20

    Units and providers ask for it by type, as for everything else. The class
    becomes a frozen dataclass. A field of the type `Secret` comes from the vault,
    see `vector secrets`. In a test, pass one: `App(..., provide=[Shop("EUR")])`.
    """
    if section in ("app", "auth", "database", "events", "limits", "pulse", "server", "flavors") or not section.isidentifier():
        raise ValueError(f"{section!r} cannot be the name of a section for settings")

    def mark(cls: T) -> T:
        for name, value in vars(cls).items():
            if isinstance(value, Secret):
                raise StartupError(f"{cls.__name__}.{name} has a secret in the code. Remove it")
        made = dataclasses.dataclass(frozen=True)(cls)
        setattr(made, _SECTION, section)
        return made

    return mark


def section_of(wanted: object) -> str | None:
    """The section of a class with `@settings`. A subclass is not one itself."""
    return vars(wanted).get(_SECTION) if isinstance(wanted, type) else None


@dataclasses.dataclass(frozen=True)
class AppSettings:
    name: str = "app"


@dataclasses.dataclass(frozen=True)
class ServerSettings:
    """`[server]`, used by `vector run`. `vector dev` uses host and port."""

    host: str = "127.0.0.1"
    port: Annotated[int, Range(0, 65535)] = 8443
    workers: Annotated[int, Range(1, 64)] = 1
    # Relative to the folder of vector.toml.
    cert: str | None = None
    key: str | None = None
    websocket_origins: Annotated[list[str], MaxLen(32)] | None = None
    webtransport_port: Annotated[int, Range(0, 65535)] | None = None
    http_tcp: bool = False
    errors: Literal["vector", "problem"] = "vector"
    grpc: bool = False
    graphql: bool = False
    graphql_introspection: bool = False
    # `vector run` hands an app that needs no Python to vector2-server, on Linux.
    # false: always the Python host.
    native: bool = True
    # GET /openapi.json. Unset: on in dev, off in uat and release.
    openapi: bool | None = None
    # The event loop of the Python host. uvloop runs on Linux and macOS; without
    # it, or on Windows, asyncio runs. The VECTOR_LOOP variable wins over this.
    loop: Literal["uvloop", "asyncio"] = "uvloop"

    def __post_init__(self):
        if self.grpc and not self.http_tcp:
            raise StartupError("Set [server].http_tcp to true to enable gRPC.")
        if self.graphql and not self.http_tcp:
            raise StartupError("Set [server].http_tcp to true to enable GraphQL.")
        if self.graphql_introspection and not self.graphql:
            raise StartupError("Set [server].graphql to true to enable GraphQL introspection.")
        if self.websocket_origins is None:
            return
        from urllib.parse import urlsplit

        for origin in self.websocket_origins:
            try:
                url = urlsplit(origin)
                if (url.scheme in ("http", "https") and url.hostname and url.username is None
                        and not (url.path or url.query or url.fragment)
                        and all(ch.isascii() and not ch.isspace() for ch in origin)
                        and "*" not in url.netloc and url.port != 0):
                    continue
            except ValueError:
                pass
            raise StartupError("vector.toml [server].websocket_origins needs exact HTTP or HTTPS origins.")


def openapi_on(config: "Config") -> bool:
    """`[server] openapi`, or on in dev when it is not set."""
    setting = config.server.openapi
    return config.flavor == "dev" if setting is None else setting


@dataclasses.dataclass(frozen=True)
class PulseSettings:
    """Worker-local tracing and local record retention."""

    enabled: bool = False
    sample_every: Annotated[int, Range(0, 1_000_000)] = 0
    slow_ms: Annotated[int, Range(0, 86_400_000)] = 100
    capacity: Annotated[int, Range(1, 4096)] = 256
    persist: bool = True
    retention: Annotated[int, Range(1, 10_000)] = 2048


@dataclasses.dataclass(frozen=True)
class EventSettings:
    """Worker-local live reader limits for `[events]`."""

    live_readers: Annotated[int, Range(2, 1024)] = 64
    live_readers_per_tenant: Annotated[int, Range(1, 1023)] = 16

    def __post_init__(self) -> None:
        if self.live_readers_per_tenant >= self.live_readers:
            raise ValueError("Set events.live_readers_per_tenant below events.live_readers")


@dataclasses.dataclass(frozen=True)
class AuthSettings:
    """OIDC access-token provider. Durations are in seconds."""

    issuer: str
    audience: str
    algorithms: list[str]
    jwks_uri: str | None = None
    ca: str | None = None
    clock_skew: Annotated[int, Range(0, 60)] = 0
    refresh_interval: Annotated[int, Range(1, 86400)] = 300
    max_age: Annotated[int, Range(2, 86400)] = 900
    tenant_claim: str = "tenant"
    user_claim: str = "sub"
    permissions_claim: str = "permissions"

    def __post_init__(self) -> None:
        from vector2.config.oidc import validate

        validate(self)
        if not self.audience.strip():
            raise ValueError("Set the API audience")
        for name in ("tenant_claim", "user_claim", "permissions_claim"):
            claim = getattr(self, name)
            if not isinstance(claim, str) or not claim.strip():
                raise ValueError(f"auth.{name} needs a nonempty claim name")
            if (any(unicodedata.category(char) in ("Cc", "Cs") for char in claim)
                    or len(claim.encode("utf-8")) > 256):
                raise ValueError(f"auth.{name} needs a claim name up to 256 UTF-8 bytes without control characters")
        allowed = set(self.algorithms)
        if not allowed or allowed - {"RS256", "ES256"} or len(allowed) != len(self.algorithms):
            raise ValueError("List RS256, ES256 or both once in algorithms")
        if self.max_age <= self.refresh_interval:
            raise ValueError("Set max_age above refresh_interval")


@dataclasses.dataclass(frozen=True)
class DatabaseSettings:
    """`[database]`: a PostgreSQL server, or with `kind` another one (see
    `vector2.data.port`). Times are in seconds. For sqlite, `name` is the file."""

    # The name of the database. For sqlite, the file path (relative to vector.toml).
    name: str
    # "postgres" (the default), "sqlite", "mysql", "mongodb" or "neo4j".
    kind: Literal["postgres", "sqlite", "mysql", "mongodb", "neo4j"] = "postgres"
    user: str = ""
    password: Secret | None = None
    # A name, an address, or the folder of a Unix socket.
    host: str = "127.0.0.1"
    port: Annotated[int, Range(1, 65535)] = 5432
    # auto: always, except for a server on this computer.
    tls: Literal["auto", "off"] = "auto"
    # Whom to trust instead of the certificates of the system. Relative to the
    # folder of vector.toml.
    ca: str | None = None
    # The most connections of one worker.
    pool: Annotated[int, Range(1, 1000)] = 30
    cache_entries: Annotated[int, Range(1, 65536)] = 256
    cache_bytes: Annotated[int, Range(1, 1073741824)] = 8388608
    cache_max_ttl: Annotated[float, Range(0.001, 86400)] = 300
    replicas: list[str] = dataclasses.field(default_factory=list)
    replica_max_lag: Annotated[float, Range(0, 3600)] = 1
    allow_admin_sql: bool = False
    # For `Encrypted()` fields: 32 random bytes in base64, and older keys with commas.
    encryption_key: Secret | None = None
    old_encryption_keys: Secret | None = None
    # How long a query may wait for a free connection, and how long it may run.
    wait: Annotated[float, Range(0.001, 60)] = 2
    statement_timeout: Annotated[float, Range(0.001, 3600)] = 5
    # The server ends a transaction that runs longer. One that takes longer
    # than `long_transaction` is logged.
    transaction_timeout: Annotated[float, Range(0.001, 3600)] = 10
    long_transaction: Annotated[float, Range(0, 3600)] = 1

    def __post_init__(self) -> None:
        if self.kind != "postgres" and self.replicas:
            raise ValueError(f"replicas are for PostgreSQL only. Remove replicas from kind = {self.kind!r}")
        if self.kind != "sqlite" and not self.user:
            raise ValueError(f'[database] with kind = "{self.kind}" needs user, such as user = "app"')
        if self.replicas:
            from vector2.data.replica import endpoints
            endpoints(self.replicas)
        if self.ca and self.tls == "off":
            raise ValueError('`ca` needs TLS. Remove `ca` or tls = "off"')


_test_database = ContextVar[DatabaseSettings | None]("vector_test_database", default=None)


class Config:
    """The file, seen with the eyes of one flavor."""

    def __init__(self, source: Source, flavor: str | None = None, sealed: bool | None = None):
        # Sealed: secrets must exist, but are not opened. Most commands only
        # look at an app, and then nobody needs the key.
        self._sealed = only_look if sealed is None else sealed
        self.flavor = flavor or os.environ.get(FLAVOR_VARIABLE) or "dev"
        if self.flavor not in FLAVORS:
            raise StartupError(f"there is no flavor {self.flavor!r}. Use {', '.join(FLAVORS)}")
        self.source = source
        self.folder = Path()
        self.exists = True
        if isinstance(source, Mapping):
            data = dict(source)
        else:
            self.folder = Path(source).parent
            data = self._read(Path(source))
        changes = data.pop("flavors", {})
        _tables(changes, "flavors")
        for name in changes:
            if name not in FLAVORS:
                raise StartupError(f"{FILE}: [flavors.{name}] is unknown. Use {', '.join(FLAVORS)}")
            _tables(changes[name], f"flavors.{name}")
        _tables(data, "")
        # In a test the dict holds the secrets too.
        self._vault = None if isinstance(source, Mapping) else Vault(self.folder, self.flavor)
        self._secrets: set[str] = set()
        # This flavor and those that one of the files names.
        known = (self.flavor, *changes, *(self._vault.flavors() if self._vault else ()))
        self.flavors = tuple(dict.fromkeys(known))
        self.base: dict[str, dict[str, Any]] = data
        self._all_changes: dict[str, dict[str, dict[str, Any]]] = changes
        self.changes: dict[str, dict[str, Any]] = changes.get(self.flavor, {})
        self.sections = {
            name: {**self.base.get(name, {}), **self.changes.get(name, {})}
            for name in [*self.base, *(n for n in self.changes if n not in self.base)]
        }
        self._used: dict[str, type] = {}
        # Sections read as plain values with `raw()`. They have no class, so the code above must skip them.
        self._raw: set[str] = set()
        # From the code. `[limits]` in the file wins over them.
        self._limits: Any = None
        self.app = self.read("app", AppSettings)
        self.server = self.read("server", ServerSettings)
        self.events = self.read("events", EventSettings) if "events" in self.sections else EventSettings()
        self.pulse = self.read("pulse", PulseSettings) if "pulse" in self.sections else PulseSettings()
        self.auth = self.read("auth", AuthSettings) if "auth" in self.sections else None
        self.database: DatabaseSettings | None = None
        if (isolated := _test_database.get()) is not None:
            if self.flavor != "dev":
                raise StartupError("The isolated test database requires the dev flavor.")
            self.sections["database"] = {}
            self._used["database"] = DatabaseSettings
            self.database = isolated
        elif "database" in self.sections:
            if os.environ.get("_VECTOR_TEST_ISOLATED") == "1":
                raise StartupError("Run this database test in the isolated test worker.")
            self.database = self.read("database", DatabaseSettings)
            if self.flavor == "dev" and "allow_admin_sql" not in self.sections["database"]:
                self.database = dataclasses.replace(self.database, allow_admin_sql=True)
            if self.database.kind == "mysql" and refused("tls.mysql_off", self.flavor) and self.database.tls == "off":
                raise StartupError('MySQL in the release flavor needs TLS. Remove tls = "off" from [database]')
            if self.database.kind == "postgres":
                self._refuse_dev_database(self.database)

    def _read(self, path: Path) -> dict[str, Any]:
        try:
            with path.open("rb") as file:
                return tomllib.load(file)
        except FileNotFoundError:
            self.exists = False
            return {}
        except OSError as error:
            raise StartupError(f"cannot read {path}: {error.strerror}") from error
        except (tomllib.TOMLDecodeError, UnicodeDecodeError) as error:
            raise StartupError(f"{path}: {error}") from error

    def read[T](self, section: str, cls: type[T]) -> T:
        """One section as an object of `cls`."""
        if (other := self._used.setdefault(section, cls)) is not cls:
            raise StartupError(
                f"{other.__name__} and {cls.__name__} both read [{section}]. Keep one of them."
            )
        values = dict(self.sections.get(section, {}))
        where = f"{FILE} [{section}]" + (f" for {self.flavor}" if self.changes.get(section) else "")
        if not self.exists and any(_is_required(f) for f in dataclasses.fields(cls)):
            raise StartupError(f"{cls.__name__} needs [{section}], but there is no {FILE}")
        shape = shape_of(cls, cls.__name__)
        values.update(self._open(section, shape, values))
        try:
            text = json.dumps(values, default=_to_text, allow_nan=False)
        except (TypeError, ValueError) as error:
            raise StartupError(f"{where}: {error}") from error
        try:
            found, problems = _native.check(shape, text)
        except (Invalid, ValueError) as error:
            raise StartupError(f"{where}: {error}") from error  # from __post_init__
        if problems:
            lines = [f"{path or section}: {message}" for path, message in problems]
            raise StartupError(f"{where}: " + "; ".join(lines))
        return found

    def _open(self, section: str, shape: Shape, given: dict) -> dict[str, str]:
        """The secrets of one section."""
        found = {}
        for field in shape.fields:
            if field.shape.kind != "secret":
                continue
            name = f"{section}.{field.name}"
            if self._vault is None:
                if field.name in given:
                    hide(str(given[field.name]))
                continue
            self._secrets.add(name)
            if field.name in given:
                raise StartupError(
                    f"{FILE} has {name} in the open. Remove it, change it where it is used, and "
                    f"store the new one with `vector secrets set {name} --flavor {self.flavor}`"
                )
            if name in self._vault.names():
                found[field.name] = "x" * max(1, field.shape.min) if self._sealed else self._vault.get(name)
                if not self._sealed:
                    hide(found[field.name])
            elif field.required:
                raise StartupError(
                    f"{shape.build.__name__} needs the secret {name}. "
                    f"Use `vector secrets set {name} --flavor {self.flavor}`"
                )
        return found

    def _refuse_dev_database(self, database: DatabaseSettings) -> None:
        """A test or a migration in dev must never hit real data."""
        if self.flavor == "dev":
            return
        dev = {**self.base.get("database", {}), **self._all_changes.get("dev", {}).get("database", {})}
        host, port = dev.get("host", DatabaseSettings.host), dev.get("port", DatabaseSettings.port)
        if (_same_host(host), port, dev.get("name")) == (
            _same_host(database.host),
            database.port,
            database.name,
        ):
            raise StartupError(
                f"{FILE}: {self.flavor} uses the database of dev, {database.name!r} on "
                f"{database.host}. Give it its own in [flavors.{self.flavor}.database]"
            )

    def unused_secrets(self) -> list[str]:
        return [name for name in self._vault.names() if name not in self._secrets] if self._vault else []

    def raw(self, section: str) -> dict[str, Any]:
        """A section read as plain values, for names the app does not know in advance,
        such as the flags of `[flags]`. Counts as used, so `refuse_unused` accepts it."""
        self._raw.add(section)
        return dict(self.sections.get(section, {}))

    def secret(self, name: str) -> Secret | None:
        """A vault secret by name, such as a `[connect]` token. None when the vault has no such name."""
        if self._vault is None or name not in self._vault.names():
            return None
        return Secret("x" if self._sealed else self._vault.get(name))

    def refuse_unused(self) -> None:
        for section in self.sections:
            if (section not in self._used and section not in self._raw and section != "limits"
                    and section not in KNOWN_SECTIONS):
                raise StartupError(
                    f"{FILE} has [{section}], but nothing uses it. Remove it, or give the app a "
                    f'class with @settings("{section}")'
                )

    def change(self, limits: Any) -> Any:
        """`limits` from the code, with what `[limits]` says instead."""
        given = self.sections.get("limits", {})
        self._limits = limits
        checked = self.read("limits", type(limits))
        return dataclasses.replace(limits, **{name: getattr(checked, name) for name in given})

    def for_flavor(self, flavor: str) -> "Config":
        """The same file for another flavor, with the same classes checked."""
        other = Config(self.source, flavor, sealed=True)
        other._limits = self._limits
        for section, cls in self._used.items():
            if section == "auth":
                continue  # Each flavor already checked its own optional provider.
            other.read(section, cls)
        other._raw |= self._raw
        other.refuse_unused()
        return other

    def rows(self) -> list[tuple[str, str, str]]:
        """Every setting with its value and where that comes from."""
        rows = []
        for section, cls in self._used.items():
            for field in dataclasses.fields(cls):
                name = f"{section}.{field.name}"
                code = getattr(self._limits, field.name) if section == "limits" else field.default
                if name in self._secrets:
                    known = self._vault is not None and name in self._vault.names()
                    rows.append((name, REDACTED if known else "null", SECRETS_FILE if known else "default"))
                elif field.name in self.changes.get(section, {}):
                    rows.append((name, _show(self.changes[section][field.name]), self.flavor))
                elif field.name in self.base.get(section, {}):
                    rows.append((name, _show(self.base[section][field.name]), "all flavors"))
                elif name == "database.allow_admin_sql" and self.database:
                    rows.append((name, _show(self.database.allow_admin_sql), "default"))
                elif code != field.default:
                    rows.append((name, _show(code), "code"))
                elif field.default is not dataclasses.MISSING:
                    rows.append((name, _show(field.default), "default"))
                else:
                    rows.append((name, "", "default"))
        return rows


def _same_host(host: object) -> str:
    """One name for this computer, whatever it is called in the file."""
    name = str(host).lower().removesuffix(".")
    return "localhost" if name in ("127.0.0.1", "::1", "") else name


def _is_required(field: dataclasses.Field) -> bool:
    return field.default is dataclasses.MISSING and field.default_factory is dataclasses.MISSING


def _tables(value: object, name: str) -> None:
    if not isinstance(value, dict):
        raise StartupError(f"{FILE}: {name} must be a table")
    for key, inner in value.items():
        if not isinstance(inner, dict):
            place = f"{name}.{key}" if name else key
            raise StartupError(f"{FILE}: {place} must be in a section, such as [app]")


def _to_text(value: object) -> str:
    if isinstance(value, datetime.date | datetime.time):  # a datetime is a date too
        return value.isoformat()
    raise TypeError(f"{type(value).__name__} is not supported")


def _show(value: object) -> str:
    return json.dumps(value, default=str, ensure_ascii=False)
