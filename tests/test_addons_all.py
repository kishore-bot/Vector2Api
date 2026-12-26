"""Every built add-on: its extra matches pyproject.toml, and add and remove are idempotent."""

import tomllib
from pathlib import Path

from vector2.devtools.scaffold.addons import ADDONS, add_addons, remove_addons, write_changes

ROOT = Path(__file__).resolve().parents[1]
PYPROJECT = (ROOT / "pyproject.toml").read_text(encoding="utf-8")
EXTRAS = tomllib.loads(PYPROJECT)["project"]["optional-dependencies"]
PROJECT_FILES = "[project]\nname = \"demo\"\nversion = \"0.1.0\"\n"
CONFIG = "[app]\nname = \"demo\"\n"


def _project(tmp_path: Path, pyproject: str = PROJECT_FILES + "\n[project.optional-dependencies]\n") -> Path:
    (tmp_path / "pyproject.toml").write_text(pyproject, encoding="utf-8")
    (tmp_path / "vector.toml").write_text(CONFIG, encoding="utf-8")
    return tmp_path


def test_every_extra_add_on_matches_pyproject():
    for name, addon in ADDONS.items():
        if not addon.extra or not addon.requires:
            continue
        assert addon.extra in EXTRAS, f"{name}: extra [{addon.extra}] is not in pyproject.toml"
        wanted = [requirement.strip('"') for requirement in addon.requires]
        assert wanted == EXTRAS[addon.extra], name


def test_core_add_ons_need_no_extra():
    for name in ("storage", "mail", "files", "mqtt", "geo", "otel", "csv", "webhooks", "userdata", "notify"):
        assert ADDONS[name].built, name
        assert ADDONS[name].extra == "", name


def test_cloud_storage_add_ons_are_extras_of_their_own():
    assert ADDONS["s3"].extra == "s3"
    assert ADDONS["gcs"].extra == "gcs"
    assert ADDONS["azure"].extra == "azure"
    assert len(ADDONS["azure"].requires) == 2


def test_adding_a_built_add_on_whose_extra_exists_writes_only_the_config(tmp_path: Path):
    folder = _project(tmp_path, PROJECT_FILES + "\n[project.optional-dependencies]\ns3 = [\"boto3==1.45.6\"]\n")
    plan = add_addons(["s3"], folder)
    assert [change.path.name for change in plan.changes] == ["vector.toml"]
    assert any("already in pyproject.toml" in note for note in plan.notes)


def test_adding_mysql_inserts_its_extra_once(tmp_path: Path):
    folder = _project(tmp_path)
    write_changes(add_addons(["mysql"], folder).changes)
    text = (folder / "pyproject.toml").read_text(encoding="utf-8")
    assert 'mysql = ["PyMySQL>=1.1.1,<2"]  # added by vector add mysql' in text
    # Second run changes nothing.
    assert add_addons(["mysql"], folder).changes == []


def test_removing_mysql_restores_both_files(tmp_path: Path):
    folder = _project(tmp_path)
    before = {name: (folder / name).read_text(encoding="utf-8") for name in ("pyproject.toml", "vector.toml")}
    write_changes(add_addons(["mysql"], folder).changes)
    write_changes(remove_addons(["mysql"], folder).changes)
    after = {name: (folder / name).read_text(encoding="utf-8") for name in ("pyproject.toml", "vector.toml")}
    assert after == before
