"""Type stubs for the PyO3 extension `vector2._native` (crates/v2-python).

Written from the module's runtime signatures. tests/test_native_stubs.py checks
that every public name and parameter here exists in the built module.
Types that the module does not state are `Any`.
"""

from typing import Any

class Database:
    def __init__(self, settings: Any, failure: Any, makers: Any) -> None: ...

class Fanout:
    """One flow of items to `@stream` listeners. Items are encoded once in Rust."""

    def __init__(
        self,
        replay: int = 0,
        buffer: int = 64,
        overflow: str = "drop_oldest",
        max_listeners: int = 1000,
    ) -> None: ...
    def frame(self, item: Any) -> "Encoded":
        """Encodes an item. Raises before anything is delivered."""
    def deliver(self, item: "Encoded") -> None: ...
    def emit(self, item: Any) -> None: ...
    def attach(self, sink: Any, events: bool, first: "Encoded | None" = None) -> None: ...
    def stop(self) -> None:
        """Ends the listeners after what they hold. The flow stays open."""
    def close(self) -> None: ...
    @property
    def listeners(self) -> int: ...
    @property
    def closed(self) -> bool: ...

class Encoded:
    """One item, encoded once for NDJSON and SSE (see `Fanout.frame`)."""

class Json:
    """JSON that is sent as it is, when a handler returns it as its whole answer."""

class NativeExtension:
    def __init__(self, path: str, *, trusted: bool = False) -> None: ...

class Oidc:
    def __init__(
        self,
        issuer: str,
        audience: str,
        algorithms: Any,
        clock_skew: Any,
        max_age: Any,
        tenant_claim: Any,
        user_claim: Any,
        permissions_claim: str = "permissions",
    ) -> None: ...

class Pulse:
    def __init__(self, capacity: int, sample_every: int, slow_ms: float) -> None: ...

class Reader:
    """Makes objects of one class from rows."""

class Server:
    def __init__(
        self,
        operations: Any,
        tokens: Any,
        limits: Any,
        *,
        public_error: Any,
        on_error: Any,
        on_stopped: Any,
        database: Any = None,
        oidc: Any = None,
        caller_type: Any = None,
        pulse: Any = None,
        trace_context: Any = None,
        problem_details: bool = False,
        rate_fds: tuple[int, ...] | None = None,
        query_observer: Any = None,
        roles: Roles | None = None,
        headers: list[tuple[str, str]] = ...,
        proxies: tuple[list[str], str] | None = None,
        api_keys: ApiKeys | None = None,
        cookie: tuple[str, list[str]] | None = None,
    ) -> None: ...

class Roles:
    """What the roles of the callers allow. Refuses every caller until the first `replace`."""

    def __init__(self) -> None: ...
    def replace(self, named: list[tuple[str, list[str]]], sets: list[list[str]],
                members: list[tuple[str, str, int]], fresh: float | None) -> None: ...
    def keep(self, fresh: float) -> None: ...
    def permissions(self, tenant: str, user: str, claimed: list[str]) -> list[str] | None: ...

class SigningKey:
    """An ES256 private key in PKCS#8 form."""

    def __init__(self, pkcs8: bytes) -> None: ...
    @staticmethod
    def generate() -> bytes: ...
    def sign(self, message: bytes) -> bytes: ...
    def public(self) -> bytes: ...

class ApiKeys:
    """API keys by their hash. Refuses every key until the first `replace`."""

    def __init__(self) -> None: ...
    def replace(self, rows: list[tuple[str, str, str, list[str], list[str], int]], fresh: float) -> None: ...
    def keep(self, fresh: float) -> None: ...

def verify_signature(algorithm: int, public_key: bytes, message: bytes, signature: bytes) -> bool: ...

class Trace: ...

def abi_version() -> Any: ...
def call(
    method: Any,
    url: Any,
    headers: Any,
    body: Any,
    ca: Any,
    timeout: Any,
    *,
    max_body_bytes: Any = None,
) -> Any:
    """Sends one request and waits for the whole answer. Blocks this thread."""

def check(shape: Any, json: Any) -> Any:
    """The object that `shape` makes from JSON, or every (field, problem)."""

def checked_bytes(count: Any, elem_size: Any) -> Any: ...
def cpp_json_first_escape(data: Any) -> Any: ...
def dev_certificate(names: Any, first: Any, last: Any) -> Any:
    """A new key and a certificate for it that it signed itself, both as PEM."""

def draw_dashboard(json: Any, view: Any, width: Any, height: Any) -> Any:
    """Draw one text snapshot without opening a terminal session."""

def encode(value: Any) -> Json:
    """The answer of a handler, as the client would get it."""

def end_with_parent() -> Any:
    """This process gets SIGTERM when its parent ends, however that happens."""

def guard_sql(sql: str, allow_all: bool, admin: bool) -> None:
    """Check one SQL statement before it is sent to the database."""

def guarded_columns(sql: str, allow_all: bool, admin: bool) -> Any:
    """Returns the rewritten statement, any separate proofs for unsupported parts, their names, and whether it gives rows."""

def new_key() -> Any: ...
def open_tcp_group(addr: Any, count: Any) -> Any: ...

def open_group(addr: Any, count: Any) -> Any:
    """Opens one socket per worker on the same port. The caller owns them."""

def open_route_rates() -> list[int]:
    """Creates empty, inherited caller-rate shards for a Linux worker group."""

def run_dashboard(fetch: Any, view: Any) -> Any:
    """Run the terminal and obtain bounded snapshots from the local Python request."""

def rust_json_first_escape(data: Any) -> Any: ...
def seal(key: Any, text: Any, context: Any) -> Any:
    """The nonce, the encrypted text and its tag. `context` is not stored: the same value is needed to open it."""

def start_profile(duration_seconds: float = 30.0) -> Any: ...
def stop_profile() -> Any: ...
def stored_json(text: str) -> Json:
    """JSON that `encode` wrote and that was stored. The caller has checked the text."""

def unseal(key: Any, sealed: Any, context: Any) -> Any:
    """`ValueError` for another key, another context or changed data."""
def text_fits(format: Any, schemes: Any, pattern: Any, text: Any) -> Any:
    """Whether a text keeps the format and pattern of a `str`."""

