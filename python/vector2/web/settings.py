"""The web sections of vector.toml: `[cors]`, `[session]`, `[compression]`,
`[uploads]`, `[http_client]` and `[metrics]`.

A section is read only when the file has it. Each one is checked here, and the
release flavor refuses the unsafe choices.
"""

import dataclasses
import ipaddress
from pathlib import Path
from typing import Annotated, Literal

from vector2.config.levels import refused
from vector2.config.secret import Secret
from vector2.core.errors import StartupError
from vector2.core.unit import MaxLen, MinLen, Range
from vector2.web import cors
from vector2.web.compression import ORDER as CODINGS

SECTIONS = ("cors", "session", "compression", "uploads", "http_client", "metrics")


@dataclasses.dataclass(frozen=True)
class CorsSettings:
    """Off until `origins` lists something. Exact origins only."""

    origins: Annotated[list[str], MaxLen(64)] = dataclasses.field(default_factory=list)
    methods: Annotated[list[str], MaxLen(16)] = dataclasses.field(
        default_factory=lambda: ["GET", "HEAD", "QUERY", "POST", "PUT", "PATCH", "DELETE"])
    headers: Annotated[list[str], MaxLen(32)] = dataclasses.field(
        default_factory=lambda: ["content-type", "authorization"])
    expose: Annotated[list[str], MaxLen(32)] = dataclasses.field(default_factory=list)
    credentials: bool = False
    max_age: Annotated[int, Range(0, 86400)] = 600


@dataclasses.dataclass(frozen=True)
class SessionSettings:
    """Signed cookie sessions. `key` comes from the vault. `previous_key` still
    opens cookies made with the old key, so the key can be rotated."""

    key: Annotated[Secret, MinLen(32)]
    previous_key: Secret | None = None
    max_age: Annotated[int, Range(60, 2592000)] = 86400
    same_site: Literal["Lax", "Strict"] = "Lax"


@dataclasses.dataclass(frozen=True)
class CompressionSettings:
    enabled: bool = True
    # Smaller bodies are sent as they are.
    threshold: Annotated[int, Range(0, 16777216)] = 1024
    codings: Annotated[list[str], MaxLen(3)] = dataclasses.field(default_factory=lambda: list(CODINGS))


@dataclasses.dataclass(frozen=True)
class UploadSettings:
    """Files from multipart forms. `folder` is relative to vector.toml."""

    folder: str = "uploads"
    max_file_bytes: Annotated[int, Range(1, 1099511627776)] = 25 * 1024 * 1024
    max_total_bytes: Annotated[int, Range(1, 1099511627776)] = 100 * 1024 * 1024
    max_parts: Annotated[int, Range(1, 1000)] = 20
    max_field_bytes: Annotated[int, Range(1, 1048576)] = 65536


@dataclasses.dataclass(frozen=True)
class HttpClientSettings:
    """The outgoing HTTP client. Times are in seconds."""

    timeout: Annotated[float, Range(0.1, 300)] = 10.0
    retries: Annotated[int, Range(0, 10)] = 2
    max_response_bytes: Annotated[int, Range(1, 1073741824)] = 10 * 1024 * 1024
    max_redirects: Annotated[int, Range(0, 20)] = 5
    # Calls to private, loopback and other non-public addresses. Refused in release.
    allow_private: bool = False


@dataclasses.dataclass(frozen=True)
class MetricsSettings:
    """`/metrics`. Off by default. When on, it needs `token`: a scraper sends it as
    `Authorization: Bearer <token>`. `allow` lists the networks that may read it, but
    the engine does not pass the client address to Python yet, so `allow` is not
    enforced on the route (see `vector2.web.metrics.allowed`)."""

    enabled: bool = False
    path: Annotated[str, MaxLen(128)] = "/metrics"
    token: Secret | None = None
    allow: Annotated[list[str], MaxLen(32)] = dataclasses.field(
        default_factory=lambda: ["127.0.0.1/32", "::1/128"])
    public: bool = False


@dataclasses.dataclass(frozen=True)
class WebSettings:
    cors: cors.CorsPolicy
    session: SessionSettings | None
    compression: CompressionSettings
    uploads: UploadSettings
    http_client: HttpClientSettings
    metrics: MetricsSettings


_CLASSES = {
    "cors": CorsSettings,
    "session": SessionSettings,
    "compression": CompressionSettings,
    "uploads": UploadSettings,
    "http_client": HttpClientSettings,
    "metrics": MetricsSettings,
}


def _check_origins(policy: cors.CorsPolicy, flavor: str, where: str) -> None:
    if refused("web.cors_any_origin", flavor) and policy.any_origin:
        raise StartupError(f"{where}: release does not allow every origin. List the exact origins")


def with_cors(web: WebSettings, policy: cors.CorsPolicy, flavor: str) -> WebSettings:
    """The settings with the CORS rules of `Access`."""
    _check_origins(policy, flavor, "Access(cors=...)")
    return dataclasses.replace(web, cors=policy)


def read_web(config) -> WebSettings:
    """Read and check the web sections. `config` is a `vector2.config.settings.Config`."""
    values = {name: config.read(name, cls) for name, cls in _CLASSES.items() if name in config.sections}
    flavor = config.flavor

    found = values.get("cors", CorsSettings())
    policy = cors.policy(origins=found.origins, methods=found.methods, headers=found.headers,
                         expose=found.expose, credentials=found.credentials, max_age=found.max_age)
    _check_origins(policy, flavor, "vector.toml [cors]")

    metrics = values.get("metrics", MetricsSettings())
    for net in metrics.allow:
        try:
            ipaddress.ip_network(net, strict=False)
        except ValueError as error:
            raise StartupError(f"vector.toml [metrics].allow has {net!r}. Use CIDR, such as 10.0.0.0/8") from error
    if not metrics.path.startswith("/") or metrics.path.endswith("/") and metrics.path != "/":
        raise StartupError("vector.toml [metrics].path must start with / and must not end with /")
    # The release rule comes first: a public /metrics is refused even with a token.
    if refused("web.metrics_public", flavor) and metrics.public:
        raise StartupError("vector.toml [metrics]: release refuses a public /metrics. Keep allow to private networks")
    if metrics.enabled and (metrics.token is None or len(metrics.token.reveal()) < 32):
        raise StartupError("vector.toml [metrics] is on, so it needs token, at least 32 characters. Store it with `vector secrets set metrics.token`")

    compression = values.get("compression", CompressionSettings())
    if len(set(compression.codings)) != len(compression.codings) or set(compression.codings) - set(CODINGS):
        raise StartupError(f"vector.toml [compression].codings must be unique names from {', '.join(CODINGS)}")

    uploads = values.get("uploads", UploadSettings())
    folder = Path(uploads.folder)
    if folder.anchor or folder.is_absolute() or ".." in folder.parts or not uploads.folder.strip():
        raise StartupError("vector.toml [uploads].folder must be a folder inside the project")
    if uploads.max_file_bytes > uploads.max_total_bytes:
        raise StartupError("vector.toml [uploads]: max_file_bytes cannot be more than max_total_bytes")

    http_client = values.get("http_client", HttpClientSettings())
    if refused("web.http_client_private", flavor) and http_client.allow_private:
        raise StartupError("vector.toml [http_client]: release refuses allow_private = true")

    return WebSettings(
        cors=policy,
        session=values.get("session"),
        compression=compression,
        uploads=uploads,
        http_client=http_client,
        metrics=metrics,
    )


def upload_folder(settings: WebSettings, project: Path) -> Path:
    """Where uploads go: the folder from `[uploads]`, inside the project folder."""
    return project / settings.uploads.folder
