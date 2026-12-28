"""`vector2 new`, `new feature`, `split` and `join`: the app that is made passes
`vector2 check` without a warning in every shape. No wheel is installed
(`--no-install`); the app runs with the Python of the tests."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

import vector2

PACKAGE = Path(vector2.__file__).parent
# Without it a split app passes `check`, but is not put into `[modules] use`.
REMOTE = (PACKAGE / "remote" / "module.toml").is_file()


def vector(folder, *words, code=0):
    done = subprocess.run(
        [sys.executable, "-m", "vector2", *words], cwd=folder, capture_output=True, text=True, timeout=120
    )
    assert done.returncode == code, done.stdout + done.stderr
    return done.stdout + done.stderr


def clean(app):
    """`check --json` says no error and no warning. A public route is only told."""
    lines = vector(app, "check", "--json").splitlines()
    answer = json.loads(next(line for line in reversed(lines) if line.startswith('{"format"')))
    bad = [one for one in answer["problems"] if one["level"] in ("error", "warning")]
    assert not bad, bad


@pytest.mark.parametrize("shape", ["monolith", "modular", "services"])
def test_a_new_app_and_a_new_feature_pass_check(tmp_path, shape):
    vector(tmp_path, "new", "shop", "--shape", shape, "--no-install")
    app = tmp_path / "shop"
    assert (app / "AGENTS.md").is_file() and not (app / ".venv").exists()
    assert ".venv/" in (app / ".gitignore").read_text()
    clean(app)
    first = (app / "features" / "greetings" / "unit.py").read_text()
    vector(app, "new", "feature", "order_items")
    assert "app = App(greetings, order_items, tokens=" in (app / "app.py").read_text()
    assert (app / "features" / "greetings" / "unit.py").read_text() == first
    clean(app)


@pytest.mark.parametrize("shape", ["modular", "services"])
def test_the_container_file_is_made_and_can_be_left_out(tmp_path, shape):
    said = vector(tmp_path, "new", "shop", "--shape", shape, "--no-install")
    assert "[flavors.release.server]" in said
    app = tmp_path / "shop"
    assert "flavors.release" not in (app / "vector.toml").read_text()
    text = (app / "Containerfile").read_text()
    assert "USER 10001:10001" in text and "--no-index --find-links wheels" in text
    assert 'ENTRYPOINT ["/opt/venv/bin/vector2", "run", "--flavor", "release"' in text
    assert "**/*.key" in (app / ".dockerignore").read_text()
    assert (app / "compose.yaml").is_file() == (shape == "services")
    said = vector(app, "new", "container")
    assert "already there" in said and (app / "Containerfile").read_text() == text

    vector(tmp_path, "new", "bare", "--shape", shape, "--no-install", "--no-container")
    bare = tmp_path / "bare"
    assert not (bare / "Containerfile").exists() and not (bare / ".dockerignore").exists()
    said = vector(bare, "new", "container")
    assert (bare / "Containerfile").is_file() and "[flavors.release.server]" in said


def test_nothing_is_overwritten_and_no_bad_name_passes(tmp_path):
    (tmp_path / "shop").mkdir()
    (tmp_path / "shop" / "mine.txt").write_text("mine")
    vector(tmp_path, "new", "shop", "--no-install", code=1)
    assert [one.name for one in (tmp_path / "shop").iterdir()] == ["mine.txt"]
    for name in ["..", "a/b", "class", "json", "vector2", 'a"b']:
        vector(tmp_path, "new", name, "--no-install", code=1)
    assert [one.name for one in tmp_path.iterdir()] == ["shop"]


# The database modules and the test client, when the build of the tests has them.
FULL = all((PACKAGE / name / "module.toml").is_file() for name in ["db", "sqlite", "testing"])
EVERY_TYPE = (
    "title:str count:int ratio:float paid:bool data:bytes day:date at:datetime ref:UUID price:Decimal "
    "tags:list[str] days:list[date] note:str|None price_old:Decimal|None names:list[str]|None "
    # Words of SQL and names that a class or a table may use itself.
    "order:int group:str table:str index:int user:str select:str"
).split()
DATABASE = """
[modules]
use = ["db", "sqlite"]
[db]
kind = "sqlite"
name = "app.db"
[flavors.dev.db]
name = "app_test.db"
"""


def with_database(tmp_path, tenants):
    vector(tmp_path, "new", "shop", "--no-install", "--no-container")
    app = tmp_path / "shop"
    config = (app / "vector.toml").read_text().replace('use = ["testing", "pulse"]', 'use = ["db", "sqlite", "testing", "pulse"]')
    (app / "vector.toml").write_text(config + DATABASE)
    if tenants:
        (app / "core").mkdir()
        (app / "core" / "tables.py").write_text(
            "from vector2.db import Model, key\n\n\n"
            "class Account(Model, tenant=True):\n    id: int = key()\n    tenant_id: str\n"
        )
    return app


def made_tests_pass(app):
    done = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "-p", "vector2.testing.plugin"],
        cwd=app, capture_output=True, text=True, timeout=120,
    )
    assert done.returncode == 0, done.stdout + done.stderr


@pytest.mark.skipif(not FULL, reason="db, sqlite and testing are not installed")
@pytest.mark.parametrize("tenants", [False, True])
@pytest.mark.parametrize("fields", [[], EVERY_TYPE], ids=["title", "every type"])
def test_a_made_feature_with_a_database_passes_check_and_its_tests(tmp_path, tenants, fields):
    app = with_database(tmp_path, tenants)
    vector(app, "new", "feature", "categories", *fields)
    model = (app / "features" / "categories" / "model.py").read_text()
    assert ("tenant=True" in model) == tenants
    clean(app)
    made_tests_pass(app)


def test_a_made_feature_without_a_database_passes_check_and_its_tests(tmp_path):
    vector(tmp_path, "new", "shop", "--no-install")
    app = tmp_path / "shop"
    vector(app, "new", "feature", "orders", *EVERY_TYPE)
    vector(app, "new", "feature", "pings", "--small")
    assert not (app / "features" / "orders" / "model.py").exists()
    assert not (app / "features" / "pings" / "dto.py").exists()
    clean(app)
    if (PACKAGE / "testing" / "module.toml").is_file():
        made_tests_pass(app)


def test_a_wired_app_py_still_compiles_with_its_docstring_and_future_import(tmp_path):
    vector(tmp_path, "new", "shop", "--no-install")
    app = tmp_path / "shop"
    (app / "app.py").write_text(
        '"""The app."""\n\nfrom __future__ import annotations\n\nfrom vector2 import App, Wrapped\n\n'
        "from features.greetings import greetings\n\napp = App(greetings, answer=Wrapped)\n"
    )
    vector(app, "new", "feature", "orders")
    text = (app / "app.py").read_text()
    compile(text, "app.py", "exec")
    assert text.startswith('"""The app."""')
    clean(app)


def found(app):
    lines = vector(app, "check", "--json").splitlines()
    answer = json.loads(next(line for line in reversed(lines) if line.startswith('{"format"')))
    return [(one["code"], one["level"]) for one in answer["problems"] if one["code"].startswith("border.")]


@pytest.mark.skipif(not FULL, reason="db, sqlite and testing are not installed")
@pytest.mark.parametrize(("shape", "level"), [("modular", "warning"), ("monolith", "info")])
def test_check_says_a_wrong_direction_and_a_table_as_an_answer(tmp_path, shape, level):
    app = with_database(tmp_path, False)
    config = (app / "vector.toml").read_text()
    (app / "vector.toml").write_text(config.replace('kind = "modular"', f'kind = "{shape}"'))
    vector(app, "new", "feature", "orders")
    unit = app / "features" / "orders" / "unit.py"
    text = unit.read_text().replace("def one(self, id: int) -> OrderOut", "def one(self, id: int) -> Order")
    unit.write_text("from features.orders.model import Order\n" + text)
    assert sorted(found(app)) == [("border.direction", level), ("border.table", level)]


def test_split_and_join_change_only_the_config(tmp_path):
    vector(tmp_path, "new", "shop", "--no-install")
    app = tmp_path / "shop"
    vector(app, "new", "feature", "orders")
    config = app / "vector.toml"
    config.write_text("# keep me\n" + config.read_text())
    before = config.read_text()

    vector(app, "split", "orders", "--dry-run")
    assert config.read_text() == before and not (app / "plans").exists()

    vector(app, "split", "orders")
    text = config.read_text()
    assert "# keep me" in text and "[services.orders]" in text and "[services.main]" in text
    assert (app / "plans" / "split-orders.md").is_file()
    assert ("remote" in text) == REMOTE
    clean(app)

    vector(app, "join", "orders")
    text = config.read_text()
    assert "# keep me" in text and 'kind = "modular"' in text and "[services" not in text
    clean(app)


@pytest.mark.skipif(not FULL, reason="db, sqlite and testing are not installed")
@pytest.mark.parametrize("tenants", [False, True])
def test_the_rows_of_a_table_are_said_as_json(tmp_path, tenants):
    """The answer is short and is the whole output: it was once lost at the end of the process."""
    app = with_database(tmp_path, tenants)
    vector(app, "new", "feature", "orders", "title:str", "token:str")
    vector(app, "migrate")

    def said(*words, code=0):
        lines = vector(app, "db", "rows", *words, "--json", code=code).splitlines()
        return json.loads(next(line for line in reversed(lines) if line.startswith('{"database"')))["database"]

    orders = next(one for one in said()["tables"] if any(column["name"] == "token" for column in one["columns"]))
    assert next(one for one in orders["columns"] if one["name"] == "token")["hidden"]
    assert bool(orders["tenant"]) == tenants
    rows = said(orders["name"], *(["--tenant=a"] if tenants else []))["rows"]
    assert rows["rows"] == [] and "title" in rows["columns"] and "token" not in rows["columns"]
    vector(app, "db", "rows", "sqlite_master", "--json", code=1)
