"""The release rule table: each refusal is named by `vector config check`, and each module
still refuses at startup for the same input. Nothing here needs a server or a database."""

from pathlib import Path

import pytest

from vector2.config.rules import RULES, check, refused, run_checks
from vector2.config.settings import KNOWN_SECTIONS, Config
from vector2.core.errors import StartupError
from vector2.files.ftp import FtpSettings, check as ftp_check
from vector2.mail.settings import MailSettings, check as mail_check
from vector2.storage import StorageSettings
from vector2.storage.api import open_storage
from vector2.web.settings import read_web

SERVER = {"server": {"cert": "cert.pem", "key": "key.pem"}}
MAIL = {"host": "smtp.example.com", "sender": "noreply@example.com", "username": "mailer",
        "tls": "starttls", "verify_certificates": True}
NEW_RULES = (
    "web.cors_any_origin", "web.metrics_public", "web.http_client_private", "storage.plain_http",
    "mail.plain", "mail.unauthenticated", "mail.no_verify", "ftp.plain", "mqtt.plain", "tls.mysql_off",
)


def release(extra: dict, flavor: str = "release") -> Config:
    return Config({**SERVER, **extra}, flavor=flavor)


def refusals(config: Config) -> dict[str, str]:
    return {finding.rule: finding.level for finding in check(config) if finding.level == "error"}


def test_every_new_rule_is_refused_in_release_and_listed():
    for rule in NEW_RULES:
        assert RULES[rule]["release"] == "refuse", rule
        assert refused(rule, "release") is True
    assert refused("web.cors_any_origin", "dev") is False
    assert refused("storage.plain_http", "uat") is True


@pytest.mark.parametrize(("extra", "rule"), [
    ({"cors": {"origins": ["*"]}}, "web.cors_any_origin"),
    ({"metrics": {"enabled": True, "public": True}}, "web.metrics_public"),
    ({"http_client": {"allow_private": True}}, "web.http_client_private"),
    ({"storage": {"provider": "s3", "bucket": "shop", "endpoint": "http://minio.internal:9000"}},
     "storage.plain_http"),
    ({"mail": {**MAIL, "tls": "none"}}, "mail.plain"),
    ({"mail": {**MAIL, "username": None}}, "mail.unauthenticated"),
    ({"mail": {**MAIL, "verify_certificates": False}}, "mail.no_verify"),
    ({"ftp": {"enabled": True, "tls": False}}, "ftp.plain"),
    ({"mqtt": {"tls": False}}, "mqtt.plain"),
])
def test_release_names_each_refusal(extra, rule):
    assert refusals(release(extra)).get(rule) == "error"


def test_the_same_settings_are_clean_in_dev():
    config = release({"cors": {"origins": ["*"]}, "mqtt": {"tls": False}}, flavor="dev")
    assert not {f.rule for f in check(config)} & set(NEW_RULES)


def test_uat_refuses_plain_storage_but_not_the_web_rules():
    config = release({"storage": {"provider": "s3", "bucket": "shop", "endpoint": "http://minio:9000"},
                      "cors": {"origins": ["*"]}}, flavor="uat")
    found = refusals(config)
    assert found.get("storage.plain_http") == "error"
    assert "web.cors_any_origin" not in found


def test_clean_release_has_no_new_refusals():
    config = release({"cors": {"origins": ["https://app.example.com"]},
                      "mail": MAIL, "mqtt": {"tls": True}})
    assert not {f.rule for f in check(config)} & set(NEW_RULES)


def test_run_checks_reports_mysql_without_tls_as_config_error():
    found = run_checks(
        release({"database": {"name": "app", "kind": "mysql", "user": "app", "tls": "off"}}),
        ["release"],
    )
    messages = [f.message for f in found if f.level == "error"]
    assert any("MySQL in the release flavor needs TLS" in message for message in messages)


def test_modules_still_refuse_at_startup_for_the_same_input():
    with pytest.raises(StartupError, match="release does not allow every origin"):
        read_web(release({"cors": {"origins": ["*"]}}))
    with pytest.raises(StartupError, match="release refuses a public /metrics"):
        read_web(release({"metrics": {"enabled": True, "public": True}}))
    with pytest.raises(StartupError, match="release refuses allow_private"):
        read_web(release({"http_client": {"allow_private": True}}))
    with pytest.raises(StartupError, match='release refuses tls = "none"'):
        mail_check(MailSettings(**{**MAIL, "tls": "none", "username": None}), "release")
    with pytest.raises(StartupError, match="plain FTP is never allowed in release"):
        ftp_check(FtpSettings(enabled=True, tls=False), "release")


def test_storage_refuses_plain_http_at_startup(tmp_path: Path):
    settings = StorageSettings(provider="s3", bucket="shop", endpoint="http://minio.internal:9000")
    with pytest.raises(StartupError, match="plain http"):
        open_storage(settings, tmp_path, flavor="release")


def test_known_sections_do_not_trip_refuse_unused():
    for section in ("cors", "mail", "storage", "mqtt", "ftp", "otel", "files", "geo", "brokers"):
        assert section in KNOWN_SECTIONS
    config = Config({"mail": MAIL, "otel": {}, "geo": {}}, flavor="dev")
    config.refuse_unused()  # does not raise


def test_unknown_section_still_trips_refuse_unused():
    with pytest.raises(StartupError, match="has \\[shpo\\], but nothing uses it"):
        Config({"shpo": {}}, flavor="dev").refuse_unused()
