"""The warnings of `vector check` and `vector build` about the parts of a project."""

import json
from pathlib import Path

import pytest

from vector2.cli.main import main
from vector2.devtools.checks.structure import warnings_of

UNIT = "from vector2 import query, unit\n\n\n@unit\nclass NAME:\n    @query(public=True)\n    async def one(self) -> int:\n        return 1\n"


def project(root: Path, **files: str) -> Path:
    for name, text in files.items():
        file = root / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")
    return root


def found(root: Path) -> list[str]:
    return [str(finding) for finding in warnings_of(root)]


def pyproject(*packages: str, extra: str = "") -> str:
    lines = "".join(f'    "{package}",\n' for package in packages)
    return f'[project]\nname = "x"\ndependencies = [\n    "vector2api",\n{lines}]\n{extra}'


def test_a_clean_project_has_no_warnings(tmp_path):
    project(tmp_path, **{
        "pyproject.toml": pyproject("pytest>=9"),
        "app.py": "from features.a.unit import A\nimport json, pytest\n",
        "shared/names.py": "import re\n",
        "features/a/unit.py": UNIT.replace("NAME", "A") + "from shared import names\nfrom . import models\n",
        "features/a/models.py": "",
    })
    assert found(tmp_path) == []


@pytest.mark.parametrize(("one", "two", "line"), [
    ("import b\n", "import a\n", 1),
    ("x = 1\nfrom b import y\n", "from a import x\n", 2),
    ("try:\n    import b\nexcept ImportError:\n    pass\n", "class A:\n    import a\n", 2),
])
def test_files_that_import_each_other(tmp_path, one, two, line):
    project(tmp_path, **{"a.py": one, "b.py": two})
    (warning,) = found(tmp_path)
    assert warning.startswith(f"a.py:{line}: warning: a.py, b.py import each other")


@pytest.mark.parametrize("late", [
    "def f():\n    import a\n",
    "lazy import a\n",
    "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    import a\n",
])
def test_a_late_import_makes_no_circle(tmp_path, late):
    project(tmp_path, **{"a.py": "import b\n", "b.py": late})
    assert found(tmp_path) == []


def test_a_circle_through_packages_and_dots(tmp_path):
    project(tmp_path, **{"p/__init__.py": "from .one import x\n", "p/one.py": "from . import two\n", "p/two.py": "from p.one import x\n"})
    (warning,) = found(tmp_path)
    assert "p/__init__.py, p/one.py, p/two.py import each other" in warning


def test_a_service_is_a_project_of_its_own(tmp_path):
    project(tmp_path, **{"services/x/a.py": "import b\n", "services/x/b.py": "", "services/y/a.py": "", "services/y/b.py": "import a\n"})
    assert found(tmp_path) == []


def test_shared_code_does_not_use_a_feature(tmp_path):
    project(tmp_path, **{"shared/prices.py": "import re\nfrom features.a import models\n", "features/a/models.py": ""})
    (warning,) = found(tmp_path)
    assert warning.startswith("shared/prices.py:2: warning: shared/ imports features.a")


def test_a_feature_stays_out_of_the_files_of_another(tmp_path):
    project(tmp_path, **{
        "features/a/unit.py": UNIT.replace("NAME", "A") + "from features.b.models import X\n",
        "features/b/unit.py": UNIT.replace("NAME", "B"), "features/b/models.py": "X = 1\n",
    })
    assert found(tmp_path) == ["features/a/unit.py:9: warning: a imports features.b.models: "
                               "models is private to b; use its unit or schemas"]


def test_packages_nobody_imports_or_declares(tmp_path):
    project(tmp_path, **{
        "pyproject.toml": pyproject("maturin==1", "anyio").replace('"anyio",', '"anyio",  # keep'),
        "app.py": "import not_there\nimport not_there.more\n", "tests/test_a.py": "import only_in_tests\n",
    })
    assert found(tmp_path) == [
        "app.py:1: warning: not_there is imported, but pyproject.toml does not list its package. "
        "Add it to [project] dependencies",
        "pyproject.toml:5: warning: nothing imports the package maturin. Remove it, or write `# keep` on its line",
    ]


@pytest.mark.parametrize(("toml", "code", "warned"), [
    ("", "", True),
    ("[server]\ngraphql = false\n", "", True),
    ("[server]\ngraphql = true\n", "", False),
    ("", "from vector2.api.graphql import x\n", False),
])
def test_an_addon_that_nothing_uses(tmp_path, toml, code, warned):
    extra = '\n[project.optional-dependencies]\ngraphql = ["graphql-core==3.3.2"]\n'
    project(tmp_path, **{"pyproject.toml": pyproject(extra=extra), "vector.toml": toml, "app.py": code})
    text = "pyproject.toml:8: warning: the add-on graphql is installed, but nothing uses it. Run: vector remove graphql"
    assert found(tmp_path) == ([text] if warned else [])


def test_without_a_pyproject_no_package_is_judged(tmp_path):
    assert found(project(tmp_path, **{"app.py": "import not_there\n", "broken.py": "def ("})) == []


def test_check_passes_with_warnings(tmp_path, monkeypatch, capsys):
    project(tmp_path, **{"app.py": "from vector2 import App\nfrom one import One\napp = App(One, config={})\n",
                         "one.py": UNIT.replace("NAME", "One") + "import two\n", "two.py": "import one\n"})
    monkeypatch.chdir(tmp_path)
    monkeypatch.syspath_prepend(tmp_path)
    assert main(["docs"]) == 0
    capsys.readouterr()
    assert main(["check"]) == 0
    out = capsys.readouterr().out
    assert "one.py:9: warning: one.py, two.py import each other" in out and out.endswith("ok\n")
    assert main(["check", "--json"]) == 0
    answer = json.loads(capsys.readouterr().out)
    assert answer["ok"] and [finding["level"] for finding in answer["findings"]] == ["warning"]
