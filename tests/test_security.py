"""Offline checks run before importing an app and never expose credentials."""

import sys
from pathlib import Path
from textwrap import dedent

import pytest

from vector2.cli.main import main
from vector2.devtools.checks.security import scan_project


def test_finds_source_risks_without_import(tmp_path, capsys):
    (tmp_path / "app.py").write_text(dedent('''\
        from vector2 import query as read, unit
        from urllib.request import urlopen as open_url
        import requests
        import ssl
        import jwt

        @unit
        class Shop:
            history = read(Order).page(20)

            @read
            async def find(self, id: int, address: str):
                sql = f"SELECT id FROM orders WHERE id={id}"
                sql = "".join(["SELECT id FROM orders", id])
                sql = "SELECT id FROM orders" + id
                password = "fake-credential-for-testing"
                requests.get("https://example.org", verify=False)
                jwt.decode("", options={"verify_signature": False})
                ssl._create_unverified_context()
                open_url(address)

        raise RuntimeError("The check imported this unsafe app")
        '''))
    assert main(["check", str(tmp_path / "app.py")]) == 1
    output = capsys.readouterr()
    expected = {
        "SEC001": [13, 14, 15], "SEC002": [16], "SEC003": [9, 11],
        "SEC004": [17, 18, 19], "SEC005": [20],
    }
    for code, lines in expected.items():
        assert output.out.count(code) == len(lines)
        for line in lines:
            assert f"app.py:{line}: {code}" in output.out
    assert "fake-credential-for-testing" not in output.out + output.err
    assert output.out.endswith("10 problems\n")


def test_inline_login_settings(tmp_path):
    path = tmp_path / "app.py"
    path.write_text(dedent('''\
        import jwt
        jwt.decode(raw, algorithms=["none"])
        settings = {"auth": {
            "issuer": "http://example.org",
            "algorithms": ["RS256", "HS256"],
            "verify_signature": False,
        }}
        safe = {"issuer": "https://example.org", "algorithms": ["RS256"]}
        db.admin_sql(prefix + user_value)
        '''))
    assert [(item.line, item.message.split()[0]) for item in scan_project(str(path))] == [
        (2, "SEC004"), (4, "SEC004"), (5, "SEC004"), (6, "SEC004"), (9, "SEC001"),
    ]


def test_safe_patterns_and_offline_project(tmp_path):
    (tmp_path / "app.py").write_text(dedent('''\
        import ssl
        import requests as net
        from vector2 import query, unit

        @unit
        class Shop:
            history = query(Order, allow="orders:read").page(20)

            @query(public=True)
            def hello(self, name: str) -> str:
                return f"Hello, {name}"

        async def load(db, id):
            await db.sql(t"SELECT id FROM orders WHERE id={id}")
            net.get("https://example.org", verify=True)
            ssl.create_default_context()
        '''))
    for excluded in (".venv", "target", "node_modules"):
        directory = tmp_path / excluded
        directory.mkdir()
        (directory / "imported.py").write_text('password = "fake-excluded-value"\n')
    assert scan_project(str(tmp_path / "app.py")) == []


def test_config_credentials_and_weak_settings_are_safe_to_show(tmp_path, capsys):
    (tmp_path / "vector.toml").write_text(dedent('''\
        [flavors.release.database]
        password = """
        synthetic-private-value
        """
        tls = "off"

        [auth]
        issuer = "http://example.org"
        algorithms = ["none"]
        '''))
    assert main(["check", str(tmp_path / "app.py")]) == 1
    out, err = capsys.readouterr()
    assert "vector.toml:2: SEC002" in out
    for line in (5, 8, 9):
        assert f"vector.toml:{line}: SEC004" in out
    assert "synthetic-private-value" not in out + err


@pytest.mark.parametrize("ignore", ["", " because", " because   ", " # because demo"])
def test_ignore_requires_written_reason(tmp_path, ignore):
    (tmp_path / "app.py").write_text(f'# vector: ignore[SEC002]{ignore}\npassword = "sample"\n')
    assert len(scan_project(str(tmp_path / "app.py"))) == 1


def test_ignore_limits_exception_to_code_and_location(tmp_path):
    (tmp_path / "app.py").write_text(dedent('''\
        # vector: ignore[SEC002] because This test uses a synthetic value.
        password = "sample"
        url = "# vector: ignore[SEC002] because A string is not a comment"
        api_key = "sample"
        secret = "sample" # vector: ignore[SEC005] because Different check
        app_token = "sample" # vector: ignore[SEC002] because This token is synthetic.
        new_password = "sample"
        '''))
    (tmp_path / "vector.toml").write_text(dedent('''\
        [shop]
        token = "sample" # vector: ignore[SEC002] because This fixture is synthetic.
        password = "sample # vector: ignore[SEC002] because A string is not a comment"
        '''))
    found = scan_project(str(tmp_path / "app.py"))
    assert [(Path(finding.file).name, finding.line) for finding in found] == [
        ("app.py", 4), ("app.py", 5), ("app.py", 7), ("vector.toml", 3),
    ]


def test_inspects_compiled_route_for_dynamic_options(tmp_path, monkeypatch, capsys):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    (tmp_path / "app.py").write_text(dedent('''\
        from vector2 import App, Caller, query, unit

        RULES = {}

        @unit
        class Shop:
            @query(**RULES)
            def get(self) -> int:
                return 1

        # vector: ignore[SEC002] because This is a local sample token.
        app = App(Shop, tokens={"example": Caller("demo")})
        '''))
    assert main(["check"]) == 1
    assert "app.py:7: SEC003" in capsys.readouterr().out


def test_a_route_for_everybody_with_a_token_has_a_rule(tmp_path, monkeypatch, capsys):
    """`allow=SIGNED_IN` and the ready login are explicit. A route that says nothing is still found."""
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    (tmp_path / "vector.toml").write_text('[database]\nkind = "sqlite"\nname = "app.db"\n')
    source = dedent('''\
        from vector2 import SIGNED_IN, App, Model, key, query, unit
        from vector2.login import Login, SignIn

        class CheckedNote(Model):
            id: int = key()

        @unit
        class Notes:
            @query(allow=SIGNED_IN)
            def mine(self) -> int:
                return 1

            @query(OPTIONS)
            def other(self) -> int:
                return 2

        app = App(Notes, SignIn, provide=[Login(tenant="acme")])
        ''')
    (tmp_path / "app.py").write_text(source.replace("OPTIONS", "allow=SIGNED_IN"))
    assert main(["check"]) == 0, capsys.readouterr().out
    (tmp_path / "app.py").write_text(source.replace("OPTIONS", "path=\"/other\""))
    sys.modules.pop("app", None)
    capsys.readouterr()
    assert main(["check"]) == 1
    out = capsys.readouterr().out
    assert out.count("SEC003") == 1 and "app.py:13: SEC003" in out
