"""Static MCP inspection only returns filtered project metadata."""

import json

import pytest
from conftest import SYMLINKS

from vector2.devtools.mcp import project as mcp_project


def test_sensitive_files_and_subtrees_are_never_opened(tmp_path, monkeypatch):
    for name in ("secrets.py", "app_credentials.py", "privateKey.py", ".env.py", "id_rsa.py"):
        (tmp_path / name).write_text('password = "fixture-sensitive-value"\n')
    for name in ("Vault", "AppSecrets", "my-credentials", ".env"):
        directory = tmp_path / name
        directory.mkdir()
        (directory / "nested.py").write_text('password = "fixture-sensitive-value"\n')
    (tmp_path / "visible.py").write_text("from vector2 import unit\n@unit\nclass Visible: pass\n")
    opened = []
    read = mcp_project._read

    def track_read(path, parent, expected):
        opened.append(path.relative_to(tmp_path))
        return read(path, parent, expected)

    monkeypatch.setattr(mcp_project, "_read", track_read)
    assert mcp_project.inspect_project(tmp_path)["units"][0]["name"] == "Visible"
    assert mcp_project.invoke(tmp_path, "security_scan", {}) == {"ok": False, "complete": False, "findings": []}
    assert [str(path) for path in opened] == ["visible.py", "visible.py"]


def test_credential_identifiers_and_literals_are_redacted(tmp_path):
    token = "ghp_" + "Z" * 32
    access_key = "AKIA" + "Q" * 16
    (tmp_path / "app.py").write_text(f'''\
from vector2 import Model, contract, query, unit

class Item(Model):
    apiKey: str

@unit
class Prefix_{token}_Suffix:
    connectionPassword: str

    @contract
    def Embedded{access_key}Suffix(self):
        """fixture-private-docstring"""

    @query(path="/fixture-private-route")
    def visible(self, service_token: Outer.PrivateKey = "fixture-private-default") -> "fixture-private-type":
        return "fixture-private-return"
''')
    (tmp_path / "bad.py").write_text("def fixture_private_syntax " + token)

    project = mcp_project.inspect_project(tmp_path)
    (unit,) = project["units"]
    assert unit["name"] == "<redacted>"
    assert unit["dependencies"] == [{"name": "<redacted>", "type": "str"}]
    (operation,) = unit["operations"]
    assert operation["parameters"] == [{"name": "<redacted>", "type": "<redacted>", "required": False}]
    assert operation["qualified_name"] == "<redacted>.visible"
    assert project["contracts"][0]["members"][0]["name"] == "<redacted>"
    assert project["schemas"][0]["fields"][0]["name"] == "<redacted>"
    assert not project["architecture"]["complete"]
    wire = json.dumps(project)
    for private in (token, access_key, "apiKey", "connectionPassword", "service_token", "PrivateKey",
                    "fixture-private", "fixture_private_syntax", str(tmp_path)):
        assert private not in wire


def test_config_summary_reports_fixed_metadata(tmp_path):
    (tmp_path / "vector.toml").write_text('''\
[app]
name = "fixture-private-name"
[database]
password = "fixture-private-password"
[server]
key = "/fixture-private-path"
[flavors.release.database]
replicas = ["postgres://private:fixture-value@example.invalid/test"]
[fixture-private-table]
fixture-private-key = "fixture-private-value"
''')
    assert mcp_project.config_summary(tmp_path) == {
        "present": True, "complete": True, "sections": ["app", "database", "flavors", "server"],
        "secrets": "<redacted>",
    }
    (tmp_path / "vector.toml").write_text('[app]\nname = "fixture-private-name"\n')
    assert mcp_project.config_summary(tmp_path) == {"present": True, "complete": True, "sections": ["app"]}


def test_config_summary_uses_only_the_top_level_file(tmp_path):
    (tmp_path / "pyproject.toml").write_text("[database]\npassword = 'private'\n")
    (tmp_path / "nested").mkdir()
    (tmp_path / "nested" / "vector.toml").write_text("[app]\n")
    assert mcp_project.config_summary(tmp_path) == {"present": False, "complete": True, "sections": []}


@SYMLINKS
@pytest.mark.parametrize("kind", ["symlink", "hardlink", "directory", "oversized", "malformed"])
def test_config_summary_refuses_unsafe_or_invalid_files(tmp_path, monkeypatch, kind):
    outside = tmp_path / "outside.toml"
    outside.write_text("[database]\npassword = 'private'\n")
    path = tmp_path / "vector.toml"
    if kind == "symlink":
        path.symlink_to(outside)
    elif kind == "hardlink":
        path.hardlink_to(outside)
    elif kind == "directory":
        path.mkdir()
    elif kind == "oversized":
        monkeypatch.setattr(mcp_project, "_MAX_FILE_BYTES", 16)
        path.write_text("#" * 17)
    else:
        path.write_text("[fixture-private-table")

    if kind != "malformed":
        def unexpected_read(*args):
            pytest.fail("an unsafe config file was opened")

        monkeypatch.setattr(mcp_project, "_read", unexpected_read)
    assert mcp_project.config_summary(tmp_path) == {"present": True, "complete": False, "sections": []}
