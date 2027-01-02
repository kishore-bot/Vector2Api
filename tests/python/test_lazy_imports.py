"""`lazy import` of Python 3.15 in an app: what belongs to the app is seen at the start,
libraries wait for their first use, and a missing one stops the start."""

import subprocess
import sys
from pathlib import Path

import pytest

if sys.version_info < (3, 15):
    pytest.skip("lazy imports came with Python 3.15", allow_module_level=True)

FILES = {
    "vector.toml": "[server]\nhttp_tcp = true\n",
    "ports.py": """
from abc import ABC, abstractmethod

class Clock(ABC):
    @abstractmethod
    def now(self) -> str: ...
""",
    "adapters.py": """
lazy import colorsys
from vector2 import service
lazy from ports import Clock

@service
class RealClock(Clock):
    def now(self) -> str:
        return f"real {colorsys.rgb_to_hsv(0, 0, 0)[0]}"
""",
    # Only reached through the lazy name of a module that is itself lazy.
    "shop/__init__.py": "",
    "shop/names.py": "lazy from .deep import Named\nlazy import adapters\n",
    "shop/deep.py": "from vector2 import service\n@service\nclass Named:\n    name = 'shop'\n",
    "unit_of.py": """
lazy import sys as python
from vector2 import query, unit
lazy from ports import Clock
lazy from adapters import RealClock
lazy import shop.names
lazy from shop.deep import Named

@unit
class Times:
    clock: Clock
    named: Named

    @query(public=True)
    def time(self) -> str:
        return f"{self.named.name} {self.clock.now()} {'colorsys' in python.modules}"

    @query(public=True)
    def loaded(self) -> bool:
        return "colorsys" in python.modules
""",
    "app.py": "from vector2 import App\nfrom unit_of import Times\napp = App(Times)\n",
    "start.py": "lazy from app import app\n",
    "named.py": "lazy from app import app as mine\n",
    "missing.py": "import json\n\nlazy import nosuchlib.deep\nfrom app import app\n",
    "broken.py": "lazy from shop.deep import NotThere\nfrom app import app\n",
}


def write(folder: Path, lazy: bool = True) -> Path:
    for name, text in FILES.items():
        (folder / name).parent.mkdir(exist_ok=True, parents=True)
        (folder / name).write_text(text if lazy else text.replace("lazy ", ""))
    return folder


@pytest.fixture
def project(tmp_path: Path) -> Path:
    return write(tmp_path)


def vector2(folder: Path, *words: str, options: tuple[str, ...] = ()) -> tuple[int, str]:
    done = subprocess.run([sys.executable, *options, "-m", "vector2", *words], cwd=folder,
                          capture_output=True, text=True, timeout=60)
    return done.returncode, done.stdout + done.stderr


@pytest.mark.parametrize("options", [(), ("-X", "lazy_imports=all")], ids=["written", "all"])
@pytest.mark.parametrize("target", ["app.py", "start.py", "named.py:mine"])
def test_an_app_behind_lazy_names_is_complete(project, target, options):
    code, text = vector2(project, "check", target, options=options)
    assert code == 0, text


def test_it_is_the_app_that_it_is_without_the_word(tmp_path):
    lazy, plain = write(tmp_path / "lazy"), write(tmp_path / "plain", lazy=False)
    said = [vector2(folder, "explain", "app.py", "--json") for folder in (lazy, plain)]
    assert said[0][0] == 0 and said[0] == said[1], said


def test_a_service_that_is_not_seen_is_named_as_without_the_word(tmp_path):
    # Only a module that is named by nobody but `shop.names` has it now.
    said = []
    for lazy in (True, False):
        folder = write(tmp_path / str(lazy), lazy)
        unit = folder / "unit_of.py"
        unit.write_text("".join(line for line in unit.open() if "adapters" not in line))
        said.append(vector2(folder, "check", "app.py"))
    assert said[0] == said[1] and "RealClock at adapters:" in said[0][1], said


def test_a_library_waits_for_its_first_use(project):
    code = ("import asyncio, sys\nfrom app import app\nassert 'colorsys' not in sys.modules\n"
            "async def main():\n    async with app.serve(port=0) as server: print(server.url)\n"
            "asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)\nassert 'colorsys' not in sys.modules\n"
            "from unit_of import Times\nfrom adapters import RealClock\nprint(RealClock().now(), 'colorsys' in sys.modules)")
    done = subprocess.run([sys.executable, "-c", code], cwd=project, capture_output=True, text=True, timeout=60)
    assert done.returncode == 0 and done.stdout.endswith("real 0.0 True\n"), done.stdout + done.stderr


def test_a_missing_library_stops_the_start(project):
    code, text = vector2(project, "check", "missing.py")
    assert code == 1 and "missing.py:3" in text and "nosuchlib is not installed" in text, text


def test_a_wrong_name_of_the_app_stops_the_start(project):
    code, text = vector2(project, "check", "broken.py")
    assert code != 0 and "NotThere" in text, text
