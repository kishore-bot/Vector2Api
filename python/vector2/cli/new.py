"""`vector new` and `vector g unit`: make files for a new project or unit.

Each feature has a folder of its own in `features/`, with three files:

    models.py    Model: the database tables of the feature
    schemas.py   ViewModel: what a request sends and an answer returns
    unit.py      View: the routes and their logic
"""

import keyword
import re
from pathlib import Path

from vector2.core.errors import CliError
from vector2.web.docker import DOCKERFILE, DOCKERIGNORE

APP_PY = """\
from vector2 import App

from features.hello.unit import Hello

app = App(Hello)
"""

FEATURES_INIT = '"""The features of the app. Each folder is one: models, schemas and its unit."""\n'

MODELS_PY = """\
\"\"\"The database tables of CLASS, as Model classes:

    class Order(Model):
        id: int = key()
        product: str
\"\"\"
"""

HELLO_SCHEMAS_PY = """\
\"\"\"What the routes of Hello take and return.\"\"\"

from dataclasses import dataclass


@dataclass
class Greeting:
    text: str
"""

HELLO_PY = """\
\"\"\"The routes of Hello.\"\"\"

from vector2 import query, unit

from features.hello.schemas import Greeting


@unit
class Hello:
    @query(public=True)
    async def greet(self, name: str = "world") -> Greeting:
        return Greeting(f"Hello, {name}!")
"""

TEST_HELLO_PY = """\
import asyncio

from features.hello.unit import Hello


def test_greet():
    assert asyncio.run(Hello().greet("Ana")).text == "Hello, Ana!"
    assert asyncio.run(Hello().greet()).text == "Hello, world!"
"""

SHAPES = ("monolith", "modular", "services")
DEFAULT_SHAPE = "modular"  # The design leaves the default open. Modular is the choice until the owner decides.

VECTOR_TOML = """\
SHAPE_BLOCK[app]
name = "NAME"

[server]
port = 8443

# What is different in production, for `vector run`.
[flavors.release.server]
workers = 2
"""

README_MD = """\
# NAME

Use the project's own Python (it has Vector2API in it):

    source .venv/bin/activate

Run it. Every change of the code is served at once:

    vector dev

Call it from a second terminal:

    vector call Hello.greet name=Ana

Check the project. [docs/api.md](docs/api.md) is made from the code by `vector docs`,
and `vector dev` keeps it up to date:

    vector check

Run the tests with `pip install pytest` once, then `python -m pytest`.
"""

GITIGNORE = "*.pem\n.vector/\n.venv/\n__pycache__/\n"

SCHEMAS_PY = """\
\"\"\"What the routes of CLASS take and return, as dataclasses.\"\"\"
"""

UNIT_PY = """\
\"\"\"The routes of CLASS.\"\"\"

from vector2 import unit


@unit
class CLASS:
    pass
"""


def shape_block(shape: str) -> str:
    """The [shape] section that tells the tools which borders apply (see cli/borders.py)."""
    return f'[shape]\nkind = "{shape}"\n\n'


def new_project(name: str, folder: Path, *, docker: bool = False, shape: str = DEFAULT_SHAPE) -> list[Path]:
    """Make a new project `name` in `folder`; return the files written, in order.
    `shape` is monolith or modular. Services use `services_project` in cli/shapes.py.
    `docker` adds a Dockerfile and a .dockerignore, see vector2.web.docker."""
    _check_name(name)
    if shape not in SHAPES:
        raise CliError(f"bad shape {shape!r}. Use one of: {', '.join(SHAPES)}")
    if shape == "services":
        raise CliError("shape services is made by services_project. Nothing was changed")
    root = folder / name
    if root.exists():
        raise CliError(f"{root} exists already. Nothing was changed. Choose another name")
    extra = []
    if docker:
        extra = [("Dockerfile", DOCKERFILE.replace("NAME", name)), (".dockerignore", DOCKERIGNORE)]
    return [
        _write(root / path, text)
        for path, text in (
            ("app.py", APP_PY),
            ("features/__init__.py", FEATURES_INIT),
            ("features/hello/__init__.py", ""),
            ("features/hello/models.py", MODELS_PY.replace("CLASS", "Hello")),
            ("features/hello/schemas.py", HELLO_SCHEMAS_PY),
            ("features/hello/unit.py", HELLO_PY),
            ("tests/test_hello.py", TEST_HELLO_PY),
            ("vector.toml", VECTOR_TOML.replace("SHAPE_BLOCK", shape_block(shape)).replace("NAME", name)),
            ("README.md", README_MD.replace("NAME", name)),
            (".gitignore", GITIGNORE),
            *extra,
        )
    ]


def new_unit(name: str, folder: Path) -> list[Path]:
    """Add feature `name` to `features/` in `folder`; return the files written."""
    _check_name(name)
    if not (folder / "features").is_dir():
        raise CliError("there is no folder features here. Run this in the folder of the project")
    home = folder / "features" / name
    if home.exists():
        raise CliError(f"{home} exists already. Nothing was changed. Choose another name")
    cls = class_name(name)
    return [
        _write(home / path, text.replace("CLASS", cls))
        for path, text in (
            ("__init__.py", ""),
            ("models.py", MODELS_PY),
            ("schemas.py", SCHEMAS_PY),
            ("unit.py", UNIT_PY),
        )
    ]


def class_name(unit: str) -> str:
    return unit.title().replace("_", "")


def _check_name(name: str) -> None:
    if not re.fullmatch(r"[a-z][a-z0-9_]*", name) or keyword.iskeyword(name):
        raise CliError(
            f"bad name {name!r}. Use lower-case letters, digits and _, "
            "starting with a letter, for example: my_shop"
        )


def _write(path: Path, text: str) -> Path:
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        # "x" refuses to replace a file.
        with path.open("x", encoding="utf-8") as file:
            file.write(text)
    except FileExistsError as error:
        raise CliError(f"{path} exists already. Nothing was changed. Choose another name") from error
    except OSError as error:
        raise CliError(f"cannot write {path}: {error.strerror}") from error
    return path
