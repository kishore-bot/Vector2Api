"""The rule table per flavor (`vector config check`, and `vector run` refusing to start)."""

import json
import time

import pytest

from vector2 import StartupError
from vector2.cli.config_check import run_check
from vector2.config.rules import RULES, check, enforce, run_checks
from vector2.config.settings import Config
from vector2.config.vault import Vault

STRONG = "k7Qz-Lm2_vTw9xPa"
WEAK = "changeme"
# Each flavor other than dev needs its own database host, or it would share dev's database.
HOSTS = """
[flavors.release.database]
host = "db.internal.example"

[flavors.uat.database]
host = "uat.db.example"
"""
RELEASE_TOML = """
[database]
name = "shop"
user = "app"
host = "dev.db.example"
""" + HOSTS + """
[flavors.release.server]
cert = "cert.pem"
key = "key.pem"
"""


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    for name in ("VECTOR_FLAVOR", "VECTOR_KEY_FILE"):
        monkeypatch.delenv(name, raising=False)
    return tmp_path


def project(folder, text=RELEASE_TOML, secret=None, flavor="release"):
    (folder / "vector.toml").write_text(text)
    if secret is not None:
        vault = Vault(folder, flavor)
        if not vault.key_file().exists():
            vault.init()
        vault.set("database.password", secret)
    return Config(folder / "vector.toml", flavor)


def found(config, flavor, **kwargs):
    return {(f.rule, f.level) for f in run_checks(config, [flavor], **kwargs)}


def flavored(flavor, server, database):
    """A config from a dict (no files). Each flavor gets its own database."""
    source = {
        "server": server,
        "database": database,
        "flavors": {
            "release": {"database": {"host": "db.internal.example"}},
            "uat": {"database": {"host": "uat.db.example"}},
        },
    }
    return Config(source, flavor)


def test_the_table_has_one_level_for_each_flavor():
    for rule, levels in RULES.items():
        assert set(levels) == {"dev", "uat", "release"}, rule
        assert set(levels.values()) <= {"ok", "warn", "refuse"}, rule


def test_a_clean_release_has_no_findings(folder):
    config = project(folder, secret=STRONG)
    assert run_checks(config, ["release"]) == []


def test_release_refuses_a_default_secret_and_never_shows_it(folder):
    config = project(folder, secret=WEAK)
    findings = run_checks(config, ["release"])
    assert [(f.rule, f.level, f.setting) for f in findings] == [
        ("keys.weak_secret", "error", "database.password")
    ]
    text = str(findings[0]) + json.dumps([f.as_dict() for f in findings])
    assert WEAK not in text
    assert "secrets.toml [release]" in text


def test_dev_only_warns_about_a_default_secret(folder):
    (folder / "vector.toml").write_text(RELEASE_TOML.replace("[flavors.release.server]", "[flavors.dev.server]"))
    vault = Vault(folder, "dev")
    vault.init()
    vault.set("database.password", WEAK)
    config = Config(folder / "vector.toml", "dev")
    assert found(config, "dev") == {("keys.weak_secret", "warning")}


def test_a_short_or_repeated_secret_is_weak(folder):
    config = project(folder, secret="abc123")
    assert found(config, "release") == {("keys.weak_secret", "error")}
    config = project(folder, secret="aaaaaaaaaaaaaaaaaaaa")
    assert found(config, "release") == {("keys.weak_secret", "error")}


def test_uat_and_release_need_a_certificate_but_dev_does_not(folder):
    text = '[database]\nname = "shop"\nuser = "app"\nhost = "dev.db.example"\n' + HOSTS
    (folder / "vector.toml").write_text(text)
    release = run_checks(Config(folder / "vector.toml", "dev"), ["release"])
    assert [(f.rule, f.level, f.setting) for f in release] == [
        ("tls.server_certificate", "error", "server.cert")
    ]
    assert found(Config(folder / "vector.toml", "uat"), "uat") == {("tls.server_certificate", "error")}
    assert run_checks(Config(folder / "vector.toml", "dev"), ["dev"]) == []


def test_refused_rule_message_names_the_setting_and_the_line(folder):
    text = RELEASE_TOML.replace('host = "dev.db.example"', 'host = "dev.db.example"\ntls = "off"')
    config = project(folder, text=text, secret=STRONG)
    findings = run_checks(config, ["release"])
    assert len(findings) == 1
    assert findings[0].rule == "tls.database_off" and findings[0].level == "error"
    assert findings[0].setting == "database.tls"
    assert findings[0].where.startswith("vector.toml line ")


def test_debug_switches_are_refused_in_release_and_warned_in_uat():
    server = {"http_tcp": True, "graphql": True, "graphql_introspection": True, "cert": "c", "key": "k"}
    database = {"name": "shop", "user": "app", "allow_admin_sql": True, "host": "dev.db.example"}
    assert {(f.rule, f.level) for f in check(flavored("release", server, database))} == {
        ("debug.graphql_introspection", "error"),
        ("debug.admin_sql", "error"),
    }
    assert {(f.rule, f.level) for f in check(flavored("uat", server, database))} == {
        ("debug.graphql_introspection", "warning"),
        ("debug.admin_sql", "warning"),
    }


def test_an_old_key_is_refused_in_release(folder):
    config = project(folder, secret=STRONG)
    in_a_year = time.time() + 400 * 86400
    assert found(config, "release", now=in_a_year) == {("keys.old_key", "error")}
    assert found(config, "release") == set()


def test_kept_old_keys_are_a_warning(folder):
    config = project(folder, secret=STRONG)
    Vault(folder, "release").rotate()
    assert found(config, "release") == {("secrets.old_keys_kept", "warning")}


def test_a_flavor_that_does_not_load_is_one_refused_finding(folder):
    text = RELEASE_TOML.replace('host = "db.internal.example"', 'host = "db.internal.example"\ntls = "bogus"')
    (folder / "vector.toml").write_text(text)
    config = Config(folder / "vector.toml", "dev")  # dev loads; release does not
    rules = [(f.rule, f.level) for f in run_checks(config, ["release"])]
    assert rules == [("config.invalid", "error")]


def test_enforce_refuses_to_start_and_returns_warnings(folder):
    with pytest.raises(StartupError, match="cannot start release, a rule is broken"):
        enforce(flavored("release", {}, {"name": "shop", "user": "app"}))
    assert enforce(flavored("dev", {}, {"name": "shop", "user": "app"})) == []
    assert enforce(project(folder, secret=STRONG)) == []


def test_config_check_exit_code_and_json(folder, capsys):
    config = project(folder, secret=WEAK)
    assert run_check(config, "release", False) == 1
    out = capsys.readouterr().out
    assert "failed: 1 error" in out and WEAK not in out

    assert run_check(config, "release", True) == 1
    report = json.loads(capsys.readouterr().out)
    assert report["ok"] is False and report["flavors"] == ["release"]
    assert [item["rule"] for item in report["findings"]] == ["keys.weak_secret"]
    assert WEAK not in json.dumps(report)

    good = project(folder, secret=STRONG)
    assert run_check(good, "release", False) == 0
    assert capsys.readouterr().out.startswith("ok")


def test_config_check_names_every_flavor_when_none_is_given(folder, capsys):
    config = project(folder, secret=STRONG)
    code = run_check(config, None, True)
    report = json.loads(capsys.readouterr().out)
    assert report["flavors"] == ["dev", "uat", "release"]
    assert code == (0 if report["ok"] else 1)
