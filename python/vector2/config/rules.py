"""The rules of each flavor, checked by `vector config check` and `vector run`.

Each rule has one level per flavor: `ok`, `warn` or `refuse`. A refused rule is an
error. `vector run` then does not start, and `vector config check` exits with 1.
A value is read here only to measure it. It is never printed or put in a message,
and a message names the setting and the place it comes from.
"""

import dataclasses
import re
import time
from os import PathLike
from pathlib import Path

from vector2.config.settings import FILE, Config, _same_host
from vector2.config.vault import FILE as SECRETS_FILE
from vector2.config.vault import Vault
from vector2.core.errors import StartupError

KEY_MAX_AGE_DAYS = 365
MIN_SECRET_LENGTH = 16
# Values that some tutorials and templates ship with. A release must not use them.
KNOWN_DEFAULTS = frozenset({
    "changeme", "change-me", "change_me", "password", "secret", "secrets", "default",
    "admin", "test", "example", "demo", "todo", "dev", "letmein", "your-secret-here",
})

# The rule table. `ok` = nothing to say, `warn` = printed, `refuse` = an error.
RULES: dict[str, dict[str, str]] = {
    "config.invalid": {"dev": "refuse", "uat": "refuse", "release": "refuse"},
    "tls.server_certificate": {"dev": "ok", "uat": "refuse", "release": "refuse"},
    "tls.database_off": {"dev": "warn", "uat": "refuse", "release": "refuse"},
    "debug.graphql_introspection": {"dev": "ok", "uat": "warn", "release": "refuse"},
    "debug.admin_sql": {"dev": "ok", "uat": "warn", "release": "refuse"},
    "secrets.unreadable": {"dev": "refuse", "uat": "refuse", "release": "refuse"},
    "keys.weak_secret": {"dev": "warn", "uat": "refuse", "release": "refuse"},
    "keys.old_key": {"dev": "warn", "uat": "refuse", "release": "refuse"},
    "secrets.old_keys_kept": {"dev": "warn", "uat": "warn", "release": "warn"},
    # Refusals that the modules also enforce at startup. `refused()` is what the modules
    # ask, and `check()` reports the same rules by name, so keep both in step.
    "web.cors_any_origin": {"dev": "ok", "uat": "ok", "release": "refuse"},
    "web.metrics_public": {"dev": "ok", "uat": "ok", "release": "refuse"},
    "web.http_client_private": {"dev": "ok", "uat": "ok", "release": "refuse"},
    "storage.plain_http": {"dev": "ok", "uat": "refuse", "release": "refuse"},
    "mail.plain": {"dev": "ok", "uat": "ok", "release": "refuse"},
    "mail.unauthenticated": {"dev": "ok", "uat": "ok", "release": "refuse"},
    "mail.no_verify": {"dev": "ok", "uat": "ok", "release": "refuse"},
    "ftp.plain": {"dev": "ok", "uat": "ok", "release": "refuse"},
    "mqtt.plain": {"dev": "ok", "uat": "ok", "release": "refuse"},
    # MySQL without TLS. `Config` refuses it while it loads, so `config check` reports it
    # as config.invalid with the same text.
    "tls.mysql_off": {"dev": "ok", "uat": "ok", "release": "refuse"},
}


def refused(rule: str, flavor: str) -> bool:
    """True when `rule` is an error in `flavor`. The modules ask this at startup, so the
    table above is the one place that says what a flavor refuses."""
    return RULES[rule][flavor] == "refuse"


@dataclasses.dataclass(frozen=True)
class Finding:
    flavor: str
    rule: str
    level: str  # "error" or "warning"
    setting: str
    where: str
    message: str

    def as_dict(self) -> dict[str, str]:
        return dataclasses.asdict(self)

    def __str__(self) -> str:
        return f"{self.level}: [{self.flavor}] {self.setting}: {self.message} ({self.where})"


def locate(config: Config, section: str, key: str | None = None) -> str:
    """`vector.toml line N` of a key, or of its section: the flavor's table first."""
    found = find_line(config.folder, (f"[flavors.{config.flavor}.{section}]", f"[{section}]"), key)
    return found or f"{FILE} [{section}]"


def find_line(folder: Path, headers: tuple[str, ...], key: str | None) -> str | None:
    """The line of `key` under the first header that exists, or of the header."""
    path = folder / FILE
    if not path.is_file():
        return None
    lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    for header in headers:
        start = next((i for i, line in enumerate(lines) if line.strip() == header), None)
        if start is None:
            continue
        line = start + 1
        for index in range(start + 1, len(lines) if key is not None else start + 1):
            text = lines[index].strip()
            if text.startswith("["):
                break
            if re.match(rf"{re.escape(key)}\s*=", text):
                line = index + 1
                break
        return f"{FILE} line {line}"
    return None


def check(config: Config, vault: Vault | None = None, *, now: float | None = None) -> list[Finding]:
    """Every rule of `config.flavor`. `config` must be the flavor's own view
    (`Config.for_flavor`). `vault` is None when the app has no secrets file."""
    flavor = config.flavor
    found: list[Finding] = []

    def emit(rule: str, setting: str, where: str, message: str) -> None:
        level = RULES[rule][flavor]
        if level != "ok":
            found.append(Finding(flavor, rule, "error" if level == "refuse" else "warning",
                                 setting, where, message))

    server = config.server
    if not (server.cert and server.key):
        emit("tls.server_certificate", "server.cert", locate(config, "server", "cert"),
             "set cert and key in [server]. A flavor other than dev never serves plain HTTP")
    database = config.database
    if database is not None and database.tls == "off" and _same_host(database.host) != "localhost":
        emit("tls.database_off", "database.tls", locate(config, "database", "tls"),
             f'TLS is off for the database on {database.host}. Use tls = "auto"')
    if server.graphql_introspection:
        emit("debug.graphql_introspection", "server.graphql_introspection",
             locate(config, "server", "graphql_introspection"),
             "introspection shows the whole API to anyone. Turn it off outside dev")
    if database is not None and database.allow_admin_sql:
        emit("debug.admin_sql", "database.allow_admin_sql", locate(config, "database", "allow_admin_sql"),
             "raw admin SQL is allowed. Turn it off outside dev")
    _check_web_and_transport(config, emit)
    if vault is not None:
        _check_vault(config, vault, emit, time.time() if now is None else now)
    return found


def _check_web_and_transport(config: Config, emit) -> None:
    """The plain-text and open-access refusals of the other sections. Values come from
    the flavor's own section dicts, with the same defaults as the modules."""
    sections = config.sections
    cors = sections.get("cors", {})
    if "*" in (cors.get("origins") or []):
        emit("web.cors_any_origin", "cors.origins", locate(config, "cors", "origins"),
             'release does not allow every origin. List the exact origins, not "*"')
    metrics = sections.get("metrics", {})
    if metrics.get("public") is True:
        emit("web.metrics_public", "metrics.public", locate(config, "metrics", "public"),
             "release refuses a public /metrics. Keep allow to private networks")
    if sections.get("http_client", {}).get("allow_private") is True:
        emit("web.http_client_private", "http_client.allow_private",
             locate(config, "http_client", "allow_private"), "release refuses allow_private = true")
    endpoint = sections.get("storage", {}).get("endpoint")
    if isinstance(endpoint, str) and endpoint.startswith("http://"):
        emit("storage.plain_http", "storage.endpoint", locate(config, "storage", "endpoint"),
             "the endpoint is plain http. Use an https address")
    if "mail" in sections:
        mail = sections["mail"]
        if mail.get("tls", "starttls") == "none":
            emit("mail.plain", "mail.tls", locate(config, "mail", "tls"),
                 'release refuses tls = "none". Use "starttls" or "implicit"')
        if mail.get("username") is None:
            emit("mail.unauthenticated", "mail.username", locate(config, "mail", "username"),
                 "release refuses unauthenticated submission. Set username and password")
        if mail.get("verify_certificates", True) is False:
            emit("mail.no_verify", "mail.verify_certificates", locate(config, "mail", "verify_certificates"),
                 "release refuses verify_certificates = false")
    ftp = sections.get("ftp", {})
    if ftp.get("enabled") is True and ftp.get("tls", True) is False:
        emit("ftp.plain", "ftp.tls", locate(config, "ftp", "tls"),
             "plain FTP is never allowed in release. Use FTPS with ftp.tls = true")
    if sections.get("mqtt", {}).get("tls", True) is False:
        emit("mqtt.plain", "mqtt.tls", locate(config, "mqtt", "tls"),
             "mqtt.tls must be true in the release flavor. Set mqtt.tls = true")


def _check_vault(config: Config, vault: Vault, emit, now: float) -> None:
    flavor = config.flavor
    where = f"{SECRETS_FILE} [{flavor}]"
    try:
        names = vault.names()
        key = vault.key_file()
        if names and key.exists():
            age_days = (now - key.stat().st_mtime) / 86400
            if age_days > KEY_MAX_AGE_DAYS:
                emit("keys.old_key", f"{flavor} key", str(key),
                     f"the key is {int(age_days)} days old. Run `vector secrets rotate --flavor {flavor}`")
        for name in names:
            try:
                value = vault.get(name)  # only measured below, never printed
            except StartupError as error:
                emit("secrets.unreadable", name, where, str(error))
                continue
            problem = _weakness(value)
            if problem:
                emit("keys.weak_secret", name, where, problem)
        retired = vault.retired_keys()
        if retired:
            emit("secrets.old_keys_kept", f"{flavor} keys", str(vault.retired_path()),
                 f"{len(retired)} old key(s) still open values. Once every server has the new key, "
                 f"run `vector secrets retire --flavor {flavor}`")
    except StartupError as error:
        emit("secrets.unreadable", "secrets", where, str(error))


def _weakness(value: str) -> str | None:
    if value.lower() in KNOWN_DEFAULTS:
        return "it is a known default value. Store a new one with `vector secrets set`"
    if len(value) < MIN_SECRET_LENGTH:
        return f"it is shorter than {MIN_SECRET_LENGTH} characters"
    if len(set(value)) < 4:
        return "it repeats one or two characters"
    return None


def run_checks(config: Config, flavors: list[str], *, now: float | None = None) -> list[Finding]:
    """Every rule of each flavor, from the app's config. A flavor that does not
    load at all is one error, with the message of the loader."""
    found: list[Finding] = []
    for flavor in flavors:
        try:
            view = config.for_flavor(flavor)
        except StartupError as error:
            found.append(Finding(flavor, "config.invalid", "error", "vector.toml", FILE, str(error)))
            continue
        try:
            vault = _vault(view)
        except StartupError as error:
            found.append(Finding(flavor, "secrets.unreadable", "error", "secrets", SECRETS_FILE, str(error)))
            vault = None
        found.extend(check(view, vault, now=now))
    return found


def enforce(config: Config) -> list[Finding]:
    """For `vector run`: raise StartupError when a rule of this flavor is refused.
    Returns the warnings, which the caller prints."""
    found = check(config, _vault(config))
    errors = [finding for finding in found if finding.level == "error"]
    if errors:
        lines = "; ".join(f"{e.setting}: {e.message} ({e.where})" for e in errors)
        raise StartupError(f"cannot start {config.flavor}, a rule is broken: {lines}")
    return [finding for finding in found if finding.level == "warning"]


def _vault(config: Config) -> Vault | None:
    # A config made from a dict (in a test) has no folder, so no secrets file.
    if not isinstance(config.source, (str, PathLike)):
        return None
    return Vault(config.folder, config.flavor)


def summary(found: list[Finding]) -> str:
    errors = sum(1 for f in found if f.level == "error")
    warnings = len(found) - errors
    return f"{errors} error{'s' if errors != 1 else ''}, {warnings} warning{'s' if warnings != 1 else ''}"
