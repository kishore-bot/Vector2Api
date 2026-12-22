"""No live requests. Exercise the explicit online command with a local OSV double."""

from vector2.cli import audit
from vector2.cli.main import main


def test_check_stays_offline_with_lockfile(tmp_path, monkeypatch, capsys):
    import socket

    def offline(*args, **kwargs):
        raise AssertionError("vector check attempted network access")

    monkeypatch.setattr(socket, "getaddrinfo", offline)
    monkeypatch.setattr(socket, "create_connection", offline)
    monkeypatch.setattr(audit, "_query", offline)
    monkeypatch.chdir(tmp_path)
    (tmp_path / "uv.lock").write_text('''[[package]]
name = "demo"
version = "1.0"
source = { registry = "https://pypi.org/simple" }
''')
    (tmp_path / "offline.py").write_text(
        "from vector2 import App, unit, query\n"
        "@unit\nclass Service:\n    @query(public=True)\n    def ready(self) -> bool: return True\n"
        "app = App(Service)\n"
    )
    assert main(["check", "offline.py"]) == 0
    assert capsys.readouterr().out == "ok\n"


def test_audit_only_sends_public_packages(tmp_path, monkeypatch, capsys):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "uv.lock").write_text('''[[package]]
name = "demo"
version = "1.0"
source = { registry = "https://pypi.org/simple" }
[[package]]
name = "internal"
version = "1.0"
source = { editable = "." }
''')
    seen = []

    def answer(queries):
        seen.append(queries)
        return [{"vulns": [{"id": "TEST-1"}]}] if len(seen) == 2 else [{"next_page_token": "next"}]

    monkeypatch.setattr(audit, "_query", answer)
    assert main(["audit"]) == 1
    assert seen[0] == [{"package": {"ecosystem": "PyPI", "name": "demo"}, "version": "1.0"}]
    assert seen[1] == [dict(seen[0][0], page_token="next")]
    assert "TEST-1" in capsys.readouterr().out
    monkeypatch.setattr(audit, "_query", lambda _: [{}])
    assert main(["audit"]) == 0
    monkeypatch.setattr(audit, "_query", lambda _: [])
    assert main(["audit"]) == 1
    assert "incomplete" in capsys.readouterr().err
