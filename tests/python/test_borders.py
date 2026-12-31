"""The borders between features as text, and `vector2 check`. Each test writes a
small project into a folder, because the borders are read from files."""

import importlib
import json
import subprocess
import sys

import pytest

from vector2 import StartupError

TOML = "[server]\nhttp_tcp = true\n"

APP = """from vector2 import App

from features.orders import orders
from features.payments import payments

app = App(orders, payments)
"""


def feature(name: str) -> str:
    title = name.title()
    return f"""from vector2 import Feature

from .unit import {title}

{name} = Feature({title})
"""


def unit(name: str, extra: str = "") -> str:
    return f"""from vector2 import query, unit
{extra}

@unit
class {name.title()}:
    @query(public=True)
    def ready(self) -> str:
        return "{name}"
"""


def project(folder, files: dict[str, str], toml: str = TOML):
    """Writes two features, then the files of the test over them."""
    whole = {"app.py": APP, "vector.toml": toml, "features/__init__.py": "", "core/__init__.py": ""}
    for name in ("orders", "payments"):
        whole |= {
            f"features/{name}/__init__.py": feature(name),
            f"features/{name}/unit.py": unit(name),
            f"features/{name}/api.py": "PRICE = 1\n",
            f"features/{name}/models.py": "ROW = 1\n",
        }
    for path, text in (whole | files).items():
        target = folder / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8")
    return folder


@pytest.fixture
def load(tmp_path, monkeypatch):
    """Imports the app of a project, and forgets it after the test."""

    def imported(files, toml=TOML):
        project(tmp_path, files, toml)
        monkeypatch.syspath_prepend(str(tmp_path))
        return importlib.import_module("app")

    yield imported
    for name in list(sys.modules):
        if name in ("app", "features", "core") or name.startswith(("features.", "core.")):
            del sys.modules[name]


def test_another_feature_is_imported_through_its_api(load):
    files = {"features/orders/unit.py": unit("orders", "from features.payments.api import PRICE")}
    assert load(files).app.shape == "modular"


@pytest.mark.parametrize(
    "line",
    [
        "from features.payments import unit as other",
        "from features.payments.unit import Payments",
        "import features.payments.unit",
        "from features import payments",
        "from ..payments import unit as other",
    ],
)
def test_the_inside_of_another_feature_is_refused(load, line):
    with pytest.raises(StartupError, match=r"features/orders/unit\.py:2: error: orders imports"):
        load({"features/orders/unit.py": unit("orders", line)})


def test_the_tables_of_another_feature_are_private(load):
    with pytest.raises(StartupError, match="the tables of the feature payments are private"):
        load({"features/orders/unit.py": unit("orders", "from features.payments.models import ROW")})


def test_core_names_no_feature_even_in_a_monolith(load):
    files = {"core/money.py": "from features.payments.api import PRICE\n"}
    with pytest.raises(StartupError, match=r"core/money\.py:1: .*never names a feature"):
        load(files, TOML + '[shape]\nkind = "monolith"\n')


def test_a_monolith_imports_as_it_likes(load):
    files = {"features/orders/unit.py": unit("orders", "from features.payments.models import ROW")}
    assert load(files, TOML + '[shape]\nkind = "monolith"\n').app.shape == "monolith"


def test_the_borders_are_not_read_outside_dev(load, monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "release")
    load({"features/orders/unit.py": unit("orders", "from features.payments.models import ROW")})


def test_tests_may_look_inside(load):
    load({"features/orders/test_orders.py": "from features.payments.models import ROW\n"})


def check(folder, *options):
    command = [sys.executable, "-m", "vector2", "check", "app.py", *options]
    return subprocess.run(command, cwd=folder, capture_output=True, text=True, timeout=60)


def problems(done):
    answer = json.loads(done.stdout.strip().splitlines()[-1])
    assert answer["format"] == 1
    return answer["problems"]


def test_check_says_ok(tmp_path):
    done = check(project(tmp_path, {}), "--json")
    assert done.returncode == 0, done.stdout + done.stderr
    assert [one for one in problems(done) if one["level"] == "error"] == []


def test_check_reports_every_problem_in_every_flavor(tmp_path):
    line = "from features.payments.models import ROW"
    project(tmp_path, {
        "features/orders/unit.py": unit("orders", line),
        "core/money.py": "from features.payments.api import PRICE\n",
    })
    done = check(tmp_path, "--flavor", "release", "--json")
    assert done.returncode == 1
    found = {one["code"]: one for one in problems(done)}
    assert {"border.models", "border.core"} <= set(found)
    models = found["border.models"]
    assert models["at"] == {"file": "features/orders/unit.py", "line": 2, "column": 1}
    assert models["level"] == "error"
    assert "payments.api" in models["fix"]["text"]


def test_check_answers_in_json_when_the_app_does_not_load(tmp_path):
    project(tmp_path, {"features/orders/unit.py": "def broken(:\n"})
    done = check(tmp_path, "--json")
    assert done.returncode == 1
    (syntax, *_) = problems(done)
    assert syntax["code"] == "python.syntax"
    assert syntax["at"]["file"] == "features/orders/unit.py"


def test_check_reports_every_wrong_handler(tmp_path):
    wrong = """from vector2 import query, unit


@unit
class Orders:
    @query(public=True)
    def one(self, number) -> str:
        return "one"

    @query(public=True)
    def two(self, number) -> str:
        return "two"
"""
    done = check(project(tmp_path, {"features/orders/unit.py": wrong}), "--json")
    wrong = [one for one in problems(done) if one["code"] == "startup.app"]
    assert [one["at"] for one in wrong] == [
        {"file": "features/orders/unit.py", "line": 7, "column": 19, "end_column": 25},
        {"file": "features/orders/unit.py", "line": 11, "column": 19, "end_column": 25},
    ]
    assert "Orders.one" in wrong[0]["text"] and "Orders.two" in wrong[1]["text"]


def test_an_event_crosses_features_through_the_api(load):
    event = """from dataclasses import dataclass

from vector2 import event


@event
@dataclass
class Placed:
    order: int
"""
    sends = """from vector2 import Send, command, unit

from .api import Placed


@unit
class Orders:
    placed: Send[Placed]

    @command(public=True)
    async def place(self) -> int:
        return 1
"""
    reads = """from vector2 import Flow, stream, unit

from features.orders.api import Placed


@unit
class Payments:
    placed: Flow[Placed]

    @stream(public=True)
    def live(self) -> Flow[Placed]:
        return self.placed
"""
    files = {"features/orders/api.py": event, "features/orders/unit.py": sends, "features/payments/unit.py": reads}
    app = load(files).app
    assert not [line for line in app._enforce() if "events" in line]
