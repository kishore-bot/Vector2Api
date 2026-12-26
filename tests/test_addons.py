"""`vector add` and `vector remove`: only pyproject.toml and vector.toml change, idempotently."""

import tomllib

import pytest

from vector2.devtools.scaffold.addons import ADDONS, Addon, add_addons
from vector2.cli.main import main
from vector2.core.errors import CliError

PYPROJECT = '[project]\nname = "shop"\n\n[project.optional-dependencies]\nfuture = ["x==1"]\n'
CONFIG = '[app]\nname = "shop"\n'


@pytest.fixture
def project(tmp_path, monkeypatch):
    (tmp_path / "vector.toml").write_text(CONFIG, encoding="utf-8")
    (tmp_path / "pyproject.toml").write_text(PYPROJECT, encoding="utf-8")
    monkeypatch.chdir(tmp_path)
    return tmp_path


def read(root, name):
    return (root / name).read_text(encoding="utf-8")


def test_add_grpc_writes_extra_and_block(project):
    assert main(["add", "grpc"]) == 0
    pyproject = read(project, "pyproject.toml")
    config = read(project, "vector.toml")
    assert 'grpc = ["protobuf==7.37.1"]  # added by vector add grpc' in pyproject
    assert "# >>> vector add grpc" in config
    assert tomllib.loads(pyproject)["project"]["optional-dependencies"]["grpc"] == ["protobuf==7.37.1"]
    tomllib.loads(config)


def test_add_is_idempotent(project):
    main(["add", "grpc"])
    first = (read(project, "pyproject.toml"), read(project, "vector.toml"))
    assert main(["add", "grpc"]) == 0
    assert (read(project, "pyproject.toml"), read(project, "vector.toml")) == first


def test_add_without_extra_touches_only_vector_toml(project):
    assert main(["add", "ai"]) == 0
    assert read(project, "pyproject.toml") == PYPROJECT
    assert "# >>> vector add ai" in read(project, "vector.toml")


def test_dry_run_shows_diff_and_writes_nothing(project, capsys):
    assert main(["add", "grpc", "--dry-run"]) == 0
    out = capsys.readouterr().out
    assert "--- a/vector.toml" in out
    assert "dry run: nothing was written" in out
    assert read(project, "pyproject.toml") == PYPROJECT
    assert read(project, "vector.toml") == CONFIG


def test_remove_restores_both_files(project):
    assert main(["add", "grpc"]) == 0
    assert main(["remove", "grpc"]) == 0
    assert read(project, "vector.toml") == CONFIG
    assert read(project, "pyproject.toml") == PYPROJECT


def test_remove_keeps_extra_it_did_not_add(project):
    assert main(["remove", "grpc"]) == 0
    assert read(project, "pyproject.toml") == PYPROJECT


def test_remove_refused_while_code_imports_it(project, capsys):
    main(["add", "grpc"])
    (project / "features" / "hello").mkdir(parents=True)
    (project / "features" / "hello" / "transport.py").write_text(
        "from vector2.api.grpc import grpc_contracts\n", encoding="utf-8"
    )
    assert main(["remove", "grpc"]) == 1
    assert "still used by" in capsys.readouterr().err
    assert "# >>> vector add grpc" in read(project, "vector.toml")


def test_unknown_addon_is_refused(project, capsys):
    assert main(["add", "nope"]) == 1
    assert "unknown add-on" in capsys.readouterr().err
    assert read(project, "vector.toml") == CONFIG


@pytest.fixture
def planned(monkeypatch):
    """An add-on that is on the list but has no code yet."""
    monkeypatch.setitem(ADDONS, "later", Addon("P99", False))
    return "later"


def test_planned_addon_is_refused(project, planned, capsys):
    assert main(["add", planned]) == 1
    assert "not built yet" in capsys.readouterr().err
    assert read(project, "vector.toml") == CONFIG


def test_one_refusal_changes_nothing_in_a_batch(project, planned):
    with pytest.raises(CliError):
        add_addons(["grpc", planned], project)
    assert read(project, "pyproject.toml") == PYPROJECT
    assert read(project, "vector.toml") == CONFIG


def test_missing_pyproject_refused_for_an_extra(tmp_path, monkeypatch):
    (tmp_path / "vector.toml").write_text(CONFIG, encoding="utf-8")
    monkeypatch.chdir(tmp_path)
    assert main(["add", "grpc"]) == 1
    assert read(tmp_path, "vector.toml") == CONFIG


def test_every_table_entry_has_a_phase_or_a_reason():
    for name, addon in ADDONS.items():
        assert addon.built or addon.phase, name
