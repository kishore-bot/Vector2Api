import importlib
import os
import subprocess
import sys
from pathlib import Path

import pytest

from vector2.cli.main import load_app, main
from vector2.core.errors import CliError
from vector2.devtools.scaffold.new import new_project, new_unit
from vector2.cli.venv import venv_python


def test_venv_python_path_per_platform(tmp_path):
    assert venv_python(tmp_path, "win32") == tmp_path / ".venv" / "Scripts" / "python.exe"
    assert venv_python(tmp_path, "linux") == tmp_path / ".venv" / "bin" / "python"
    assert venv_python(tmp_path, "darwin") == tmp_path / ".venv" / "bin" / "python"


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    return tmp_path


def test_project_loads_and_explains(folder, capsys):
    new_project("shop", folder)
    assert main(["explain", "shop/app.py"]) == 0
    out = capsys.readouterr().out
    assert "/hello/greet" in out
    load_app("shop/app.py")


def test_project_own_test_passes(folder):
    new_project("shop2", folder)
    done = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider"],
        cwd=folder / "shop2",
        capture_output=True,
        text=True,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
    )
    assert done.returncode == 0, done.stdout
    assert "1 passed" in done.stdout, done.stdout


def test_files_returned(folder):
    files = new_project("shop", folder)
    assert len(files) == 10 and all(path.exists() for path in files)
    names = {path.relative_to(folder / "shop").as_posix() for path in files}
    assert names == {
        "app.py",
        "features/__init__.py",
        "features/hello/__init__.py",
        "features/hello/models.py",
        "features/hello/schemas.py",
        "features/hello/unit.py",
        "tests/test_hello.py",
        "vector.toml",
        "README.md",
        ".gitignore",
    }


def test_bad_names(folder):
    for name in ["Shop", "1shop", "my-shop", "class", "", "a b", "_", "é"]:
        with pytest.raises(CliError, match="lower-case"):
            new_project(name, folder)
        with pytest.raises(CliError, match="lower-case"):
            new_unit(name, folder)
    assert list(folder.iterdir()) == []


def test_existing_is_not_overwritten(folder):
    shop = folder / "shop"
    shop.write_text("important")
    with pytest.raises(CliError, match="exists already"):
        new_project("shop", folder)
    assert shop.read_text() == "important"
    shop.unlink()
    shop.mkdir()
    keep = shop / "keep.txt"
    keep.write_text("x")
    with pytest.raises(CliError, match="exists already"):
        new_project("shop", folder)
    assert keep.read_text() == "x" and list(shop.iterdir()) == [keep]
    feature = folder / "features" / "a"
    feature.mkdir(parents=True)
    unit_py = feature / "unit.py"
    unit_py.write_text("mine")
    with pytest.raises(CliError, match="exists already"):
        new_unit("a", folder)
    assert unit_py.read_text() == "mine" and list(feature.iterdir()) == [unit_py]


def test_write_failure_names_the_file(folder, monkeypatch):
    original = Path.open

    def failing(self, *args, **kwargs):
        if self.name == "vector.toml":
            raise PermissionError(13, "Permission denied")
        return original(self, *args, **kwargs)

    monkeypatch.setattr(Path, "open", failing)
    with pytest.raises(CliError, match="cannot write .*vector.toml: Permission denied"):
        new_project("shop", folder)


def test_new_unit_works(folder):
    with pytest.raises(CliError, match="no folder features"):
        new_unit("stock_list", folder)
    (folder / "features").mkdir()
    paths = new_unit("stock_list", folder)
    home = folder / "features" / "stock_list"
    assert paths == [home / name for name in ("__init__.py", "models.py", "schemas.py", "unit.py")]
    assert "class StockList" in (home / "unit.py").read_text()
    assert "StockList" in (home / "models.py").read_text()
    sys.path.insert(0, str(folder))
    module = importlib.import_module("features.stock_list.unit")
    assert isinstance(module.StockList, type)


@pytest.mark.skipif(sys.platform == "win32", reason="runs .venv/bin tools; Windows layout is covered by test_venv_python_path_per_platform")
def test_a_new_project_works_alone(folder, capsys):
    """Its own .venv, no network, and nothing from the Python that made it."""
    assert main(["new", "shop"]) == 0
    assert "made   shop/.venv" in capsys.readouterr().out
    shop = folder / "shop"
    assert (shop / "docs/api.md").is_file()
    clean = {"PATH": "/usr/bin:/bin", "PYTHONDONTWRITEBYTECODE": "1"}

    def run(*command):
        return subprocess.run(command, cwd=shop, env=clean, capture_output=True, text=True, timeout=60)

    done = run(".venv/bin/vector", "check")
    assert (done.returncode, done.stdout, done.stderr) == (0, "ok\n", "")
    place = run(".venv/bin/python", "-c", "import vector2; print(vector2.__file__)").stdout
    assert place.startswith(str(shop / ".venv"))
    assert "vector2api" in run(".venv/bin/pip", "list").stdout
    # The event loop comes along, so a new project runs on uvloop too.
    loop = run(".venv/bin/python", "-c", "from vector2.core.osfs import selector_loop_factory as f; print(f().__module__)")
    assert (loop.stdout, loop.stderr) == ("uvloop\n", "")
    assert run(".venv/bin/pip", "uninstall", "-y", "vector2api").returncode == 0
    assert not (shop / ".venv/bin/vector").exists()
    assert run(".venv/bin/python", "-c", "import vector2").returncode == 1


def test_without_a_venv(folder, capsys):
    assert main(["new", "shop", "--no-venv"]) == 0
    assert not (folder / "shop/.venv").exists() and (folder / "shop/docs/api.md").exists()


def test_the_generator_says_what_to_add(folder, capsys, monkeypatch):
    main(["new", "shop", "--no-venv"])
    monkeypatch.chdir("shop")
    capsys.readouterr()
    assert main(["g", "unit", "order_line"]) == 0
    assert "from features.order_line.unit import OrderLine" in capsys.readouterr().out
    assert main(["g", "unit", "order_line"]) == 1
    assert "exists already" in capsys.readouterr().err


def test_a_failed_venv_is_reported(folder, capsys, monkeypatch):
    # A file is in the way of the folder that `venv` wants to make.
    monkeypatch.setattr("vector2.cli.main.write_docs", lambda app, path: Path("shop/.venv").touch())
    assert main(["new", "shop"]) == 1
    out, err = capsys.readouterr()
    assert err.startswith("error: cannot make .venv: ") and "made " not in out
