"""The rule table: the level of each rule in each flavor (`ok`, `warn` or `refuse`).

It has no imports, so the modules that refuse at startup (web, mail, storage, FTP)
can ask `refused()` without an import cycle. `vector2.config.rules` checks a
flavor's settings against this table and prints the findings.
"""


# The rule table. `ok` = nothing to say, `warn` = printed, `refuse` = an error.
RULES: dict[str, dict[str, str]] = {
    "config.invalid": {"dev": "refuse", "uat": "refuse", "release": "refuse"},
    "tls.server_certificate": {"dev": "ok", "uat": "refuse", "release": "refuse"},
    "tls.database_off": {"dev": "warn", "uat": "refuse", "release": "refuse"},
    "debug.graphql_introspection": {"dev": "ok", "uat": "warn", "release": "refuse"},
    "debug.openapi": {"dev": "ok", "uat": "ok", "release": "warn"},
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
