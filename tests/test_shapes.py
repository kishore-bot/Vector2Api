"""`vector new --shape`: monolith, modular and services layouts, and the generated client."""

import ast
import importlib.util
import sys

import pytest

from vector2.cli.main import load_app, main
from vector2.devtools.scaffold.new import DEFAULT_SHAPE, new_project
from vector2.cli.shapes import FEATURE, services_files, services_project
from vector2.core.errors import CliError

LAYOUT = {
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


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    return tmp_path


def test_default_shape_is_modular(folder):
    assert DEFAULT_SHAPE == "modular"
    new_project("shop", folder)
    assert 'kind = "modular"' in (folder / "shop" / "vector.toml").read_text(encoding="utf-8")


@pytest.mark.parametrize("shape", ["monolith", "modular"])
def test_monolith_and_modular_layout(folder, shape):
    files = new_project(f"shop_{shape}", folder, shape=shape)
    root = folder / f"shop_{shape}"
    names = {path.relative_to(root).as_posix() for path in files}
    assert names == LAYOUT
    assert f'kind = "{shape}"' in (root / "vector.toml").read_text(encoding="utf-8")
    load_app(str(root / "app.py"))


def test_unit_code_is_the_same_in_every_shape(folder):
    new_project("mono", folder, shape="monolith")
    services_project("svc", folder)
    mono = (folder / "mono" / "features" / FEATURE / "unit.py").read_text(encoding="utf-8")
    svc = (folder / "svc" / "services" / FEATURE / "features" / FEATURE / "unit.py").read_text(encoding="utf-8")
    assert mono == svc


def test_unknown_shape_is_refused(folder):
    with pytest.raises(CliError, match="bad shape 'mesh'"):
        new_project("shop", folder, shape="mesh")
    assert list(folder.iterdir()) == []


def test_new_project_refuses_services(folder):
    with pytest.raises(CliError, match="services_project"):
        new_project("shop", folder, shape="services")
    assert list(folder.iterdir()) == []


def test_services_layout(folder):
    files = services_project("shop", folder)
    names = {path.relative_to(folder / "shop").as_posix() for path in files}
    assert f"services/{FEATURE}/features/{FEATURE}/unit.py" in names
    assert f"contracts/{FEATURE}_client.py" in names
    assert f"services/{FEATURE}/Dockerfile" not in names


def test_services_docker_files_only_with_docker(folder):
    names = {path for path, _ in services_files("shop", docker=True)}
    assert f"services/{FEATURE}/Dockerfile" in names
    assert f"services/{FEATURE}/.dockerignore" in names


def test_services_unit_loads(folder):
    services_project("shop", folder)
    load_app(str(folder / "shop" / "services" / FEATURE / "app.py"))


def test_services_refuses_existing_folder(folder):
    (folder / "shop").mkdir()
    with pytest.raises(CliError, match="exists already"):
        services_project("shop", folder)


def test_generated_client_has_deadline_and_errors(folder):
    services_project("shop", folder)
    text = (folder / "shop" / "contracts" / f"{FEATURE}_client.py").read_text(encoding="utf-8")
    ast.parse(text)
    assert "class HelloClient" in text
    assert "DeadlineExceeded" in text
    assert "wait_for" in text
    assert "CLASS" not in text and "ROUTE" not in text


def test_generated_client_imports(folder):
    services_project("shop", folder)
    path = folder / "shop" / "contracts" / f"{FEATURE}_client.py"
    spec = importlib.util.spec_from_file_location("hello_client_check", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    client = module.HelloClient("https://hello.internal", deadline=1.0)
    assert client._deadline == 1.0


def test_cli_new_services(folder, capsys):
    assert main(["new", "shop", "--shape", "services", "--no-venv"]) == 0
    assert (folder / "shop" / "services" / FEATURE / "docs" / "api.md").exists()
    assert "cd " in capsys.readouterr().out
