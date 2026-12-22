"""`vector config explain`: each layer of a value, and secrets only as set or not set."""

import pytest

from vector2 import StartupError
from vector2.cli.main import main
from vector2.config.explain import explain
from vector2.config.settings import Config
from vector2.config.vault import Vault

VALUE = "Zq9-correct-horse-42"
TOML = """
[database]
name = "shop"
user = "app"
host = "dev.db.example"
pool = 20

[flavors.release.database]
host = "db.internal.example"
pool = 50
"""


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    for name in ("VECTOR_FLAVOR", "VECTOR_KEY_FILE"):
        monkeypatch.delenv(name, raising=False)
    (tmp_path / "vector.toml").write_text(TOML)
    return tmp_path


def test_a_flavor_value_wins_and_each_layer_is_shown(folder):
    config = Config(folder / "vector.toml", "release")
    text = "\n".join(explain(config, "database.pool", "release"))
    assert text.splitlines()[0] == "database.pool = 50  (from flavor release)"
    assert "default:  30" in text
    assert "file:     20" in text
    assert "flavor:   50" in text
    assert "Vector reads no environment variable" in text
    assert "secret:   not a secret" in text


def test_a_file_value_is_shown_with_its_line(folder):
    config = Config(folder / "vector.toml", "dev")
    text = "\n".join(explain(config, "database.pool", "dev"))
    assert text.splitlines()[0].startswith("database.pool = 20  (from vector.toml)")
    assert "file:     20  (vector.toml line 6)" in text
    assert "flavor:   not set" in text


def test_a_default_is_used_when_nothing_sets_the_value(folder):
    config = Config(folder / "vector.toml", "dev")
    text = "\n".join(explain(config, "database.port", "dev"))
    assert text.splitlines()[0].startswith("database.port = 5432  (from default)")
    assert "file:     not set" in text and "flavor:   not set" in text


def test_a_secret_says_set_or_not_set_and_never_its_value(folder):
    config = Config(folder / "vector.toml", "dev")
    before = "\n".join(explain(config, "database.password", "dev"))
    assert "secret:   not set" in before
    vault = Vault(folder, "dev")
    vault.init()
    vault.set("database.password", VALUE)
    after = "\n".join(explain(Config(folder / "vector.toml", "dev"), "database.password", "dev"))
    assert "secret:   set" in after
    assert VALUE not in after and VALUE not in before


def test_a_secret_of_another_flavor_is_not_set_here(folder):
    vault = Vault(folder, "release")
    vault.init()
    vault.set("database.password", VALUE)
    dev = "\n".join(explain(Config(folder / "vector.toml", "dev"), "database.password", "dev"))
    release = "\n".join(explain(Config(folder / "vector.toml", "release"), "database.password", "release"))
    assert "secret:   not set" in dev
    assert "secret:   set" in release and VALUE not in release


def test_a_wrong_key_says_what_to_write(folder):
    config = Config(folder / "vector.toml", "dev")
    with pytest.raises(StartupError, match="write the key as section.field"):
        explain(config, "database", "dev")
    with pytest.raises(StartupError, match="has no setting 'nothing'"):
        explain(config, "database.nothing", "dev")
    with pytest.raises(StartupError, match="reads no \\[shop\\] section"):
        explain(config, "shop.currency", "dev")


def test_the_command_prints_the_chain(folder, capsys, monkeypatch):
    holder = type("Holder", (), {"_config": Config(folder / "vector.toml", "dev")})()
    monkeypatch.setattr("vector2.cli.main.load_app", lambda target: holder)
    assert main(["config", "explain", "database.pool", "--flavor", "release", "--app", "app.py"]) == 0
    assert capsys.readouterr().out.startswith("database.pool = 50  (from flavor release)")
